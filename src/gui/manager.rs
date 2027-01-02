use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::task::JoinHandle;

use crate::core::engine::{DownloadEngine, EngineControl, EngineStatus};
use crate::core::hls::{HLSGrabber, HlsControl, HlsProgress};
use crate::core::video::chapters::{Export, Plan as ChapterPlan};
use crate::core::youtube::{YoutubeGrabber, YoutubeSpec};
use crate::core::http::RequestOptions;
use crate::core::rate_limiter::TokenBucketLimiter;
use crate::core::segment::{Segment, SegmentStatus};
use super::state::{DownloadKind, DownloadStatus, HashAlgo, SegmentSnapshot};

/// Everything the supervisor needs to run one download.
#[derive(Debug, Clone)]
pub struct DownloadRequest {
    pub id: u64,
    pub kind: DownloadKind,
    pub url: String,
    pub save_path: PathBuf,
    /// The name may be replaced by the server's Content-Disposition name.
    pub filename_auto: bool,
    pub connections: usize,
    /// Per-file limit in bytes per second (0 = none).
    pub speed_limit_bps: u64,
    pub request: RequestOptions,
    /// Discard saved progress (Redownload).
    pub fresh: bool,
    /// Fail closed if automatic recovery cannot reuse the saved segment map.
    pub protect_partial: bool,
    pub max_retries: u32,
    pub ignore_time_changes: bool,
    /// Give the finished file the server's Last-Modified time.
    pub set_file_time: bool,
    /// Stream session for `DownloadKind::Youtube`.
    pub youtube: Option<YoutubeSpec>,
    /// Estimated input bytes for streams before the final container is written.
    pub stream_estimate: Option<u64>,
    pub record_live: bool,
    pub ffmpeg: String,
    pub chapter_plan: Option<ChapterPlan>,
    /// Separate audio stream of an HLS or DASH-style video.
    pub audio_url: Option<String>,
    /// How `DownloadKind::Ftp` connects.
    pub ftp: crate::core::ftp::FtpOptions,
    /// Save MPEG-TS streams (H.264 and AAC) as MP4.
    pub ts_to_mp4: bool,
    /// Audio languages to choose first (HLS and DASH streams).
    pub audio_langs: Vec<String>,
    /// Subtitle languages to save when none were chosen (None: no subtitles; empty: all).
    pub subtitle_langs: Option<Vec<String>>,
    /// The subtitles chosen in the dialog (None: by `subtitle_langs`).
    pub subtitles: Option<Vec<crate::core::tracks::Track>>,
    /// The master playlist of an HLS quality from the browser.
    pub master_url: Option<String>,
    /// Content keys and Widevine device from the settings.
    pub drm: crate::core::drm::DrmOptions,
    /// DRM metadata sent by the browser extension.
    pub drm_info: Option<crate::core::drm::DrmInfo>,
    /// `DownloadKind::Torrent`: the info hash from an earlier start (its metadata is kept).
    pub torrent_hash: Option<String>,
    /// The torrent's files to download (None: all).
    pub torrent_files: Option<Vec<usize>>,
    /// DHT, upload limit and data folder for torrents.
    pub torrent: crate::core::torrent::TorrentSettings,
}

