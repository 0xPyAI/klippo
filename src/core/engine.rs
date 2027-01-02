use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use reqwest::header::{
    HeaderMap, HeaderName, HeaderValue, CONTENT_DISPOSITION, CONTENT_RANGE, CONTENT_TYPE, ETAG,
    LAST_MODIFIED, RANGE,
};
use reqwest::{Client, Response, StatusCode};
use tokio::sync::{watch, Mutex, RwLock};
use tokio::task::{JoinError, JoinHandle, JoinSet};

use super::http::{self, ProxyConfig, RequestOptions};
use super::rate_limiter::TokenBucketLimiter;
use super::resume::ResumeManager;
use super::segment::{Segment, SegmentStatus};
use super::storage::DirectStorage;

type BoxError = Box<dyn std::error::Error + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineStatus {
    Idle,
    Connecting,
    Downloading,
    Paused,
    Completed,
    Failed,
    Cancelled,
}

/// Returned by `DownloadEngine::run` when the download was stopped on request.
#[derive(Debug)]
pub struct DownloadStopped;

impl std::fmt::Display for DownloadStopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Download stopped")
    }
}

impl std::error::Error for DownloadStopped {}

/// Server facts learned by the probe request.
#[derive(Debug, Clone, Default)]
pub struct EngineInfo {
    pub probed: bool,
    pub total_size: Option<u64>,
    pub resumable: bool,
    pub filename: String,
    pub output_path: PathBuf,
    pub effective_url: String,
    pub content_type: Option<String>,
}

/// Cloneable remote control for a running engine.
#[derive(Clone)]
pub struct EngineControl {
    cancel_tx: Arc<watch::Sender<bool>>,
    rate_limiter: TokenBucketLimiter,
}

impl EngineControl {
    pub(crate) fn cancellation(&self) -> watch::Receiver<bool> {
        self.cancel_tx.subscribe()
    }

    /// Stops the download; progress is kept so it can resume later.
    pub fn stop(&self) {
        self.cancel_tx.send_replace(true);
    }

    pub fn is_stopped(&self) -> bool {
        *self.cancel_tx.borrow()
    }

    /// Changes this download's speed limit while it runs (0 = unlimited).
    pub fn set_speed_limit(&self, bytes_per_sec: u64) {
        self.rate_limiter.set_limit(bytes_per_sec);
    }
}

/// Smallest initial part; files below twice this size use one connection.
const MIN_INITIAL_PART: u64 = 256 * 1024;

/// Time between two progress records of a running download.
const STATE_SAVE_INTERVAL: Duration = Duration::from_secs(1);

/// Longest pause that a server can ask for with a Retry-After header.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(120);

/// Weight of the newest half-second sample in the speed that is shown.
const SPEED_SMOOTHING: f64 = 0.4;

pub struct DownloadEngine {
    url: String,
    effective_url: String,
    output_path: PathBuf,
    suggested_filename: String,
    filename_explicit: bool,
    connections: usize,
    request: RequestOptions,
    enable_dynamic_resegment: bool,
    min_split_size: u64,
    max_retries: u32,
    fresh_start: bool,
    protect_partial: bool,
    ignore_time_changes: bool,
    set_file_time: bool,

    pub total_size: Option<u64>,
    pub resumable: bool,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub content_type: Option<String>,

    pub segments: Arc<RwLock<Vec<Segment>>>,
    next_segment_id: usize,

    storage: Option<DirectStorage>,
    resume_manager: ResumeManager,
    rate_limiter: TokenBucketLimiter,
    global_limiter: Option<TokenBucketLimiter>,

    cancel_tx: Arc<watch::Sender<bool>>,
    cancel_rx: watch::Receiver<bool>,

    pub status: Arc<RwLock<EngineStatus>>,
    pub current_speed_bps: Arc<Mutex<f64>>,
    pub error_message: Arc<Mutex<Option<String>>>,
    pub info: Arc<std::sync::Mutex<EngineInfo>>,
}

impl DownloadEngine {
    pub const DEFAULT_MIN_SPLIT: u64 = 1024 * 1024; // 1 MB
    pub const DEFAULT_MAX_RETRIES: u32 = 10;

    pub fn new(
        url: &str,
        output_dir: Option<&Path>,
        filename: Option<&str>,
        connections: usize,
        speed_limit_bps: u64,
    ) -> Self {
        let (cancel_tx, cancel_rx) = watch::channel(false);

        let explicit = filename.map(http::sanitize_filename).filter(|f| !f.is_empty());
        let filename_explicit = explicit.is_some();
        let fname = explicit
            .or_else(|| http::filename_from_url(url))
            .unwrap_or_else(|| "download".to_string());

        let out_path = match output_dir {
            Some(dir) => dir.join(&fname),
            None => PathBuf::from(&fname),
        };

        Self {
            url: url.to_string(),
            effective_url: url.to_string(),
            output_path: out_path.clone(),
            suggested_filename: fname,
            filename_explicit,
            connections: connections.clamp(1, 32),
            request: RequestOptions::default(),
            enable_dynamic_resegment: true,
            min_split_size: Self::DEFAULT_MIN_SPLIT,
            max_retries: Self::DEFAULT_MAX_RETRIES,
            fresh_start: false,
            protect_partial: false,
            ignore_time_changes: true,
            set_file_time: false,

            total_size: None,
            resumable: false,
            etag: None,
            last_modified: None,
            content_type: None,

            segments: Arc::new(RwLock::new(Vec::new())),
            next_segment_id: 0,

            storage: None,
            resume_manager: ResumeManager::new(&out_path),
            rate_limiter: TokenBucketLimiter::new(speed_limit_bps),
            global_limiter: None,

            cancel_tx: Arc::new(cancel_tx),
            cancel_rx,

            status: Arc::new(RwLock::new(EngineStatus::Idle)),
            current_speed_bps: Arc::new(Mutex::new(0.0)),
            error_message: Arc::new(Mutex::new(None)),
            info: Arc::new(std::sync::Mutex::new(EngineInfo::default())),
        }
    }

