//! FTP downloads (`ftp://user:password@host:port/path`):
//! one connection, resumed with REST, passive (PASV) or active mode, and
//! optionally through a SOCKS5 proxy (control and data connections).

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use percent_encoding::percent_decode_str;
use suppaftp::types::FileType;
use suppaftp::{FtpStream, Mode};
use tokio::sync::watch;

use super::engine::DownloadStopped;
use super::hls::{HlsControl, HlsProgress};

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// How the FTP connection is made.
#[derive(Debug, Clone)]
pub struct FtpOptions {
    /// PASV (the "Use FTP in PASV mode" option); active mode otherwise.
    pub passive: bool,
    /// SOCKS5 proxy `host:port` for both connections.
    pub socks: Option<String>,
    /// Login for the SOCKS5 proxy.
    pub socks_login: Option<(String, String)>,
    /// Server login when the address has none ("Use authorization", Site Logins).
    pub login: Option<(String, String)>,
}

impl Default for FtpOptions {
    fn default() -> Self {
        Self { passive: true, socks: None, socks_login: None, login: None }
    }
}

/// A server that sends no data for this time has stopped the transfer.
const STALL_TIMEOUT: Duration = Duration::from_secs(60);

pub struct FtpGrabber {
    url: String,
    output_path: PathBuf,
    options: FtpOptions,
    progress: Arc<HlsProgress>,
    cancel_tx: Arc<watch::Sender<bool>>,
    cancel_rx: watch::Receiver<bool>,
}

/// True for `ftp://` addresses.
pub fn is_ftp_url(url: &str) -> bool {
    url.trim().get(..6).is_some_and(|s| s.eq_ignore_ascii_case("ftp://"))
}

impl FtpGrabber {
    pub fn new<P: AsRef<Path>>(url: &str, output_path: P) -> Self {
        let (cancel_tx, cancel_rx) = watch::channel(false);
        Self {
            url: url.trim().to_string(),
            output_path: output_path.as_ref().to_path_buf(),
            options: FtpOptions::default(),
            progress: Arc::new(HlsProgress::default()),
            cancel_tx: Arc::new(cancel_tx),
            cancel_rx,
        }
    }

    pub fn set_options(&mut self, options: FtpOptions) {
        self.options = options;
    }

    pub fn progress(&self) -> Arc<HlsProgress> {
        self.progress.clone()
    }

    pub fn control(&self) -> HlsControl {
        HlsControl::new(self.cancel_tx.clone())
    }

    /// Downloads (or resumes) the file; returns where it was saved.
    pub async fn run(&self) -> Result<PathBuf, BoxError> {
        let (url, out, options, progress, cancel) =
            (self.url.clone(), self.output_path.clone(), self.options.clone(), self.progress.clone(), self.cancel_rx.clone());
        tokio::task::spawn_blocking(move || download(&url, &out, &options, &progress, &cancel))
            .await
            .map_err(|e| format!("Internal error: {}", e))?
    }
}

/// A TCP connection to `target`, through the SOCKS5 proxy when there is one.
fn connect(target: &str, options: &FtpOptions) -> std::io::Result<TcpStream> {
    let stream = match (&options.socks, &options.socks_login) {
        (Some(proxy), Some((user, pass))) => socks::Socks5Stream::connect_with_password(proxy.as_str(), target, user, pass)?.into_inner(),
        (Some(proxy), None) => socks::Socks5Stream::connect(proxy.as_str(), target)?.into_inner(),
        (None, _) => {
            // Every address of the host in turn, like a browser: an IPv6
            // address first is common, and the network may not route it.
            use std::net::ToSocketAddrs;
            let mut last = std::io::Error::other("host not found");
            let mut found = None;
            for addr in target.to_socket_addrs()? {
                match TcpStream::connect_timeout(&addr, Duration::from_secs(30)) {
                    Ok(s) => {
                        found = Some(s);
                        break;
                    }
                    Err(e) => last = e,
                }
            }
            found.ok_or(last)?
        }
    };
    stream.set_read_timeout(Some(Duration::from_secs(60)))?;
    Ok(stream)
}