/// Server facts for the "Enter new address" dialog.
#[derive(Debug, Clone)]
pub struct ProbeInfo {
    pub url: String,
    pub filename: String,
    pub total_size: Option<u64>,
    pub resumable: bool,
    pub content_type: Option<String>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

#[derive(Debug)]
pub enum GuiEvent {
    Recorded { id: u64, seconds: u64 },
    SavingChapter { id: u64, step: usize },
    /// The probe resolved the real name, size and range support.
    Info {
        id: u64,
        filename: String,
        save_path: PathBuf,
        total: Option<u64>,
        resumable: bool,
    },
    Progress {
        id: u64,
        downloaded: u64,
        total: Option<u64>,
        speed_bps: f64,
        eta_seconds: Option<u64>,
        segments: Vec<SegmentSnapshot>,
    },
    StatusChanged {
        id: u64,
        status: DownloadStatus,
        error: Option<String>,
    },
    Completed {
        id: u64,
        save_path: PathBuf,
    },
    /// The server's size, date and ETag of a finished file (for synchronization).
    Version {
        id: u64,
        version: crate::gui::sync::ServerVersion,
    },
    ProbeResult {
        probe_id: u64,
        result: Result<Box<ProbeInfo>, String>,
    },
    /// The audio languages and subtitles of a stream, for the dialog.
    Tracks {
        probe_id: u64,
        result: Result<crate::core::tracks::StreamTracks, String>,
    },
    /// A torrent's name and files, for the dialog.
    TorrentProbe {
        probe_id: u64,
        result: Result<crate::core::torrent::TorrentInfo, String>,
    },
    /// A running torrent's name and files are known.
    TorrentInfo {
        id: u64,
        info: crate::core::torrent::TorrentInfo,
    },
    /// A problem that did not stop the download (a subtitle file that failed).
    Note {
        id: u64,
        text: String,
    },
    HashResult {
        id: u64,
        result: Result<String, String>,
    },
}

enum Command {
    Start(Box<DownloadRequest>),
    Stop { id: u64 },
    /// Stops the download, then deletes the given files and folders.
    Remove { id: u64, delete_paths: Vec<PathBuf> },
    SetSpeedLimit { id: u64, bps: u64 },
    SetGlobalLimit { bps: u64 },
    Probe { probe_id: u64, url: String, dir: PathBuf, request: Box<RequestOptions> },
    Tracks { probe_id: u64, url: String, master_url: Option<String>, languages: Vec<String>, request: Box<RequestOptions> },
    TorrentProbe { probe_id: u64, url: String, request: Box<RequestOptions>, settings: crate::core::torrent::TorrentSettings },
    Hash { id: u64, path: PathBuf, algo: HashAlgo },
    Shutdown { done: Sender<()> },
}

enum Control {
    Http(EngineControl),
    Hls(HlsControl),
}

impl Control {
    fn discard(&self) {
        match self {
            Control::Http(c) => c.stop(),
            Control::Hls(c) => c.cancel(),
        }
    }

    fn stop(&self) {
        match self {
            Control::Http(c) => c.stop(),
            Control::Hls(c) => c.stop(),
        }
    }
}

struct Task {
    control: Control,
    handle: JoinHandle<()>,
}

/// Sends events to the GUI and wakes it up.
#[derive(Clone)]
struct EventSink {
    tx: Sender<GuiEvent>,
    ctx: Arc<Mutex<Option<egui::Context>>>,
}

impl EventSink {
    fn send(&self, event: GuiEvent) {
        let _ = self.tx.send(event);
        if let Some(ctx) = self.ctx.lock().unwrap().as_ref() {
            ctx.request_repaint();
        }
    }
}

pub struct DownloadManagerBridge {
    cmd_tx: UnboundedSender<Command>,
    event_rx: Receiver<GuiEvent>,
    repaint_ctx: Arc<Mutex<Option<egui::Context>>>,
}

impl Default for DownloadManagerBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl DownloadManagerBridge {
    pub fn new() -> Self {
        let (cmd_tx, cmd_rx) = unbounded_channel::<Command>();
        let (event_tx, event_rx) = channel::<GuiEvent>();
        let repaint_ctx = Arc::new(Mutex::new(None));
        let sink = EventSink { tx: event_tx, ctx: repaint_ctx.clone() };

        // Background supervisor thread with a dedicated Tokio runtime
        thread::Builder::new()
            .name("klippo-download-coordinator".to_string())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(4)
                    .enable_all()
                    .build()
                    .expect("Failed to initialize background Tokio runtime");
                rt.block_on(supervisor(cmd_rx, sink));
            })
            .expect("Failed to spawn Klippo download supervisor thread");

