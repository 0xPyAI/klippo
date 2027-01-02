#![windows_subsystem = "windows"]

use std::future::Future;
use std::io::IsTerminal;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use klippo::core::ftp::{is_ftp_url, FtpGrabber};
use klippo::core::torrent::{self, TorrentGrabber};
use klippo::core::{DownloadEngine, DownloadStopped, HLSGrabber, HlsControl, HlsProgress, RequestOptions};
use klippo::gui::ipc::IpcMessage;
use klippo::gui::system::attach_console;
use klippo::native_host;
use klippo::ui::{format_bytes, TerminalVisualizer};

type BoxError = Box<dyn std::error::Error + Send + Sync>;

#[derive(Parser, Debug)]
#[command(name = "klippo")]
#[command(author = "Klippo Team")]
#[command(version)]
#[command(about = "High-performance multi-connection download accelerator in Rust")]
#[command(after_help = "Classic download-manager switches are accepted too: /d URL /p PATH /f NAME /a /s /n /q\n\
Commands: gui, install-host, uninstall-host, native-host")]
struct Cli {
    /// Download URL (/d)
    #[arg(short = 'd', long = "url")]
    url: Option<String>,

    /// Destination directory (/p)
    #[arg(short = 'p', long = "path")]
    path: Option<String>,

    /// Destination file name (/f)
    #[arg(short = 'f', long = "filename")]
    filename: Option<String>,

    /// Number of connections (1 to 32)
    #[arg(short = 'c', long = "connections", default_value_t = 8)]
    connections: usize,

    /// Speed limit, e.g. 2M, 500K or 300 (KB/s); not for streams and FTP
    #[arg(short = 'l', long = "limit")]
    limit: Option<String>,

    /// /q: exit when the download is done (in --cli mode: no live display)
    #[arg(short = 'q', long = "quit")]
    quit: bool,

    /// /n: silent, start without asking
    #[arg(short = 'n', long = "silent")]
    silent: bool,

    /// /a: add to the main queue without starting
    #[arg(short = 'a', long = "add-to-queue")]
    add_to_queue: bool,

    /// /s: start the main queue
    #[arg(short = 's', long = "start-queue")]
    start_queue: bool,

    /// Treat the URL as an HLS, DASH or Smooth Streaming link
    #[arg(long = "hls")]
    hls: bool,

    /// Record live HLS, DASH or Smooth Streaming in the console until the stream ends or Ctrl+C saves it
    #[arg(long = "record-live", requires = "cli_mode", conflicts_with_all = ["sub_lang", "add_to_queue", "gui_mode"])]
    record_live: bool,

    /// Keep an MPEG-TS stream as .ts (it is saved as MP4 by default)
    #[arg(long = "keep-ts")]
    keep_ts: bool,

    /// Audio languages of a stream, in order of choice ("en,ta")
    #[arg(long = "audio-lang")]
    audio_lang: Option<String>,

    /// Save the stream's subtitles as SRT files: languages ("en,fr") or "all"
    #[arg(long = "sub-lang")]
    sub_lang: Option<String>,

    /// DRM content key for protected streams: KID:KEY, KID=KEY or a bare KEY (repeatable)
    #[arg(long = "drm-key")]
    drm_key: Vec<String>,

    /// Widevine device file (.wvd) for DRM license requests
    #[arg(long = "widevine-device")]
    widevine_device: Option<String>,

    /// Download in the console instead of the window
    #[arg(long = "cli")]
    cli_mode: bool,

    /// Open the window (default)
    #[arg(long = "gui")]
    gui_mode: bool,

    /// Started by Windows at logon: open minimized
    #[arg(long = "startup")]
    startup: bool,

    /// HTTP Referer header
    #[arg(long = "referer")]
    referer: Option<String>,

    /// Cookie header value
    #[arg(long = "cookie")]
    cookie: Option<String>,

    /// User-Agent header value
    #[arg(long = "user-agent")]
    user_agent: Option<String>,

    /// Extension ID allowed to use the native host (install-host)
    #[arg(long = "extension-id")]
    extension_id: Vec<String>,