fn download(url: &str, out: &Path, options: &FtpOptions, progress: &HlsProgress, cancel: &watch::Receiver<bool>) -> Result<PathBuf, BoxError> {
    let parsed = url::Url::parse(url).map_err(|e| format!("Bad FTP address: {}", e))?;
    let host = parsed.host_str().ok_or("The FTP address has no server name")?.to_string();
    let port = parsed.port().unwrap_or(21);
    let decode = |s: &str| percent_decode_str(s).decode_utf8_lossy().to_string();
    let (user, pass) = match (parsed.username(), &options.login) {
        ("", Some((u, p))) if !u.is_empty() => (u.clone(), p.clone()),
        ("", _) => ("anonymous".to_string(), "klippo@".to_string()),
        (u, _) => (decode(u), parsed.password().map(decode).unwrap_or_else(|| "klippo@".to_string())),
    };
    let path = decode(parsed.path());
    if path.is_empty() || path.ends_with('/') {
        return Err("The FTP address names a folder, not a file".into());
    }
    let target = format!("{}:{}", host, port);

    let control = connect(&target, options).map_err(|e| format!("Cannot connect to {}: {}", target, e))?;
    let mut ftp = FtpStream::connect_with_stream(control).map_err(|e| format!("FTP server did not answer: {}", e))?;
    if options.socks.is_some() {
        let opts = options.clone();
        ftp = ftp.passive_stream_builder(move |addr| connect(&addr.to_string(), &opts).map_err(suppaftp::FtpError::ConnectionError));
    }
    if !options.passive {
        ftp = ftp.active_mode(Duration::from_secs(30));
    }
    ftp.set_mode(if options.passive { Mode::Passive } else { Mode::Active });
    ftp.login(user.as_str(), pass.as_str()).map_err(|e| format!("FTP login failed: {}", e))?;
    ftp.transfer_type(FileType::Binary)?;

    let total = ftp.size(&path).ok().map(|s| s as u64);
    progress.total_parts.store(1, Ordering::Relaxed);
    progress.known_total.store(total.unwrap_or(0), Ordering::Relaxed);

    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let existing = fs::metadata(out).map(|m| m.len()).unwrap_or(0);
    let mut offset = 0;
    if existing > 0 && total.is_some_and(|t| existing <= t) && ftp.resume_transfer(existing as usize).is_ok() {
        offset = existing;
    }
    if total.is_some_and(|t| t == offset && t > 0) {
        progress.bytes.store(offset, Ordering::Relaxed);
        progress.done_parts.store(1, Ordering::Relaxed);
        let _ = ftp.quit();
        return Ok(out.to_path_buf());
    }
    let mut file = if offset > 0 {
        OpenOptions::new().append(true).open(out)?
    } else {
        fs::File::create(out)?
    };
    progress.bytes.store(offset, Ordering::Relaxed);

    let mut stream = ftp.retr_as_stream(&path).map_err(|e| format!("The server refused the file: {}", e))?;
    // The data connection that the library makes has no time limit: a server
    // that sent nothing more held the download, and its pause, without end.
    let socket = stream.get_ref().get_ref();
    let _ = socket.set_read_timeout(Some(STALL_TIMEOUT));
    // A pause closes the data connection, so the read below returns at once.
    let watcher = socket.try_clone().ok().map(|socket| StopWatcher::start(socket, cancel.clone()));
    let mut buf = vec![0u8; 64 * 1024];
    let mut done = offset;
    loop {
        let read = stream.read(&mut buf);
        if *cancel.borrow() {
            drop(watcher);
            drop(stream);
            // The server can be the cause of the pause: do not wait long for its goodbye.
            let _ = ftp.get_ref().set_read_timeout(Some(Duration::from_secs(2)));
            let _ = ftp.quit();
            return Err(Box::new(DownloadStopped));
        }
        let n = match read {
            Ok(n) => n,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => {
                return Err(format!("The FTP server sent no data for {} seconds", STALL_TIMEOUT.as_secs()).into());
            }
            Err(e) => return Err(e.into()),
        };
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])?;
        done += n as u64;
        progress.bytes.store(done, Ordering::Relaxed);
    }
    drop(watcher);
    file.flush()?;
    stream.finish().map_err(|e| format!("The transfer did not finish: {}", e))?;
    let _ = ftp.quit();
    if let Some(t) = total.filter(|t| done < *t) {
        return Err(format!("The server sent {} of {} bytes", done, t).into());
    }
    progress.done_parts.store(1, Ordering::Relaxed);
    Ok(out.to_path_buf())
}