        Self { cmd_tx, event_rx, repaint_ctx }
    }

    /// Lets background events wake the GUI immediately.
    pub fn set_repaint_context(&self, ctx: &egui::Context) {
        *self.repaint_ctx.lock().unwrap() = Some(ctx.clone());
    }

    pub fn start_download(&self, request: DownloadRequest) {
        let _ = self.cmd_tx.send(Command::Start(Box::new(request)));
    }

    pub fn pause_download(&self, id: u64) {
        let _ = self.cmd_tx.send(Command::Stop { id });
    }

    /// Stops the download and deletes `delete_paths` once its files are closed.
    pub fn remove_download(&self, id: u64, delete_paths: Vec<PathBuf>) {
        let _ = self.cmd_tx.send(Command::Remove { id, delete_paths });
    }

    pub fn set_speed_limit(&self, id: u64, bps: u64) {
        let _ = self.cmd_tx.send(Command::SetSpeedLimit { id, bps });
    }

    pub fn set_global_speed_limit(&self, bps: u64) {
        let _ = self.cmd_tx.send(Command::SetGlobalLimit { bps });
    }

    pub fn probe(&self, probe_id: u64, url: String, dir: PathBuf, request: RequestOptions) {
        let _ = self.cmd_tx.send(Command::Probe { probe_id, url, dir, request: Box::new(request) });
    }

    /// Reads the audio languages and subtitles of a stream (`GuiEvent::Tracks`).
    pub fn probe_tracks(&self, probe_id: u64, url: String, master_url: Option<String>, languages: Vec<String>, request: RequestOptions) {
        let _ = self.cmd_tx.send(Command::Tracks { probe_id, url, master_url, languages, request: Box::new(request) });
    }

    /// Reads a torrent's name and files (`GuiEvent::TorrentProbe`). A magnet
    /// link asks peers for them; after 2 minutes without an answer it gives up.
    pub fn probe_torrent(&self, probe_id: u64, url: String, request: RequestOptions, settings: crate::core::torrent::TorrentSettings) {
        let _ = self.cmd_tx.send(Command::TorrentProbe { probe_id, url, request: Box::new(request), settings });
    }

    pub fn compute_hash(&self, id: u64, path: PathBuf, algo: HashAlgo) {
        let _ = self.cmd_tx.send(Command::Hash { id, path, algo });
    }

    /// Stops every download and waits (bounded) until resume data is saved.
    pub fn shutdown(&self, timeout: Duration) {
        let (done_tx, done_rx) = channel();
        if self.cmd_tx.send(Command::Shutdown { done: done_tx }).is_ok() {
            let _ = done_rx.recv_timeout(timeout);
        }
    }

    pub fn try_recv_event(&self) -> Option<GuiEvent> {
        self.event_rx.try_recv().ok()
    }
}

async fn supervisor(mut cmd_rx: UnboundedReceiver<Command>, sink: EventSink) {
    let global_limiter = TokenBucketLimiter::new(0);
    let mut tasks: HashMap<u64, Task> = HashMap::new();

    while let Some(cmd) = cmd_rx.recv().await {
        tasks.retain(|_, t| !t.handle.is_finished());
        match cmd {
            Command::Start(request) => {
                let id = request.id;
                // A previous run of the same item must release the file first.
                let previous = tasks.remove(&id);
                if let Some(ref p) = previous {
                    p.control.discard();
                }
                let (control, job) = build_job(*request, global_limiter.clone(), sink.clone());
                let handle = tokio::spawn(async move {
                    if let Some(p) = previous {
                        let _ = p.handle.await;
                    }
                    job.await;
                });
                tasks.insert(id, Task { control, handle });
            }
            Command::Stop { id } => {
                if let Some(task) = tasks.get(&id) {
                    task.control.stop();
                }
            }
            Command::Remove { id, delete_paths } => {
                let task = tasks.remove(&id);
                if let Some(ref t) = task {
                    t.control.discard();
                }
                tokio::spawn(async move {
                    if let Some(t) = task {
                        let _ = t.handle.await;
                    }
                    for path in delete_paths {
                        if path.is_dir() {
                            let _ = crate::core::video::resume::discard_directory(&path);
                        } else if path.exists() {
                            let _ = std::fs::remove_file(&path);
                        }
                    }
                });
            }
            Command::SetSpeedLimit { id, bps } => {
                if let Some(Task { control: Control::Http(c), .. }) = tasks.get(&id) {
                    c.set_speed_limit(bps);
                }
            }
            Command::SetGlobalLimit { bps } => global_limiter.set_limit(bps),
            Command::Probe { probe_id, url, dir, request } => {
                let sink = sink.clone();
                tokio::spawn(async move {
                    let result = probe(&url, &dir, *request).await.map(Box::new);
                    sink.send(GuiEvent::ProbeResult { probe_id, result });
                });
            }
            Command::Tracks { probe_id, url, master_url, languages, request } => {
                let sink = sink.clone();
                tokio::spawn(async move {
                    let found = crate::core::hls::stream_tracks_for(&url, master_url.as_deref(), &request, &languages, true);
                    let result = match tokio::time::timeout(Duration::from_secs(25), found).await {
                        Err(_) => Err("Connection timed out".to_string()),
                        Ok(r) => r.map_err(|e| e.to_string()),
                    };
                    sink.send(GuiEvent::Tracks { probe_id, result });
                });
            }
            Command::TorrentProbe { probe_id, url, request, settings } => {
                let sink = sink.clone();
                tokio::spawn(async move {
                    let found = crate::core::torrent::read_info(&url, &request, &settings);
                    let result = match tokio::time::timeout(Duration::from_secs(120), found).await {
                        Err(_) => Err("No peer sent the torrent's file list in 2 minutes".to_string()),
                        Ok(r) => r.map(|(info, _, _)| info).map_err(|e| e.to_string()),
                    };
                    sink.send(GuiEvent::TorrentProbe { probe_id, result });
                });
            }
            Command::Hash { id, path, algo } => {
                let sink = sink.clone();
                tokio::task::spawn_blocking(move || {
                    let result = hash_file(&path, algo).map_err(|e| e.to_string());
                    sink.send(GuiEvent::HashResult { id, result });
                });
            }
            Command::Shutdown { done } => {
                for task in tasks.values() {
                    task.control.stop();
                }
                let handles: Vec<JoinHandle<()>> = tasks.drain().map(|(_, t)| t.handle).collect();
                tokio::spawn(async move {
                    futures_util::future::join_all(handles).await;
                    let _ = done.send(());
                });
            }
        }
    }
}