    pub fn set_min_split_size(&mut self, size: u64) {
        self.min_split_size = size.max(1);
    }

    pub fn set_dynamic_resegment(&mut self, enabled: bool) {
        self.enable_dynamic_resegment = enabled;
    }

    pub fn set_max_retries(&mut self, retries: u32) {
        self.max_retries = retries;
    }

    /// Discards saved progress and existing file data before downloading.
    pub fn set_fresh_start(&mut self, fresh: bool) {
        self.fresh_start = fresh;
    }

    /// Background recovery cannot silently start a partial file over.
    pub fn protect_partial(&mut self, protect: bool) {
        self.protect_partial = protect;
    }

    /// When false, a changed Last-Modified header restarts the download.
    pub fn set_ignore_time_changes(&mut self, ignore: bool) {
        self.ignore_time_changes = ignore;
    }

    /// Gives the finished file the server's Last-Modified time.
    pub fn set_file_time_from_server(&mut self, enabled: bool) {
        self.set_file_time = enabled;
    }

    /// When false, the server's Content-Disposition name may replace the given name.
    pub fn set_filename_explicit(&mut self, explicit: bool) {
        self.filename_explicit = explicit;
    }

    pub fn set_headers(&mut self, headers: HeaderMap) {
        self.request.headers = headers;
    }

    pub fn add_header(&mut self, name: &str, value: &str) -> Result<(), BoxError> {
        let name = HeaderName::from_bytes(name.as_bytes())?;
        let value = HeaderValue::from_str(value)?;
        self.request.headers.insert(name, value);
        Ok(())
    }

    pub fn set_user_agent(&mut self, agent: &str) {
        if !agent.trim().is_empty() {
            self.request.user_agent = agent.trim().to_string();
        }
    }

    pub fn set_basic_auth(&mut self, username: &str, password: &str) {
        self.request.basic_auth = Some((username.to_string(), password.to_string()));
    }

    pub fn set_proxy(&mut self, proxy: Option<ProxyConfig>) {
        self.request.proxy = proxy;
    }

    pub fn set_request_options(&mut self, options: RequestOptions) {
        self.request = options;
    }

    /// Shares one bandwidth budget across several engines (global speed limiter).
    pub fn set_global_limiter(&mut self, limiter: Option<TokenBucketLimiter>) {
        self.global_limiter = limiter;
    }

    pub fn control(&self) -> EngineControl {
        EngineControl {
            cancel_tx: self.cancel_tx.clone(),
            rate_limiter: self.rate_limiter.clone(),
        }
    }

    pub async fn downloaded_bytes(&self) -> u64 {
        let segs = self.segments.read().await;
        segs.iter().map(|s| s.downloaded_bytes()).sum()
    }

    pub async fn active_connections(&self) -> usize {
        let segs = self.segments.read().await;
        segs.iter().filter(|s| s.status == SegmentStatus::Downloading).count()
    }

    pub async fn progress_fraction(&self) -> f64 {
        if let Some(total) = self.total_size {
            if total > 0 {
                return (self.downloaded_bytes().await as f64 / total as f64).min(1.0);
            }
        }
        if *self.status.read().await == EngineStatus::Completed {
            1.0
        } else {
            0.0
        }
    }

    /// Probe remote HTTP server for size, range support, validators and file name.
    pub async fn probe_server(&mut self) -> Result<(), BoxError> {
        self.open_transfer(true).await.map(drop)
    }

    fn single_use(&self) -> bool {
        self.request.post.is_some() || url::Url::parse(&self.url).is_ok_and(|url| http::single_use_link(&url))
    }