    /// Command (gui, install-host, uninstall-host, native-host) or a URL
    #[arg(index = 1)]
    command: Option<String>,
}

/// Turns the classic `/d URL /p PATH /f NAME /a /s /n /q` switches into regular flags.
fn normalize_idm_args(args: Vec<String>) -> Vec<String> {
    let mut normalized = Vec::new();
    let mut iter = args.into_iter();
    if let Some(program) = iter.next() {
        normalized.push(program);
    }
    while let Some(arg) = iter.next() {
        let lower = arg.to_ascii_lowercase();
        match lower.as_str() {
            "/d" | "/p" | "/f" | "/c" | "/l" => {
                normalized.push(format!("-{}", &lower[1..]));
                if let Some(value) = iter.next() {
                    normalized.push(value);
                }
            }
            "/a" | "/s" | "/n" | "/q" => normalized.push(format!("-{}", &lower[1..])),
            // /h (hang up when done) has no meaning without dial-up.
            "/h" => {}
            _ => normalized.push(arg),
        }
    }
    normalized
}

fn looks_like_url(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    l.starts_with("http://") || l.starts_with("https://") || l.starts_with("ftp://") || torrent::is_torrent_source(s)
}

/// A .torrent file named on the command line, as a full path: the window
/// that gets it can run in another folder.
fn full_source(url: String) -> String {
    let local = torrent::is_torrent_source(&url) && !torrent::is_magnet(&url) && !url.contains("://");
    match std::path::absolute(&url) {
        Ok(p) if local => p.to_string_lossy().into_owned(),
        _ => url,
    }
}

/// "2M" -> 2 MB/s, "500K" -> 500 KB/s, "300" -> 300 KB/s (bytes per second).
/// "2MB" and "500K/s" are read the same way. 0 is "no limit".
fn parse_limit(s: &str) -> Result<u64, BoxError> {
    let text = s.trim().to_ascii_uppercase();
    let bad = || format!("invalid speed limit: {}", s.trim());
    let mut unit = text.strip_suffix("/S").unwrap_or(&text).trim_end();
    if ["KB", "MB", "GB"].iter().any(|u| unit.ends_with(u)) {
        unit = &unit[..unit.len() - 1];
    }
    let (num, mult) = match unit.chars().last() {
        Some('G') => (&unit[..unit.len() - 1], 1024 * 1024 * 1024),
        Some('M') => (&unit[..unit.len() - 1], 1024 * 1024),
        Some('K') => (&unit[..unit.len() - 1], 1024),
        _ => (unit, 1024),
    };
    let value: f64 = num.trim().parse().map_err(|_| bad())?;
    let bytes = value * mult as f64;
    // "-5", "nan" and "inf" are numbers for the parser, but they are not speeds.
    // Before this check they became 0, which is "no limit".
    if !bytes.is_finite() || bytes < 0.0 || bytes >= u64::MAX as f64 {
        return Err(bad().into());
    }
    // A very small limit stays a limit: 0 would remove it.
    Ok(if bytes > 0.0 { (bytes as u64).max(1) } else { 0 })
}

/// The request settings of the command line, for the downloads that the
/// segment engine does not do (streams).
fn request_options(cli: &Cli) -> Result<RequestOptions, BoxError> {
    use reqwest::header::{HeaderValue, COOKIE, REFERER};
    let mut options = RequestOptions::default();
    if let Some(ref referer) = cli.referer {
        options.headers.insert(REFERER, HeaderValue::from_str(referer)?);
    }
    if let Some(ref cookie) = cli.cookie {
        options.headers.insert(COOKIE, HeaderValue::from_str(cookie)?);
    }
    if let Some(agent) = cli.user_agent.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
        options.user_agent = agent.to_string();
    }
    Ok(options)
}