pub(super) async fn probe(url: &str, dir: &Path, request: RequestOptions) -> Result<ProbeInfo, String> {
    let mut engine = DownloadEngine::new(url, Some(dir), None, 1, 0);
    engine.set_request_options(request);
    match tokio::time::timeout(Duration::from_secs(25), engine.probe_server()).await {
        Err(_) => Err("Connection timed out".to_string()),
        Ok(Err(e)) => Err(e.to_string()),
        Ok(Ok(())) => Ok(ProbeInfo {
            url: url.to_string(),
            filename: engine.suggested_filename().to_string(),
            total_size: engine.total_size,
            resumable: engine.resumable,
            content_type: engine.content_type.clone(),
            etag: engine.etag.clone(),
            last_modified: engine.last_modified.clone(),
        }),
    }
}

/// Hashes a file with the chosen algorithm and returns a lowercase hex string.
/// The "Check Sum" dialog offers the same four: CRC32, MD5, SHA-1 and SHA-256.
pub(super) fn hash_file(path: &Path, algo: HashAlgo) -> std::io::Result<String> {
    // One streaming pass; each RustCrypto hasher shares the `Digest` trait.
    fn digest<D: sha2::Digest>(mut file: std::fs::File) -> std::io::Result<String> {
        use std::io::Read;
        let mut hasher = D::new();
        let mut buffer = vec![0u8; 1024 * 1024];
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            hasher.update(&buffer[..count]);
        }
        let out = hasher.finalize();
        Ok(out.iter().map(|b| format!("{:02x}", b)).collect::<String>())
    }

    let file = std::fs::File::open(path)?;
    match algo {
        HashAlgo::Crc32 => {
            use std::io::Read;
            let mut file = file;
            let mut hasher = crc32fast::Hasher::new();
            let mut buffer = vec![0u8; 1024 * 1024];
            loop {
                let count = file.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                hasher.update(&buffer[..count]);
            }
            Ok(format!("{:08x}", hasher.finalize()))
        }
        HashAlgo::Md5 => digest::<md5::Md5>(file),
        HashAlgo::Sha1 => digest::<sha1::Sha1>(file),
        HashAlgo::Sha256 => digest::<sha2::Sha256>(file),
    }
}

type Job = Pin<Box<dyn Future<Output = ()> + Send>>;
type ChapterJob = (Export, tokio::sync::watch::Receiver<bool>);

async fn finish_chapters(id: u64, source: &Path, (export, cancel): ChapterJob, sink: &EventSink) {
    sink.send(GuiEvent::StatusChanged { id, status: DownloadStatus::Converting, error: None });
    match export.run(source, cancel, |step| sink.send(GuiEvent::SavingChapter { id, step })).await {
        Ok((save_path, size)) => {
            sink.send(GuiEvent::Progress {
                id,
                downloaded: size,
                total: Some(size),
                speed_bps: 0.,
                eta_seconds: None,
                segments: Vec::new(),
            });
            sink.send(GuiEvent::StatusChanged { id, status: DownloadStatus::Completed, error: None });
            sink.send(GuiEvent::Completed { id, save_path });
        }
        Err(e) if e.is::<crate::core::DownloadStopped>() => {
            sink.send(GuiEvent::StatusChanged { id, status: DownloadStatus::Cancelled, error: None });
        }
        Err(e) => sink.send(GuiEvent::StatusChanged { id, status: DownloadStatus::Failed, error: Some(e.to_string()) }),
    }
}