    /// Keep a full response for the first worker. A second request might
    /// return 403, duplicate a form submission or produce a different file.
    async fn open_transfer(&mut self, metadata_only: bool) -> Result<(Client, Option<Response>), BoxError> {
        if let Some(message) = http::browser_download_help(&self.url) {
            return Err(message.into());
        }
        let single_use = self.single_use();
        if metadata_only && single_use {
            return Err("This download may work only once. Start it directly or finish it in the browser.".into());
        }
        *self.status.write().await = EngineStatus::Connecting;
        self.request.scope_credentials(&self.url);

        let client = self.request.build_client()?;
        let mut cancel_rx = self.cancel_rx.clone();
        let mut attempt = 0u32;
        let mut ranged = !single_use;
        let resp = loop {
            let mut req = self.request.download(&client, &self.url);
            if ranged {
                req = req.header(RANGE, "bytes=0-0");
            }
            let sent = req.send().await;
            // A server refusing or misreporting a byte probe has not
            // established that the file is empty. Try one ordinary GET.
            if ranged && sent.as_ref().is_ok_and(needs_plain_get) {
                ranged = false;
                continue;
            }
            // As for the parts of a download: refused or cut connections, timeouts
            // and busy servers (5xx, 408, 429) are tried again with a growing pause.
            let (retry, asked) = match &sent {
                Ok(r) => (matches!(classify_status(r.status()), WorkerOutcome::Retry(_)), http::retry_after(r.headers())),
                Err(e) => (e.is_connect() || e.is_timeout() || e.is_request(), None),
            };
            if single_use || !retry || attempt >= self.max_retries {
                break sent.map_err(|e| http::describe_error(&e))?;
            }
            attempt += 1;
            let pause = retry_pause(attempt, asked);
            tokio::select! {
                _ = tokio::time::sleep(pause) => {}
                _ = wait_for_true(&mut cancel_rx) => return Err(Box::new(DownloadStopped)),
            }
        };

        let binary = http::expects_binary(&self.suggested_filename)
            || resp.headers().get(CONTENT_DISPOSITION).and_then(|h| http::parse_content_disposition(&http::header_text(h))).is_some_and(|name| http::expects_binary(&name));
        if let Some(message) = http::unexpected_page(http::torupload_address(&self.url), binary, &resp) {
            return Err(message.into());
        }
        let headers = resp.headers().clone();
        // Not `to_str`: it refuses a header with one non-ASCII byte, and the
        // file name in Content-Disposition is often plain UTF-8.
        let header_str = |name| headers.get(name).map(http::header_text);

        self.effective_url = resp.url().to_string();
        self.etag = header_str(ETAG);
        self.last_modified = header_str(LAST_MODIFIED);
        self.content_type = header_str(CONTENT_TYPE);

        let status_code = resp.status();
        let mut use_body = false;
        self.resumable = false;
        if status_code == StatusCode::OK && !headers.contains_key(CONTENT_RANGE) {
            self.total_size = http::response_file_size(&resp);
            use_body = true;
        } else if status_code == StatusCode::PARTIAL_CONTENT || status_code == StatusCode::OK {
            let Some((0, end, total)) = http::response_range(&resp) else {
                return Err("Server returned an invalid file range.".into());
            };
            if end + 1 == total {
                use_body = true;
            } else if ranged && status_code == StatusCode::PARTIAL_CONTENT {
                self.resumable = true;
            } else {
                return Err("Server returned only part of the requested file.".into());
            }
            self.total_size = Some(total);
        } else if ranged && empty_range(&resp) {
            self.total_size = Some(0);
        } else if status_code.is_success() {
            return Err(format!("Server returned HTTP {} without a downloadable file.", status_code.as_u16()).into());
        } else {
            let mut msg = format!(
                "Server returned HTTP {} {}",
                status_code.as_u16(),
                status_code.canonical_reason().unwrap_or("")
            )
            .trim()
            .to_string();
            // The realm tells the user which login the server wants.
            let challenge = if status_code == StatusCode::PROXY_AUTHENTICATION_REQUIRED {
                header_str(reqwest::header::PROXY_AUTHENTICATE)
            } else {
                header_str(reqwest::header::WWW_AUTHENTICATE)
            };
            if let Some(realm) = challenge.as_deref().and_then(auth_realm) {
                msg.push_str(&format!(" (realm \"{}\")", realm));
            }
            return Err(msg.into());
        }

        if !self.filename_explicit {
            self.resolve_filename(header_str(CONTENT_DISPOSITION));
        }

        self.storage = Some(DirectStorage::new(&self.output_path, self.total_size));
        self.resume_manager = ResumeManager::new(&self.output_path).with_session(self.request.private_session.clone());

        let mut info = self.info.lock().unwrap();
        *info = EngineInfo {
            probed: true,
            total_size: self.total_size,
            resumable: self.resumable,
            filename: self.suggested_filename.clone(),
            output_path: self.output_path.clone(),
            effective_url: self.effective_url.clone(),
            content_type: self.content_type.clone(),
        };

        Ok((client, use_body.then_some(resp)))
    }

    /// Picks the server's name: Content-Disposition, then the redirected URL,
    /// then a MIME-based extension for extension-less names.
    fn resolve_filename(&mut self, content_disposition: Option<String>) {
        let mut name = content_disposition
            .as_deref()
            .and_then(http::parse_content_disposition)
            .or_else(|| {
                if self.effective_url != self.url {
                    http::filename_from_url(&self.effective_url)
                } else {
                    None
                }
            })
            .unwrap_or_else(|| self.suggested_filename.clone());

        if Path::new(&name).extension().is_none() {
            if let Some(ext) = self.content_type.as_deref().and_then(http::extension_for_mime) {
                name = format!("{}.{}", name, ext);
            }
        }

        if name != self.suggested_filename {
            let dir = self.output_path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
            // Never clobber an unrelated file that happens to share the server's name.
            let candidate = http::unique_path(&dir.join(&name), |p| {
                if self.request.private_session.is_some() {
                    p.exists() || ResumeManager::state_path_for(p).exists()
                } else {
                    p.exists() && !ResumeManager::state_path_for(p).exists()
                }
            });
            self.suggested_filename = candidate
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or(name);
            self.output_path = candidate;
        }
    }