/// Closes a socket when the download is stopped, so a read that waits for
/// data returns. It ends when it is dropped.
struct StopWatcher {
    done: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl StopWatcher {
    fn start(socket: TcpStream, cancel: watch::Receiver<bool>) -> Self {
        let done = Arc::new(AtomicBool::new(false));
        let ended = done.clone();
        let thread = std::thread::spawn(move || {
            while !ended.load(Ordering::Relaxed) {
                if *cancel.borrow() {
                    let _ = socket.shutdown(std::net::Shutdown::Both);
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        Self { done, thread: Some(thread) }
    }
}

impl Drop for StopWatcher {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::time::Instant;

    /// An FTP server for one download on 127.0.0.1. It sends the first `first`
    /// bytes of `data` at once and the other bytes after a message on `release`.
    fn ftp_server(data: Vec<u8>, first: usize, release: mpsc::Receiver<()>) -> u16 {
        let control = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = control.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (stream, _) = control.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut out = stream;
            let mut say = |text: &str| {
                let _ = out.write_all(format!("{}\r\n", text).as_bytes());
            };
            say("220 ready");
            let mut data_listener = None;
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                let command = line.split_whitespace().next().unwrap_or("").to_ascii_uppercase();
                match command.as_str() {
                    "USER" => say("331 password please"),
                    "PASS" => say("230 logged in"),
                    "TYPE" => say("200 ok"),
                    "SIZE" => say(&format!("213 {}", data.len())),
                    "PASV" => {
                        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                        let p = listener.local_addr().unwrap().port();
                        say(&format!("227 Entering Passive Mode (127,0,0,1,{},{})", p >> 8, p & 255));
                        data_listener = Some(listener);
                    }
                    "RETR" => {
                        let (mut conn, _) = data_listener.take().unwrap().accept().unwrap();
                        say("150 here it comes");
                        let _ = conn.write_all(&data[..first]);
                        conn.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
                        loop {
                            if release.try_recv().is_ok() {
                                let _ = conn.write_all(&data[first..]);
                                drop(conn);
                                say("226 transfer complete");
                                break;
                            }
                            // The client closed the data connection (a pause).
                            if matches!(conn.read(&mut [0u8; 1]), Ok(0)) {
                                say("426 transfer aborted");
                                break;
                            }
                        }
                    }
                    "QUIT" => {
                        say("221 bye");
                        return;
                    }
                    _ => say("502 not implemented"),
                }
            }
        });
        port
    }

    #[tokio::test]
    async fn a_file_comes_complete_from_the_server() {
        let data: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let (release, wait) = mpsc::channel();
        release.send(()).unwrap();
        let port = ftp_server(data.clone(), 1000, wait);
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("file.bin");
        let grabber = FtpGrabber::new(&format!("ftp://127.0.0.1:{}/pub/file.bin", port), &out);
        let progress = grabber.progress();
        assert_eq!(grabber.run().await.unwrap(), out);
        assert_eq!(fs::read(&out).unwrap(), data);
        assert_eq!(progress.bytes.load(Ordering::Relaxed), 200_000);
        assert_eq!(progress.done_parts.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn a_pause_does_not_wait_for_a_server_that_sends_nothing() {
        let data = vec![7u8; 50_000];
        // The sender stays, and no message comes: the server stops after 1000 bytes.
        let (_release, wait) = mpsc::channel();
        let port = ftp_server(data, 1000, wait);
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("stalled.bin");
        let grabber = FtpGrabber::new(&format!("ftp://127.0.0.1:{}/stalled.bin", port), &out);
        let (control, progress) = (grabber.control(), grabber.progress());
        let job = tokio::spawn(async move { grabber.run().await.map_err(|e| e.is::<DownloadStopped>()) });

        let started = Instant::now();
        while progress.bytes.load(Ordering::Relaxed) < 1000 {
            assert!(started.elapsed() < Duration::from_secs(10), "the first bytes did not come");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let paused = Instant::now();
        control.stop();
        let result = tokio::time::timeout(Duration::from_secs(10), job).await.expect("the pause must not wait for data").unwrap();
        assert_eq!(result, Err(true), "the download stopped because the user stopped it");
        assert!(paused.elapsed() < Duration::from_secs(3), "the pause took {:?}", paused.elapsed());
        assert_eq!(fs::metadata(&out).unwrap().len(), 1000, "the bytes that came are kept");
    }

    #[test]
    fn ftp_addresses() {
        assert!(is_ftp_url("ftp://ftp.example.com/pub/file.zip"));
        assert!(is_ftp_url("FTP://host/a"));
        assert!(!is_ftp_url("https://example.com/a"));
    }

    #[test]
    fn connect_tries_every_address() {
        // "localhost" gives ::1 first on Windows; the server is on 127.0.0.1 only.
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let target = format!("localhost:{}", server.local_addr().unwrap().port());
        let stream = connect(&target, &FtpOptions::default()).unwrap();
        assert_eq!(stream.peer_addr().unwrap(), server.local_addr().unwrap());
    }
}