fn build_job(mut req: DownloadRequest, global_limiter: TokenBucketLimiter, sink: EventSink) -> (Control, Job) {
    let prepare = |plan: ChapterPlan| {
        if req.record_live || !matches!(req.kind, DownloadKind::Http | DownloadKind::Hls | DownloadKind::Youtube) {
            return Err("Chapters require a completed video or audio source.".into());
        }
        plan.prepare(&req.save_path)
    };
    let chapters = match req.chapter_plan.take().map(prepare).transpose() {
        Ok(export) => export,
        Err(e) => {
            let control = HlsControl::new(Arc::new(tokio::sync::watch::channel(false).0));
            return (Control::Hls(control), Box::pin(async move {
                sink.send(GuiEvent::StatusChanged { id: req.id, status: DownloadStatus::Failed, error: Some(e.to_string()) });
            }));
        }
    };
    match req.kind {
        DownloadKind::Http => {
            if let Some(export) = &chapters {
                req.save_path = export.source();
                req.filename_auto = false;
            }
            let dir = req.save_path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
            let fname = req
                .save_path
                .file_name()
                .map(|f| f.to_string_lossy().to_string())
                .unwrap_or_else(|| "download".to_string());
            let mut engine = DownloadEngine::new(&req.url, Some(&dir), Some(&fname), req.connections, req.speed_limit_bps);
            engine.set_filename_explicit(!req.filename_auto);
            engine.set_request_options(req.request.clone());
            engine.set_global_limiter(Some(global_limiter));
            engine.set_fresh_start(req.fresh);
            engine.protect_partial(req.protect_partial);
            engine.set_max_retries(req.max_retries);
            engine.set_ignore_time_changes(req.ignore_time_changes);
            engine.set_file_time_from_server(req.set_file_time);
            let control = engine.control();
            let export = chapters.map(|p| (p, control.cancellation()));
            (Control::Http(control), Box::pin(run_http(req.id, engine, sink, export, req.request, req.subtitles.unwrap_or_default(), req.drm, req.drm_info, req.ffmpeg)))
        }
        DownloadKind::Hls => {
            let reset = req.fresh.then(|| HLSGrabber::temp_dir_for(&req.save_path));
            let mut grabber = HLSGrabber::new(&req.url, &req.save_path, req.connections);
            if let Some(export) = &chapters {
                grabber.set_assembly_path(export.source());
                req.subtitles = Some(Vec::new());
            }
            grabber.set_request_options(req.request.clone());
            grabber.set_audio_url(req.audio_url.clone());
            grabber.set_ts_to_mp4(req.ts_to_mp4);
            grabber.set_record_live(req.record_live);
            grabber.set_ffmpeg(&req.ffmpeg);
            grabber.set_drm(req.drm.keys.clone(), req.drm.widevine_device.clone(), req.drm_info.clone());
            grabber.set_languages(req.audio_langs.clone(), req.subtitle_langs.clone());
            grabber.set_subtitles(req.subtitles.clone());
            grabber.set_master_url(req.master_url.clone());
            let control = grabber.control();
            let progress = grabber.progress();
            progress.size_hint.store(req.stream_estimate.unwrap_or(0), Ordering::Relaxed);
            let (id, notes_sink) = (req.id, sink.clone());
            let job = async move {
                if let Some(dir) = reset {
                    crate::core::video::resume::clear(&dir, crate::core::video::resume::Source::Hls)?;
                }
                let result = grabber.run().await;
                for text in grabber.take_notes() {
                    notes_sink.send(GuiEvent::Note { id, text });
                }
                result
            };
            let export = chapters.map(|p| (p, control.cancellation()));
            (Control::Hls(control), Box::pin(run_stream(req.id, progress, job, sink, export)))
        }
        DownloadKind::Youtube => {
            let reset = req.fresh.then(|| YoutubeGrabber::parts_dir_for(&req.save_path));
            let spec = req.youtube.clone().unwrap_or_default();
            // The subtitles chosen in the dialog, else by the settings' languages.
            let captions = match (&req.subtitles, &req.subtitle_langs) {
                (Some(list), _) => list.clone(),
                (None, Some(langs)) => crate::core::tracks::choose_subtitles(&spec.captions, langs),
                (None, None) => Vec::new(),
            };
            let mut grabber = YoutubeGrabber::new(spec, &req.save_path);
            if let Some(export) = &chapters {
                grabber.set_assembly_path(export.source());
            }
            grabber.set_request_options(req.request.clone());
            let control = grabber.control();
            let progress = grabber.progress();
            progress.size_hint.store(req.stream_estimate.unwrap_or(0), Ordering::Relaxed);
            let (id, notes_sink, request) = (req.id, sink.clone(), req.request.clone());
            let captions = if chapters.is_some() { Vec::new() } else { captions };
            let job = async move {
                if let Some(dir) = reset {
                    crate::core::video::resume::clear(&dir, crate::core::video::resume::Source::Youtube)?;
                }
                let path = grabber.run().await?;
                for text in crate::core::tracks::save_subtitles(&request, &captions, &path, 0.0).await {
                    notes_sink.send(GuiEvent::Note { id, text });
                }
                Ok(path)
            };
            let export = chapters.map(|p| (p, control.cancellation()));
            (Control::Hls(control), Box::pin(run_stream(req.id, progress, job, sink, export)))
        }
        DownloadKind::Ftp => {
            if req.fresh {
                let _ = std::fs::remove_file(&req.save_path);
            }
            let mut grabber = crate::core::ftp::FtpGrabber::new(&req.url, &req.save_path);
            grabber.set_options(req.ftp.clone());
            let control = grabber.control();
            let progress = grabber.progress();
            let job = async move { grabber.run().await };
            (Control::Hls(control), Box::pin(run_stream(req.id, progress, job, sink, None)))
        }
        DownloadKind::Torrent => {
            use crate::core::torrent::TorrentGrabber;
            if req.fresh {
                let _ = std::fs::remove_dir_all(TorrentGrabber::work_dir_for(&req.save_path));
            }
            let mut grabber = TorrentGrabber::new(&req.url, &req.save_path, req.torrent.clone());
            grabber.set_auto_name(req.filename_auto);
            grabber.set_request_options(req.request.clone());
            grabber.set_info_hash(req.torrent_hash.clone());
            grabber.set_only_files(req.torrent_files.clone());
            grabber.set_speed_limit(req.speed_limit_bps);
            grabber.set_global_limiter(Some(global_limiter));
            let (id, info_sink) = (req.id, sink.clone());
            grabber.on_info(move |info| info_sink.send(GuiEvent::TorrentInfo { id, info: info.clone() }));
            let control = grabber.control();
            let progress = grabber.progress();
            let job = async move { grabber.run().await };
            (Control::Hls(control), Box::pin(run_stream(req.id, progress, job, sink, None)))
        }
    }
}