    /// Builds the segment list. Returns true when the target file must be truncated.
    async fn init_segments(&mut self) -> Result<bool, BoxError> {
        if self.fresh_start {
            self.resume_manager.cleanup();
        }

        if self.resumable {
            if let Some(state) = self.resume_manager.load_state() {
                let valid = state.matches_remote(
                    self.total_size,
                    self.etag.as_deref(),
                    self.last_modified.as_deref(),
                    self.ignore_time_changes && !self.protect_partial,
                ) && (!self.protect_partial || state.etag.is_none() || state.etag == self.etag)
                    && (!self.protect_partial || state.last_modified.is_none() || state.last_modified == self.last_modified)
                    && std::fs::metadata(&self.output_path).is_ok_and(|file| file.is_file() && state.is_consistent(file.len()));
                if valid && !state.segments.is_empty() {
                    let restored = ResumeManager::reset_segments(state.segments);
                    self.next_segment_id = restored.iter().map(|s| s.segment_id).max().unwrap_or(0) + 1;
                    *self.segments.write().await = restored;
                    return Ok(false);
                }
            }
        }
        if self.protect_partial && !self.fresh_start {
            return Err("The saved parts could not be confirmed. Check the link or choose Redownload to start over.".into());
        }
        // No usable saved progress: start over.
        self.resume_manager.cleanup();

        let mut segs = self.segments.write().await;
        segs.clear();

        match self.total_size {
            Some(0) => {}
            Some(total) if self.resumable && self.connections > 1 => {
                let parts = (self.connections as u64).min((total / MIN_INITIAL_PART).max(1));
                let part_size = total / parts;
                for i in 0..parts {
                    let start = i * part_size;
                    let end = if i == parts - 1 { total - 1 } else { start + part_size - 1 };
                    segs.push(Segment::new(i as usize, start, end));
                }
            }
            Some(total) => segs.push(Segment::new(0, 0, total - 1)),
            None => segs.push(Segment::new_unbounded(0)),
        }
        self.next_segment_id = segs.len();
        Ok(true)
    }

    /// Start and run the download to completion (or until stopped).
    pub async fn run(&mut self) -> Result<(), BoxError> {
        let result = self.run_inner().await;
        let final_status = match &result {
            Ok(()) => EngineStatus::Completed,
            Err(e) if e.is::<DownloadStopped>() => EngineStatus::Paused,
            Err(e) => {
                *self.error_message.lock().await = Some(e.to_string());
                EngineStatus::Failed
            }
        };
        *self.status.write().await = final_status;
        *self.current_speed_bps.lock().await = 0.0;
        result
    }