/// One progress line of a stream or FTP download.
fn parts_line(label: &str, progress: &HlsProgress) -> String {
    let bytes = progress.bytes.load(Ordering::Relaxed);
    let known = progress.known_total.load(Ordering::Relaxed);
    let total = progress.total_parts.load(Ordering::Relaxed);
    let recorded = progress.recorded_ms.load(Ordering::Relaxed);
    if recorded > 0 {
        let elapsed = klippo::core::video::chapters::timestamp(recorded);
        format!("Recorded {elapsed}  ({})", format_bytes(bytes))
    } else if known > 0 {
        format!("{}: {} / {}", label, format_bytes(bytes), format_bytes(known))
    } else if total > 1 {
        format!("{} parts {}/{}  ({})", label, progress.done_parts.load(Ordering::Relaxed), total, format_bytes(bytes))
    } else {
        format!("{}: {}", label, format_bytes(bytes))
    }
}

/// Runs a stream or FTP download in the console: Ctrl+C stops it, and a line
/// each second shows the progress.
async fn run_parts<F>(label: &'static str, progress: Arc<HlsProgress>, control: HlsControl, job: F) -> Result<(), BoxError>
where
    F: Future<Output = Result<PathBuf, BoxError>>,
{
    let recording = control.records_live();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            control.stop();
        }
    });
    let reporter = tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            println!("{}", parts_line(label, &progress));
        }
    });
    let res = job.await;
    reporter.abort();
    match res {
        Ok(path) => {
            println!("Saved {}", path.display());
            Ok(())
        }
        Err(e) if e.is::<DownloadStopped>() => {
            if recording {
                println!("Stopped before the first complete segment.");
            } else {
                println!("Stopped. Run the same command again to resume.");
            }
            Ok(())
        }
        Err(e) => Err(e),
    }
}

fn main() {
    let raw: Vec<String> = std::env::args().collect();

    // Browsers start the host with their own arguments (extension origin, window handle).
    if native_host::is_native_host_invocation(&raw) {
        if let Err(e) = native_host::run_native_host() {
            eprintln!("native host error: {}", e);
        }
        return;
    }

    let cli = Cli::parse_from(normalize_idm_args(raw));

    let result: Result<(), BoxError> = match cli.command.as_deref() {
        Some("install-host") => {
            attach_console();
            install_host(&cli.extension_id).map_err(Into::into)
        }
        Some("uninstall-host") => {
            attach_console();
            native_host::unregister_native_host().map_err(Into::into)
        }
        Some("native-host") => native_host::run_native_host().map_err(Into::into),
        _ if cli.cli_mode => {
            attach_console();
            run_cli(&cli)
        }
        Some(cmd) if !looks_like_url(cmd) && cmd != "gui" => {
            attach_console();
            Err(format!("unknown command: {} (try --help)", cmd).into())
        }
        _ => run_gui(&cli),
    };

    if let Err(e) = result {
        attach_console();
        eprintln!("Klippo: {}", e);
        std::process::exit(1);
    }
}

fn install_host(extra_ids: &[String]) -> std::io::Result<()> {
    if extra_ids.is_empty() {
        return native_host::register_native_host();
    }
    let mut settings = klippo::gui::state::load_settings();
    for id in extra_ids {
        if !settings.extension_ids.contains(id) {
            settings.extension_ids.push(id.clone());
        }
    }
    let report = native_host::register_native_host_for(&settings.extension_ids, native_host::BrowserTargets::all())?;
    println!("{}", report);
    Ok(())
}

fn run_gui(cli: &Cli) -> Result<(), BoxError> {
    let url = cli
        .url
        .clone()
        .or_else(|| cli.command.clone().filter(|c| looks_like_url(c)))
        .map(full_source)
        .unwrap_or_default();
    let msg = IpcMessage {
        url,
        filename: cli.filename.clone(),
        dir: cli.path.clone(),
        referer: cli.referer.clone(),
        cookies: cli.cookie.clone(),
        user_agent: cli.user_agent.clone(),
        silent: cli.silent,
        queue_only: cli.add_to_queue,
        start_queue: cli.start_queue,
        quit_when_done: cli.quit,
        ..Default::default()
    };
    klippo::gui::run_gui_with_message(msg, cli.startup).map_err(|e| e.to_string().into())
}