fn snapshot(segs: &[Segment]) -> Vec<SegmentSnapshot> {
    segs.iter()
        .map(|s| SegmentSnapshot {
            segment_id: s.segment_id,
            start: s.start,
            end: s.end,
            current_offset: s.current_offset,
            is_active: s.status == SegmentStatus::Downloading,
            is_completed: s.status == SegmentStatus::Completed,
            speed_bps: s.speed_bps,
        })
        .collect()
}

fn eta(total: Option<u64>, downloaded: u64, speed_bps: f64) -> Option<u64> {
    match total {
        Some(t) if speed_bps > 1.0 => Some((t.saturating_sub(downloaded) as f64 / speed_bps) as u64),
        _ => None,
    }
}

async fn run_http(
    id: u64, mut engine: DownloadEngine, sink: EventSink, chapters: Option<ChapterJob>,
    options: crate::core::http::RequestOptions, captions: Vec<crate::core::tracks::Track>,
    drm: crate::core::drm::DrmOptions, drm_info: Option<crate::core::drm::DrmInfo>, ffmpeg: String,
) {
    sink.send(GuiEvent::StatusChanged { id, status: DownloadStatus::Connecting, error: None });

    let segments = engine.segments.clone();
    let speed = engine.current_speed_bps.clone();
    let status = engine.status.clone();
    let info = engine.info.clone();
    let mon_sink = sink.clone();

    // Live telemetry for the table and the progress window.
    let splitting = chapters.is_some();
    let monitor = tokio::spawn(async move {
        // The temporary source must never replace the user's chosen path.
        let mut info_sent = splitting;
        let mut downloading_sent = false;
        loop {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let current = info.lock().unwrap().clone();
            if !current.probed || segments.read().await.is_empty() {
                continue;
            }
            if !info_sent {
                info_sent = true;
                mon_sink.send(GuiEvent::Info {
                    id,
                    filename: current.filename.clone(),
                    save_path: current.output_path.clone(),
                    total: current.total_size,
                    resumable: current.resumable,
                });
            }
            if !downloading_sent && *status.read().await == EngineStatus::Downloading {
                downloading_sent = true;
                mon_sink.send(GuiEvent::StatusChanged { id, status: DownloadStatus::Downloading, error: None });
            }
            let (downloaded, snaps) = {
                let segs = segments.read().await;
                (segs.iter().map(|s| s.downloaded_bytes()).sum::<u64>(), snapshot(&segs))
            };
            let speed_bps = *speed.lock().await;
            mon_sink.send(GuiEvent::Progress {
                id,
                downloaded,
                total: current.total_size,
                speed_bps,
                eta_seconds: eta(current.total_size, downloaded, speed_bps),
                segments: snaps,
            });
        }
    });

    let result = engine.run().await;
    monitor.abort();
    let _ = monitor.await;

    let (downloaded, snaps) = {
        let segs = engine.segments.read().await;
        (segs.iter().map(|s| s.downloaded_bytes()).sum::<u64>(), snapshot(&segs))
    };
    let info = engine.info.lock().unwrap().clone();
    // A failed probe has no segment map. Preserve the previous progress and
    // validators in the GUI so a reconnect cannot look like a fresh request.
    let has_progress = !snaps.is_empty() || result.is_ok();
    if info.probed && !splitting && has_progress {
        sink.send(GuiEvent::Info {
            id,
            filename: info.filename.clone(),
            save_path: info.output_path.clone(),
            total: engine.total_size,
            resumable: info.resumable,
        });
    }
    if has_progress {
        sink.send(GuiEvent::Progress {
            id,
            downloaded,
            total: engine.total_size,
            speed_bps: 0.0,
            eta_seconds: None,
            segments: snaps,
        });
    }

    let final_status = *engine.status.read().await;
    match final_status {
        EngineStatus::Completed => {
            if let Some(info) = &drm_info {
                if !info.is_empty() {
                    if let Err(error) = decrypt_download(&engine.output_path(), &ffmpeg, &drm, info, &options).await {
                        sink.send(GuiEvent::StatusChanged { id, status: DownloadStatus::Failed, error: Some(error) });
                        return;
                    }
                }
            }
            if let Some(export) = chapters {
                finish_chapters(id, engine.output_path(), export, &sink).await;
                return;
            }
            let version = crate::gui::sync::ServerVersion { size: engine.total_size, last_modified: engine.last_modified.clone(), etag: engine.etag.clone() };
            for text in crate::core::tracks::save_subtitles(&options, &captions, engine.output_path(), 0.).await {
                sink.send(GuiEvent::Note { id, text });
            }
            sink.send(GuiEvent::Version { id, version });
            sink.send(GuiEvent::StatusChanged { id, status: DownloadStatus::Completed, error: None });
            sink.send(GuiEvent::Completed { id, save_path: engine.output_path().to_path_buf() });
        }
        EngineStatus::Paused => {
            let status = if splitting { DownloadStatus::Cancelled } else { DownloadStatus::Paused };
            sink.send(GuiEvent::StatusChanged { id, status, error: None });
        }
        _ => {
            let error = result.err().map(|e| e.to_string()).unwrap_or_else(|| "Download failed".to_string());
            sink.send(GuiEvent::StatusChanged { id, status: DownloadStatus::Failed, error: Some(error) });
        }
    }
}