    async fn run_inner(&mut self) -> Result<(), BoxError> {
        let mut cancel_rx = self.cancel_rx.clone();
        if *cancel_rx.borrow() {
            return Err(Box::new(DownloadStopped));
        }

        let (client, mut first_response) = tokio::select! {
            res = self.open_transfer(false) => res?,
            _ = wait_for_true(&mut cancel_rx) => return Err(Box::new(DownloadStopped)),
        };

        let truncate = self.init_segments().await?;
        let storage = self.storage.clone().expect("storage is set by probe_server");
        // More than one connection writes at different offsets at the same time.
        let opened = if self.resumable && self.total_size.is_some() && self.connections > 1 {
            storage.open_for_parallel(truncate)
        } else {
            storage.open_with(truncate)
        };
        opened.map_err(|e| format!("Cannot open {}: {}", self.output_path.display(), e))?;

        if self.total_size == Some(0) {
            storage.truncate_to(0)?;
            storage.close();
            self.resume_manager.cleanup();
            return Ok(());
        }

        *self.status.write().await = EngineStatus::Downloading;

        let single_use = self.single_use();
        let (stop_tx, stop_rx) = watch::channel(false);
        let ctx = Arc::new(WorkerContext {
            // The probe may have redirected to a different file server.
            from_torupload: http::torupload_address(&self.url) || http::torupload_address(&self.effective_url),
            binary: http::expects_binary(&self.suggested_filename),
            video: http::expects_video(&self.suggested_filename),
            non_html_probe: self.content_type.as_deref().is_some_and(|mime| !http::html_mime(mime)),
            url: self.effective_url.clone(),
            etag: self.etag.clone(),
            last_modified: self.last_modified.clone(),
            client,
            request: self.request.clone(),
            storage: storage.clone(),
            segments: self.segments.clone(),
            rate_limiter: self.rate_limiter.clone(),
            global_limiter: self.global_limiter.clone(),
            stop_rx,
            ranged: self.resumable && self.total_size.is_some(),
            total_size: self.total_size,
        });
        let checkpoint = Arc::new(Checkpoint {
            storage: storage.clone(),
            resume: self.resume_manager.clone(),
            url: self.url.clone(),
            total_size: self.total_size,
            etag: self.etag.clone(),
            last_modified: self.last_modified.clone(),
        });
        // The record that is written at this moment, on a thread for blocking work.
        let mut saving: Option<JoinHandle<()>> = None;

        let mut workers: JoinSet<WorkerExit> = JoinSet::new();
        // A worker that the wait at the end of the loop collected.
        let mut ended: Option<Result<WorkerExit, JoinError>> = None;
        let mut active: HashSet<usize> = HashSet::new();
        let mut retry_at: HashMap<usize, Instant> = HashMap::new();
        let mut fatal: Option<String> = None;
        let mut stopped = false;
        let mut completed = false;

        let mut last_save = Instant::now();
        let mut speed_bytes = self.downloaded_bytes().await;
        let mut speed_time = Instant::now();
        let mut speed_shown: Option<f64> = None;

        loop {
            // 1. Collect finished workers.
            while let Some(joined) = ended.take().or_else(|| workers.try_join_next()) {
                let exit = match joined {
                    Ok(exit) => exit,
                    Err(e) => {
                        fatal = Some(format!("Internal worker error: {}", e));
                        continue;
                    }
                };
                active.remove(&exit.segment_id);
                let mut segs = self.segments.write().await;
                let Some(seg) = segs.iter_mut().find(|s| s.segment_id == exit.segment_id) else { continue };
                seg.speed_bps = 0.0;
                match exit.outcome {
                    WorkerOutcome::Finished => seg.status = SegmentStatus::Completed,
                    WorkerOutcome::NextRange => {
                        seg.retries = 0;
                        seg.status = SegmentStatus::Pending;
                    }
                    WorkerOutcome::Stopped => {
                        if seg.status != SegmentStatus::Completed {
                            seg.status = SegmentStatus::Pending;
                        }
                    }
                    WorkerOutcome::Retry(msg) => {
                        // Lost bytes never count as forward progress on a restart.
                        seg.retries = if ctx.ranged && exit.progressed { 1 } else { seg.retries.saturating_add(1) };
                        if single_use || seg.retries > self.max_retries {
                            seg.status = SegmentStatus::Failed;
                            fatal = Some(msg);
                        } else {
                            if !ctx.ranged {
                                // Only a real retry restarts a stream from zero.
                                seg.current_offset = seg.start;
                            }
                            seg.status = SegmentStatus::Pending;
                            retry_at.insert(seg.segment_id, Instant::now() + retry_pause(seg.retries, exit.retry_after));
                        }
                    }
                    WorkerOutcome::Fatal(msg) => {
                        seg.status = SegmentStatus::Failed;
                        fatal = Some(msg);
                    }
                }
            }

            if fatal.is_some() {
                break;
            }
            if *cancel_rx.borrow() {
                stopped = true;
                break;
            }

            {
                let mut segs = self.segments.write().await;

                // 2. Completion check.
                if active.is_empty() && !segs.is_empty() && segs.iter().all(|s| s.status == SegmentStatus::Completed) {
                    completed = true;
                    break;
                }

                // 3. Start workers for waiting segments.
                let now = Instant::now();
                for seg in segs.iter_mut() {
                    if active.len() >= self.connections {
                        break;
                    }
                    if seg.status != SegmentStatus::Pending || active.contains(&seg.segment_id) {
                        continue;
                    }
                    if retry_at.get(&seg.segment_id).is_some_and(|t| now < *t) {
                        continue;
                    }
                    if seg.is_finished() {
                        seg.status = SegmentStatus::Completed;
                        continue;
                    }
                    seg.status = SegmentStatus::Downloading;
                    seg.connection_id = Some(seg.segment_id);
                    active.insert(seg.segment_id);
                    let id = seg.segment_id;
                    let ctx = ctx.clone();
                    let response = first_response.take();
                    workers.spawn(async move { segment_worker(ctx, id, response).await });
                }

                // 4. Dynamic resegmentation: an idle slot steals half of the largest remaining range.
                let waiting = segs.iter().any(|s| s.status == SegmentStatus::Pending);
                if ctx.ranged && self.enable_dynamic_resegment && !waiting && active.len() < self.connections {
                    let candidate = segs
                        .iter()
                        .enumerate()
                        .filter(|(_, s)| s.status == SegmentStatus::Downloading)
                        .max_by_key(|(_, s)| s.remaining_bytes())
                        .map(|(i, _)| i);
                    if let Some(idx) = candidate {
                        if let Some(new_seg) = segs[idx].split_remaining(self.next_segment_id, self.min_split_size) {
                            self.next_segment_id += 1;
                            let id = new_seg.segment_id;
                            let mut new_seg = new_seg;
                            new_seg.status = SegmentStatus::Downloading;
                            new_seg.connection_id = Some(id);
                            segs.push(new_seg);
                            active.insert(id);
                            let ctx = ctx.clone();
                            workers.spawn(async move { segment_worker(ctx, id, None).await });
                        }
                    }
                }

                // 5. Periodic atomic state snapshot. The disk work is done on a
                // thread for blocking work, so a slow disk does not hold up
                // this loop. One record at a time: they must not pass each other.
                if ctx.ranged && last_save.elapsed() >= STATE_SAVE_INTERVAL && !saving.as_ref().is_some_and(|task| !task.is_finished()) {
                    let (checkpoint, snapshot) = (checkpoint.clone(), segs.clone());
                    saving = Some(tokio::task::spawn_blocking(move || checkpoint.save(&snapshot)));
                    last_save = Instant::now();
                }

                // 6. Aggregate speed, smoothed so the speed and the time left
                // do not jump with each half-second sample.
                let dt = speed_time.elapsed().as_secs_f64();
                if dt >= 0.5 {
                    let bytes: u64 = segs.iter().map(|s| s.downloaded_bytes()).sum();
                    let sample = bytes.saturating_sub(speed_bytes) as f64 / dt;
                    let shown = match speed_shown {
                        Some(previous) => previous + SPEED_SMOOTHING * (sample - previous),
                        None => sample,
                    };
                    speed_shown = Some(shown);
                    *self.current_speed_bps.lock().await = shown;
                    speed_bytes = bytes;
                    speed_time = Instant::now();
                }
            }

            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(100)) => {}
                _ = wait_for_true(&mut cancel_rx) => {}
                // A worker that ends frees its connection: the next part (or
                // the end of the download) follows at once, not at the next tick.
                joined = workers.join_next(), if !workers.is_empty() => ended = joined,
            }
        }

        // Stop and wait for every worker so nothing writes after the file closes.
        stop_tx.send_replace(true);
        while workers.join_next().await.is_some() {}
        // A record that is being written must end before the last record or the cleanup.
        if let Some(task) = saving.take() {
            let _ = task.await;
        }

        let downloaded: u64 = {
            let mut segs = self.segments.write().await;
            for s in segs.iter_mut() {
                s.speed_bps = 0.0;
                if s.status == SegmentStatus::Downloading {
                    s.status = SegmentStatus::Pending;
                }
            }
            segs.iter().map(|s| s.downloaded_bytes()).sum()
        };

        if completed {
            let final_len = self.total_size.unwrap_or(downloaded);
            storage.truncate_to(final_len)?;
            storage.flush()?;
            storage.clear_sparse();
            storage.close();
            self.resume_manager.cleanup();
            // A small range cap or a resume can split an HTML prefix across
            // responses. Check the assembled bytes before reporting success.
            if ctx.ranged && ctx.binary && http::saved_webpage(&self.output_path)? {
                return Err(http::WEBPAGE_HELP.into());
            }
            if self.set_file_time {
                self.apply_server_time();
            }
            if self.total_size.is_none() {
                self.total_size = Some(final_len);
                self.info.lock().unwrap().total_size = Some(final_len);
            }
            return Ok(());
        }

        if ctx.ranged {
            let segs = self.segments.read().await.clone();
            let _ = tokio::task::spawn_blocking(move || checkpoint.save(&segs)).await;
        } else {
            // A non-resumable stream only contains a contiguous prefix. Its
            // preallocated zero tail must not look like downloaded data.
            let result = storage.truncate_to(downloaded);
            if let Err(error) = result {
                storage.close();
                return Err(error.into());
            }
        }
        storage.close();

        if stopped {
            Err(Box::new(DownloadStopped))
        } else {
            Err(fatal.unwrap_or_else(|| "Download failed".to_string()).into())
        }
    }

    fn apply_server_time(&self) {
        let Some(modified) = self
            .last_modified
            .as_deref()
            .and_then(|lm| chrono::DateTime::parse_from_rfc2822(lm.trim()).ok())
        else {
            return;
        };
        let time: std::time::SystemTime = modified.with_timezone(&chrono::Utc).into();
        if let Ok(file) = std::fs::OpenOptions::new().write(true).open(&self.output_path) {
            let _ = file.set_modified(time);
        }
    }

    /// Requests a stop; `run` returns `DownloadStopped` and keeps resume data.
    pub fn pause(&self) {
        self.cancel_tx.send_replace(true);
    }

    pub fn output_path(&self) -> &Path {
        &self.output_path
    }

    pub fn suggested_filename(&self) -> &str {
        &self.suggested_filename
    }

    pub fn effective_url(&self) -> &str {
        &self.effective_url
    }
}