fn run_cli(cli: &Cli) -> Result<(), BoxError> {
    let url = cli
        .url
        .clone()
        .or_else(|| cli.command.clone().filter(|c| looks_like_url(c)))
        .map(full_source)
        .ok_or("a download URL is required (-d URL)")?;
    let limit = match cli.limit {
        Some(ref l) => parse_limit(l)?,
        None => 0,
    };
    let quiet = cli.quit || cli.silent || !std::io::stdout().is_terminal();
    let dir = cli.path.clone().map(PathBuf::from);

    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async move {
        if cli.record_live && (torrent::is_torrent_source(&url) || klippo::core::video::web_url(&url).is_none()) {
            return Err("Live recording requires an HTTP or HTTPS link to HLS, DASH or Smooth Streaming.".into());
        }
        if torrent::is_torrent_source(&url) {
            // The torrent names the file or folder; until its metadata comes, the
            // magnet link's name (or hash) keeps the work folder apart from others.
            let name = cli
                .filename
                .clone()
                .or_else(|| torrent::display_name(&url).map(|n| klippo::core::http::sanitize_filename(&n)).filter(|n| !n.is_empty()))
                .or_else(|| torrent::magnet_info_hash(&url))
                .unwrap_or_else(|| "torrent".to_string());
            let out = dir.unwrap_or_else(|| PathBuf::from(".")).join(name);
            // The window's settings: DHT, upload limit, data and temporary folders.
            let settings = klippo::gui::state::load_settings().torrent_settings();
            let mut grabber = TorrentGrabber::new(&url, &out, settings);
            grabber.set_auto_name(cli.filename.is_none());
            grabber.set_request_options(request_options(cli)?);
            grabber.set_speed_limit(limit);
            return run_parts("BitTorrent", grabber.progress(), grabber.control(), grabber.run()).await;
        }

        // The engine speaks HTTP only: before, an ftp:// address failed here.
        if is_ftp_url(&url) {
            let name = cli.filename.clone().or_else(|| klippo::core::http::filename_from_url(&url)).unwrap_or_else(|| "download".to_string());
            let out = dir.unwrap_or_else(|| PathBuf::from(".")).join(name);
            let grabber = FtpGrabber::new(&url, &out);
            return run_parts("FTP", grabber.progress(), grabber.control(), grabber.run()).await;
        }

        if cli.record_live || cli.hls || klippo::gui::state::is_hls_url(&url) {
            let name = cli.filename.clone().unwrap_or_else(|| "video.ts".to_string());
            let out = dir.unwrap_or_else(|| PathBuf::from(".")).join(name);
            let mut grabber = HLSGrabber::new(&url, &out, cli.connections);
            // Many stream servers refuse a request without the page address or the cookie.
            grabber.set_request_options(request_options(cli)?);
            grabber.set_ts_to_mp4(!cli.keep_ts);
            grabber.set_record_live(cli.record_live);
            let app_data = std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("Klippo"));
            let mut keys = app_data.as_ref().map(|dir| klippo::core::drm::load_keys_file(&klippo::core::drm::default_keys_path(dir))).unwrap_or_default();
            for value in &cli.drm_key {
                keys.extend(&klippo::core::drm::DrmKeys::parse(value)?);
            }
            let device = cli.widevine_device.clone().map(PathBuf::from)
                .or_else(|| app_data.as_ref().map(|dir| klippo::core::drm::default_device_path(dir)));
            grabber.set_drm(keys, device.filter(|p| p.is_file()), None);
            let langs = |text: &str| klippo::core::tracks::parse_languages(text);
            let subtitles = cli.sub_lang.as_deref().map(|l| if l.trim().eq_ignore_ascii_case("all") { Vec::new() } else { langs(l) });
            grabber.set_languages(cli.audio_lang.as_deref().map(langs).unwrap_or_default(), subtitles);
            if cli.record_live {
                println!("Recording live stream. Press Ctrl+C to stop and save.");
            }
            let label = if cli.record_live { "Live stream" } else { "Stream" };
            let result = run_parts(label, grabber.progress(), grabber.control(), grabber.run()).await;
            for note in grabber.take_notes() {
                eprintln!("{}", note);
            }
            return result;
        }

        let mut engine = DownloadEngine::new(&url, dir.as_deref(), cli.filename.as_deref(), cli.connections, limit);
        if let Some(ref r) = cli.referer {
            engine.add_header("Referer", r)?;
        }
        if let Some(ref c) = cli.cookie {
            engine.add_header("Cookie", c)?;
        }
        if let Some(ref ua) = cli.user_agent {
            engine.set_user_agent(ua);
        }

        let control = engine.control();
        tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                control.stop();
            }
        });

        let segments = engine.segments.clone();
        let speed = engine.current_speed_bps.clone();
        let info = engine.info.clone();
        let reporter = tokio::spawn(async move {
            #[cfg(windows)]
            let ansi = !quiet && crossterm::ansi_support::supports_ansi();
            #[cfg(not(windows))]
            let ansi = !quiet;
            loop {
                tokio::time::sleep(Duration::from_millis(if ansi { 500 } else { 2000 })).await;
                let i = info.lock().unwrap().clone();
                if !i.probed {
                    continue;
                }
                if ansi {
                    TerminalVisualizer::render(&i.filename, i.total_size, i.resumable, &segments, &speed).await;
                } else {
                    let done: u64 = segments.read().await.iter().map(|s| s.downloaded_bytes()).sum();
                    let total = i.total_size.map(format_bytes).unwrap_or_else(|| "?".to_string());
                    println!("{}: {} / {} at {}/s", i.filename, format_bytes(done), total, format_bytes(*speed.lock().await as u64));
                }
            }
        });

        let res = engine.run().await;
        reporter.abort();
        match res {
            Ok(()) => {
                println!("Saved {} ({})", engine.output_path().display(), format_bytes(engine.total_size.unwrap_or(0)));
                Ok(())
            }
            Err(e) if e.is::<DownloadStopped>() => {
                println!("Stopped. Run the same command again to resume.");
                Ok(())
            }
            Err(e) => Err(e),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn idm_switches_are_normalized() {
        let out = normalize_idm_args(s(&["klippo", "/d", "https://a.com/x.zip", "/P", "C:\\dl", "/f", "y.zip", "/a", "/n", "/h"]));
        assert_eq!(out, s(&["klippo", "-d", "https://a.com/x.zip", "-p", "C:\\dl", "-f", "y.zip", "-a", "-n"]));
        let cli = Cli::parse_from(out);
        assert!(cli.add_to_queue && cli.silent && !cli.quit);
        assert_eq!(cli.path.as_deref(), Some("C:\\dl"));
    }

    #[test]
    fn speed_limits() {
        assert_eq!(parse_limit("2M").unwrap(), 2 * 1024 * 1024);
        assert_eq!(parse_limit("500k").unwrap(), 500 * 1024);
        assert_eq!(parse_limit("300").unwrap(), 300 * 1024);
        assert_eq!(parse_limit("1.5g").unwrap(), 3 * 512 * 1024 * 1024);
        assert_eq!(parse_limit(" 2MB ").unwrap(), 2 * 1024 * 1024);
        assert_eq!(parse_limit("500 kb/s").unwrap(), 500 * 1024);
        assert_eq!(parse_limit("0").unwrap(), 0, "0 is no limit");
        assert_eq!(parse_limit("0.0001").unwrap(), 1, "a very small limit is not 'no limit'");
        // These were "no limit" before: the user asked for a limit and got none.
        for bad in ["fast", "", "-5", "-1M", "nan", "inf", "1e400", "M", "5X"] {
            assert!(parse_limit(bad).is_err(), "{:?} is not a speed", bad);
        }
    }

    #[test]
    fn stream_downloads_get_the_request_settings() {
        use reqwest::header::{COOKIE, REFERER};
        let cli = Cli::parse_from(s(&["klippo", "--cli", "-d", "https://a.com/v.m3u8", "--referer", "https://a.com/watch", "--cookie", "sid=1; t=2", "--user-agent", " Player/1 "]));
        let options = request_options(&cli).unwrap();
        assert_eq!(options.headers.get(REFERER).unwrap(), "https://a.com/watch");
        assert_eq!(options.headers.get(COOKIE).unwrap(), "sid=1; t=2");
        assert_eq!(options.user_agent, "Player/1");

        let plain = request_options(&Cli::parse_from(s(&["klippo", "-d", "https://a.com/v.m3u8"]))).unwrap();
        assert!(plain.headers.is_empty());
        assert_eq!(plain.user_agent, RequestOptions::default().user_agent);
        // A line break in a header value is refused, not sent.
        assert!(request_options(&Cli::parse_from(s(&["klippo", "-d", "https://a.com/v.m3u8", "--cookie", "a=1\r\nX: y"]))).is_err());
    }

    #[test]
    fn ftp_addresses_are_downloads() {
        assert!(looks_like_url("ftp://ftp.example.org/pub/file.iso"));
        assert!(looks_like_url("HTTPS://example.org/a"));
        assert!(!looks_like_url("install-host"));
        // An ftp:// address alone is the download, not an unknown command.
        let cli = Cli::parse_from(normalize_idm_args(s(&["klippo", "ftp://ftp.example.org/pub/file.iso"])));
        assert!(cli.command.as_deref().is_some_and(looks_like_url));
    }

    #[test]
    fn magnet_links_and_torrent_files_are_downloads() {
        assert!(looks_like_url("magnet:?xt=urn:btih:c12fe1c06bba254a9dc9f519b335aa7c1367a88a"));
        assert!(looks_like_url("C:\\Users\\a\\Downloads\\linux.torrent"));
        assert!(looks_like_url("linux.torrent"));
        assert!(!looks_like_url("install-host"));
        // A .torrent file in this folder goes to the window as a full path.
        let full = full_source("linux.torrent".to_string());
        assert!(std::path::Path::new(&full).is_absolute(), "{}", full);
        assert!(full.ends_with("linux.torrent"));
        let magnet = "magnet:?xt=urn:btih:c12fe1c06bba254a9dc9f519b335aa7c1367a88a".to_string();
        assert_eq!(full_source(magnet.clone()), magnet);
        assert_eq!(full_source("https://x.org/a.torrent".to_string()), "https://x.org/a.torrent");
    }

    #[test]
    fn live_recording_requires_explicit_console_mode_and_cannot_be_queued() {
        let url = "https://a.example/live.m3u8";
        assert!(!Cli::parse_from(s(&["klippo", "--cli", url])).record_live);
        assert!(Cli::parse_from(s(&["klippo", "--cli", "--record-live", url])).record_live);
        assert!(Cli::try_parse_from(s(&["klippo", "--record-live", url])).is_err());
        assert!(Cli::try_parse_from(s(&["klippo", "--cli", "--record-live", "-a", url])).is_err());
    }

    #[test]
    fn progress_lines() {
        let progress = HlsProgress::default();
        progress.bytes.store(2 * 1024 * 1024, Ordering::Relaxed);
        assert_eq!(parts_line("FTP", &progress), format!("FTP: {}", format_bytes(2 * 1024 * 1024)));
        progress.known_total.store(8 * 1024 * 1024, Ordering::Relaxed);
        assert_eq!(parts_line("FTP", &progress), format!("FTP: {} / {}", format_bytes(2 * 1024 * 1024), format_bytes(8 * 1024 * 1024)));
        progress.known_total.store(0, Ordering::Relaxed);
        progress.total_parts.store(40, Ordering::Relaxed);
        progress.done_parts.store(10, Ordering::Relaxed);
        assert_eq!(parts_line("HLS", &progress), format!("HLS parts 10/40  ({})", format_bytes(2 * 1024 * 1024)));
        progress.recorded_ms.store(61_800, Ordering::Relaxed);
        assert_eq!(parts_line("Live HLS", &progress), format!("Recorded 1:01  ({})", format_bytes(2 * 1024 * 1024)));
    }
}