/// Decrypt a completed protected file with content keys (settings keys or a
/// Widevine license). The file is replaced only after FFmpeg succeeds.
async fn decrypt_download(
    path: &std::path::Path, ffmpeg: &str, options: &crate::core::drm::DrmOptions,
    info: &crate::core::drm::DrmInfo, request: &crate::core::http::RequestOptions,
) -> Result<(), String> {
    use tokio::io::AsyncReadExt;
    let client = request.build_client().map_err(|e| e.to_string())?;
    let mut meta = info.clone();
    let mut file = tokio::fs::File::open(path).await.map_err(|e| format!("Could not open the downloaded file for DRM decryption. {e}"))?;
    let mut head = Vec::new();
    (&mut file).take(4 * 1024 * 1024).read_to_end(&mut head).await.map_err(|e| e.to_string())?;
    drop(file);
    let keys = crate::core::drm::obtain_keys(&client, request, &mut meta, options, Some(&head)).await?;
    let mut temporary = path.as_os_str().to_os_string();
    temporary.push(".dec.mp4");
    let temporary = std::path::PathBuf::from(temporary);
    let _ = tokio::fs::remove_file(&temporary).await;
    crate::core::drm::decrypt_media(ffmpeg, path, &temporary, &keys).await?;
    tokio::fs::rename(&temporary, path).await.map_err(|e| {
        let _ = std::fs::remove_file(&temporary);
        format!("Could not replace the encrypted file. {e}")
    })?;
    Ok(())
}