/// `realm` parameter of a WWW-Authenticate / Proxy-Authenticate challenge.
fn auth_realm(challenge: &str) -> Option<String> {
    let lower = challenge.to_ascii_lowercase();
    let start = lower.find("realm=")? + 6;
    let rest = &challenge[start..];
    let value = match rest.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next()?,
        None => rest.split([',', ' ']).next()?,
    };
    Some(value.to_string()).filter(|v| !v.is_empty())
}

/// Resolves when the watched flag becomes true (never, if the sender is gone).
pub(crate) async fn wait_for_true(rx: &mut watch::Receiver<bool>) {
    loop {
        if *rx.borrow_and_update() {
            return;
        }
        if rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Pause before attempt number `attempt` of a request that failed: it grows
/// from 1 s to 30 s. A server that asks for a longer pause (Retry-After) gets
/// it, up to `MAX_RETRY_AFTER`.
fn retry_pause(attempt: u32, asked: Option<Duration>) -> Duration {
    let backoff = Duration::from_millis(500 * 2u64.pow(attempt.min(6))).min(Duration::from_secs(30));
    asked.map_or(backoff, |wait| wait.clamp(backoff, MAX_RETRY_AFTER))
}

/// What a progress record needs apart from the parts themselves.
struct Checkpoint {
    storage: DirectStorage,
    resume: ResumeManager,
    url: String,
    total_size: Option<u64>,
    etag: Option<String>,
    last_modified: Option<String>,
}

impl Checkpoint {
    /// Puts the downloaded bytes on the disk, then records them. In this order
    /// a power failure cannot leave a record of bytes that the disk never got
    /// (the download would complete with zeros in their place). A file system
    /// that cannot flush still gets its record, as before.
    fn save(&self, segments: &[Segment]) {
        let _ = self.storage.flush();
        let _ = self.resume.save_state(
            &self.url,
            self.total_size,
            self.etag.as_deref(),
            self.last_modified.as_deref(),
            segments,
        );
    }
}

fn empty_range(response: &Response) -> bool {
    response.status() == StatusCode::RANGE_NOT_SATISFIABLE
        && response.headers().get(CONTENT_RANGE).and_then(|v| v.to_str().ok()).and_then(http::parse_content_range) == Some((None, Some(0)))
}

fn needs_plain_get(response: &Response) -> bool {
    match response.status() {
        StatusCode::RANGE_NOT_SATISFIABLE => !empty_range(response),
        StatusCode::PARTIAL_CONTENT => !matches!(http::response_range(response), Some((0, _, _))),
        StatusCode::OK if response.headers().contains_key(CONTENT_RANGE) => {
            !matches!(http::response_range(response), Some((0, end, total)) if end + 1 == total)
        }
        _ => false,
    }
}

struct WorkerContext {
    url: String,
    etag: Option<String>,
    last_modified: Option<String>,
    from_torupload: bool,
    binary: bool,
    video: bool,
    non_html_probe: bool,
    client: Client,
    request: RequestOptions,
    storage: DirectStorage,
    segments: Arc<RwLock<Vec<Segment>>>,
    rate_limiter: TokenBucketLimiter,
    global_limiter: Option<TokenBucketLimiter>,
    stop_rx: watch::Receiver<bool>,
    /// Range requests are possible (resumable server and known size).
    ranged: bool,
    /// The size that the probe found.
    total_size: Option<u64>,
}

enum WorkerOutcome {
    Finished,
    /// A smaller, valid range was fully delivered. Continue at the next byte.
    NextRange,
    Stopped,
    Retry(String),
    Fatal(String),
}

struct WorkerExit {
    segment_id: usize,
    outcome: WorkerOutcome,
    progressed: bool,
    /// The pause that the server asked for with its refusal (Retry-After).
    retry_after: Option<Duration>,
}

fn classify_status(status: StatusCode) -> WorkerOutcome {
    let msg = format!(
        "Server returned HTTP {} {}",
        status.as_u16(),
        status.canonical_reason().unwrap_or("")
    )
    .trim()
    .to_string();
    if status.is_server_error() || status == StatusCode::REQUEST_TIMEOUT || status == StatusCode::TOO_MANY_REQUESTS {
        WorkerOutcome::Retry(msg)
    } else {
        WorkerOutcome::Fatal(msg)
    }
}

async fn segment_worker(ctx: Arc<WorkerContext>, segment_id: usize, response: Option<Response>) -> WorkerExit {
    let mut progressed = false;
    let mut retry_after = None;
    let outcome = segment_worker_inner(&ctx, segment_id, response, &mut progressed, &mut retry_after).await;
    WorkerExit { segment_id, outcome, progressed, retry_after }
}

async fn segment_worker_inner(
    ctx: &WorkerContext,
    segment_id: usize,
    response: Option<Response>,
    progressed: &mut bool,
    retry_after: &mut Option<Duration>,
) -> WorkerOutcome {
    let mut stop_rx = ctx.stop_rx.clone();

    let (start, end) = {
        let segs = ctx.segments.read().await;
        match segs.iter().find(|s| s.segment_id == segment_id) {
            Some(s) => (s.current_offset, s.end),
            None => return WorkerOutcome::Stopped,
        }
    };
    if start > end {
        return WorkerOutcome::Finished;
    }

    let resp = if let Some(response) = response {
        response
    } else {
        let mut req = ctx.request.get(&ctx.client, &ctx.url);
        if ctx.ranged {
            req = req.header(RANGE, format!("bytes={}-{}", start, end));
            let tag = ctx.etag.as_deref().filter(|v| v.starts_with('"') && v.ends_with('"'));
            if let Some(validator) = tag.or(ctx.last_modified.as_deref()) {
                req = req.header(reqwest::header::IF_RANGE, validator);
            }
        }
        tokio::select! {
            r = req.send() => match r {
                Ok(r) => r,
                Err(e) => return WorkerOutcome::Retry(http::describe_error(&e)),
            },
            _ = wait_for_true(&mut stop_rx) => return WorkerOutcome::Stopped,
        }
    };

    if let Some(message) = http::unexpected_page(ctx.from_torupload, ctx.binary || ctx.non_html_probe, &resp) {
        return WorkerOutcome::Fatal(message.to_string());
    }
    let status = resp.status();
    if !status.is_success() {
        *retry_after = http::retry_after(resp.headers());
        return classify_status(status);
    }
    let changed = || WorkerOutcome::Fatal("The file on the server changed during the download. Start the download again.".to_string());
    let differs = |name: HeaderName, expected: &Option<String>| {
        expected.as_ref().is_some_and(|old| resp.headers().get(name).is_some_and(|new| &http::header_text(new) != old))
    };
    if differs(ETAG, &ctx.etag) || differs(LAST_MODIFIED, &ctx.last_modified) {
        return changed();
    }
    // Validate offsets before writing even one byte. A 206 without a
    // matching Content-Range can otherwise repeat the first part of a file.
    let mut slice_left = None;
    if status == StatusCode::PARTIAL_CONTENT || (status == StatusCode::OK && resp.headers().contains_key(CONTENT_RANGE)) {
        let Some((served_start, served_end, total)) = http::response_range(&resp) else {
            return WorkerOutcome::Fatal("Server returned an invalid byte range.".into());
        };
        if Some(total) != ctx.total_size {
            return changed();
        }
        let whole = served_start == 0 && served_end + 1 == total;
        if served_start != start || served_end > end || ((!ctx.ranged || status == StatusCode::OK) && !whole) {
            return WorkerOutcome::Fatal("Server returned a different byte range.".into());
        }
        slice_left = Some(served_end - served_start + 1);
    } else if status == StatusCode::OK {
        if ctx.ranged && (start != 0 || Some(end + 1) != ctx.total_size) {
            return changed();
        }
        if let Some(total) = ctx.total_size {
            if http::response_file_size(&resp) != Some(total) {
                return changed();
            }
        }
    } else {
        return WorkerOutcome::Fatal(format!("Server returned HTTP {} without a downloadable file.", status.as_u16()));
    }

    let mut stream = resp.bytes_stream();
    let mut prefix = Vec::new();
    let mut window_bytes = 0u64;
    let mut window_start = Instant::now();

    loop {
        let next = tokio::select! {
            c = stream.next() => c,
            _ = wait_for_true(&mut stop_rx) => return WorkerOutcome::Stopped,
        };

        let chunk = match next {
            None => {
                let mut segs = ctx.segments.write().await;
                let Some(seg) = segs.iter_mut().find(|s| s.segment_id == segment_id) else {
                    return WorkerOutcome::Stopped;
                };
                // An unknown-length stream ends at EOF; a ranged one must reach its end.
                return if seg.is_unbounded() || seg.is_finished() {
                    seg.status = SegmentStatus::Completed;
                    WorkerOutcome::Finished
                } else if ctx.ranged && slice_left == Some(0) && *progressed {
                    WorkerOutcome::NextRange
                } else {
                    WorkerOutcome::Retry("Connection closed before the part was complete".to_string())
                };
            }
            Some(Err(e)) => return WorkerOutcome::Retry(http::describe_error(&e)),
            Some(Ok(c)) => c,
        };
        if chunk.is_empty() {
            continue;
        }
        if let Some(left) = &mut slice_left {
            if chunk.len() as u64 > *left {
                return WorkerOutcome::Fatal("Server sent more data than its declared range.".into());
            }
            *left -= chunk.len() as u64;
        }
        if start == 0 && (ctx.binary || ctx.from_torupload) && prefix.len() < 512 {
            prefix.extend_from_slice(&chunk[..chunk.len().min(512 - prefix.len())]);
            if http::html_prefix(&prefix) || ctx.video && http::video_error_prefix(&prefix) {
                return WorkerOutcome::Fatal(http::WEBPAGE_HELP.to_string());
            }
        }
        let len = chunk.len() as u64;

        if let Some(ref global) = ctx.global_limiter {
            global.consume(len, Some(&mut stop_rx)).await;
        }
        ctx.rate_limiter.consume(len, Some(&mut stop_rx)).await;
        if *stop_rx.borrow() {
            return WorkerOutcome::Stopped;
        }

        // The bytes of the chunk that are still in this part.
        let (offset, allowed) = {
            let segs = ctx.segments.read().await;
            let Some(seg) = segs.iter().find(|s| s.segment_id == segment_id) else {
                return WorkerOutcome::Stopped;
            };
            if seg.is_finished() {
                return WorkerOutcome::Finished;
            }
            (seg.current_offset, len.min(seg.remaining_bytes()) as usize)
        };
        // The disk write is done without the lock: a slow disk then holds up
        // this connection only, not the other connections, the progress and
        // the pause. A split can move `end` during the write. The bytes past
        // the new end are correct bytes of the file all the same (the new part
        // writes them again), so only the count must follow the new end. The
        // count goes up after the write, so a progress record never includes
        // bytes that were not written.
        if let Err(e) = ctx.storage.write_at(offset, &chunk[..allowed]) {
            return WorkerOutcome::Fatal(format!("Disk write error: {}", e));
        }
        let mut segs = ctx.segments.write().await;
        let Some(seg) = segs.iter_mut().find(|s| s.segment_id == segment_id) else {
            return WorkerOutcome::Stopped;
        };
        let counted = (allowed as u64).min(seg.remaining_bytes());
        seg.advance(counted);
        *progressed = true;

        window_bytes += counted;
        let dt = window_start.elapsed().as_secs_f64();
        if dt >= 0.5 {
            seg.speed_bps = window_bytes as f64 / dt;
            window_bytes = 0;
            window_start = Instant::now();
        }

        if seg.is_finished() {
            seg.status = SegmentStatus::Completed;
            return WorkerOutcome::Finished;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn flaticon_links_require_the_browser_before_any_transfer() {
        let folder = tempfile::tempdir().unwrap();
        for link in ["https://www.flaticon.com/download/icon/12345678", "https://www.flaticon.com/free-icon/camera_654321"] {
            let mut engine = DownloadEngine::new(link, Some(folder.path()), Some("icon.png"), 1, 0);
            assert_eq!(engine.probe_server().await.unwrap_err().to_string(), http::FLATICON_HELP);
            assert!(!engine.output_path.exists());
        }
    }

    #[tokio::test]
    async fn automatic_recovery_never_truncates_an_unconfirmed_partial_file() {
        let folder = tempfile::tempdir().unwrap();
        let mut engine = DownloadEngine::new("https://example.org/a", Some(folder.path()), Some("video.mp4"), 1, 0);
        let mut part = Segment::new(0, 0, 9);
        part.current_offset = 4;
        std::fs::write(&engine.output_path, b"keep").unwrap();
        engine.resume_manager.save_state("", Some(10), Some("before"), None, &[part]).unwrap();
        engine.protect_partial(true);
        engine.resumable = true;
        engine.total_size = Some(10);
        for tag in [None, Some("changed")] {
            engine.etag = tag.map(str::to_owned);
            assert!(engine.init_segments().await.is_err());
            assert!(engine.resume_manager.exists());
            assert_eq!(std::fs::read(&engine.output_path).unwrap(), b"keep");
        }
        engine.etag = Some("before".into());
        assert!(!engine.init_segments().await.unwrap());
        assert_eq!(engine.segments.read().await[0].current_offset, 4);
    }

    #[test]
    fn retry_pause_grows_and_follows_the_server() {
        let secs = Duration::from_secs;
        assert_eq!(retry_pause(1, None), secs(1));
        assert_eq!(retry_pause(2, None), secs(2));
        assert_eq!(retry_pause(5, None), secs(16));
        assert_eq!(retry_pause(6, None), secs(30));
        assert_eq!(retry_pause(40, None), secs(30));
        // The server can make the pause longer, not shorter, and not without limit.
        assert_eq!(retry_pause(1, Some(secs(7))), secs(7));
        assert_eq!(retry_pause(3, Some(secs(0))), secs(4));
        assert_eq!(retry_pause(1, Some(secs(86_400))), MAX_RETRY_AFTER);
    }

    #[test]
    fn realm_of_a_login_request() {
        assert_eq!(auth_realm("Basic realm=\"Members area\", charset=\"UTF-8\"").as_deref(), Some("Members area"));
        assert_eq!(auth_realm("Digest qop=\"auth\", Realm=files, nonce=\"x\"").as_deref(), Some("files"));
        assert_eq!(auth_realm("Negotiate"), None);
    }
}