/// Runs a stream download (HLS or YouTube) and reports its progress.
async fn run_stream<F>(id: u64, progress: Arc<HlsProgress>, job: F, sink: EventSink, chapters: Option<ChapterJob>)
where
    F: Future<Output = Result<PathBuf, Box<dyn std::error::Error + Send + Sync>>>,
{
    sink.send(GuiEvent::StatusChanged { id, status: DownloadStatus::Connecting, error: None });

    let mon_progress = progress.clone();
    let mon_sink = sink.clone();
    let monitor = tokio::spawn(async move {
        let mut last_bytes = 0u64;
        let mut last_time = Instant::now();
        let mut speed_bps = 0.0;
        let mut last_status = DownloadStatus::Connecting;
        loop {
            tokio::time::sleep(Duration::from_millis(250)).await;
            let total_parts = mon_progress.total_parts.load(Ordering::Relaxed);
            let stage = mon_progress.stage.load(Ordering::Relaxed);
            if total_parts == 0 && stage == 0 {
                continue;
            }
            let status = match stage {
                HlsProgress::RECORDING => DownloadStatus::Recording,
                HlsProgress::MERGING => DownloadStatus::Merging,
                HlsProgress::CONVERTING => DownloadStatus::Converting,
                _ => DownloadStatus::Downloading,
            };
            if status != last_status {
                last_status = status;
                mon_sink.send(GuiEvent::StatusChanged { id, status, error: None });
            }
            if status == DownloadStatus::Recording {
                mon_sink.send(GuiEvent::Recorded { id, seconds: mon_progress.recorded_ms.load(Ordering::Relaxed) / 1000 });
            } else if status != DownloadStatus::Downloading {
                continue;
            }
            let bytes = mon_progress.bytes.load(Ordering::Relaxed);
            let dt = last_time.elapsed().as_secs_f64();
            if dt >= 1.0 {
                speed_bps = bytes.saturating_sub(last_bytes) as f64 / dt;
                last_bytes = bytes;
                last_time = Instant::now();
            }
            let total = mon_progress.estimated_total();
            mon_sink.send(GuiEvent::Progress {
                id,
                downloaded: bytes,
                total,
                speed_bps,
                eta_seconds: eta(total, bytes, speed_bps),
                segments: Vec::new(),
            });
        }
    });

    let result = job.await;
    monitor.abort();
    let _ = monitor.await;

    let bytes = progress.bytes.load(Ordering::Relaxed);
    let recorded = progress.recorded_ms.load(Ordering::Relaxed);
    if recorded > 0 {
        sink.send(GuiEvent::Recorded { id, seconds: recorded.div_ceil(1000) });
    }
    match result {
        Ok(output) => {
            if let Some(export) = chapters {
                finish_chapters(id, &output, export, &sink).await;
                return;
            }
            // A torrent of many files ends as a folder: its size is the bytes downloaded.
            let size = std::fs::metadata(&output).ok().filter(|m| m.is_file()).map(|m| m.len()).unwrap_or(bytes);
            sink.send(GuiEvent::Progress { id, downloaded: size, total: Some(size), speed_bps: 0.0, eta_seconds: None, segments: Vec::new() });
            sink.send(GuiEvent::StatusChanged { id, status: DownloadStatus::Completed, error: None });
            sink.send(GuiEvent::Completed { id, save_path: output });
        }
        Err(e) if e.is::<crate::core::DownloadStopped>() => {
            sink.send(GuiEvent::Progress { id, downloaded: bytes, total: progress.estimated_total(), speed_bps: 0.0, eta_seconds: None, segments: Vec::new() });
            sink.send(GuiEvent::StatusChanged { id, status: DownloadStatus::Paused, error: None });
        }
        Err(e) => {
            sink.send(GuiEvent::StatusChanged { id, status: DownloadStatus::Failed, error: Some(e.to_string()) });
        }
    }
}

#[cfg(test)]
mod hash_tests {
    use super::hash_file;
    use crate::gui::state::HashAlgo;

    #[test]
    fn hashes_match_known_values_for_abc() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("abc.bin");
        std::fs::write(&path, b"abc").unwrap();
        assert_eq!(hash_file(&path, HashAlgo::Crc32).unwrap(), "352441c2");
        assert_eq!(hash_file(&path, HashAlgo::Md5).unwrap(), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(hash_file(&path, HashAlgo::Sha1).unwrap(), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(hash_file(&path, HashAlgo::Sha256).unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
