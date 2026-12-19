//! BitTorrent downloads: magnet links and .torrent files. librqbit does the
//! protocol (trackers, DHT, peers, piece checks); this module fits it into
//! Klippo's downloads: one session for the process, progress and stop like
//! the other grabbers, and resume by a check of the pieces already written.
//!
//! The pieces go into a work folder next to the file (or in the temporary
//! directory), never on top of a file that is already there. When all pieces
//! are in, the file or folder moves to its place. Klippo accepts no incoming
//! peer connections (it connects to the peers), and it stops sharing a torrent
//! when it is complete. The DHT, when it is on, uses one UDP port.

use std::borrow::Cow;
use std::net::SocketAddr;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use librqbit::api::TorrentIdOrHash;
use librqbit::dht::PersistentDhtConfig;
use librqbit::limits::LimitsConfig;
use librqbit::{AddTorrent, AddTorrentOptions, AddTorrentResponse, ByteBufOwned, Session, SessionOptions, TorrentMetaV1Info, TorrentStatsState};
use serde::{Deserialize, Serialize};
use tokio::sync::{watch, OnceCell};

use super::engine::DownloadStopped;
use super::hls::{HlsControl, HlsProgress};
use super::http::{self, RequestOptions};
use super::rate_limiter::TokenBucketLimiter;

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// Real .torrent files are a few MB at most.
const MAX_TORRENT_FILE: usize = 16 << 20;

/// True for a magnet link.
pub fn is_magnet(url: &str) -> bool {
    url.trim_start().get(..8).is_some_and(|s| s.eq_ignore_ascii_case("magnet:?"))
}

/// True for a magnet link, a .torrent address (http, https, file) or a .torrent file path.
pub fn is_torrent_source(url: &str) -> bool {
    let url = url.trim();
    if is_magnet(url) {
        return true;
    }
    let path = match url::Url::parse(url) {
        Ok(u) if matches!(u.scheme(), "http" | "https" | "file") => u.path().to_string(),
        Ok(u) if u.scheme().len() > 1 => return false,
        _ => url.to_string(), // C:\x.torrent (a drive letter parses as a scheme)
    };
    path.to_ascii_lowercase().ends_with(".torrent")
}

/// The info hash of a magnet link (40 hex digits; a base32 hash is changed to hex).
pub fn magnet_info_hash(url: &str) -> Option<String> {
    is_magnet(url).then(|| librqbit::Magnet::parse(url.trim()).ok()?.as_id20().map(|h| h.as_string())).flatten()
}

/// The display name of a magnet link (`dn`), or the file stem of a .torrent address.
pub fn display_name(url: &str) -> Option<String> {
    let url = url.trim();
    if is_magnet(url) {
        let query = &url[8..];
        return query.split('&').find_map(|p| p.strip_prefix("dn=")).map(|v| {
            let v = v.replace('+', " ");
            percent_encoding::percent_decode_str(&v).decode_utf8_lossy().into_owned()
        });
    }
    let path = url::Url::parse(url).ok().filter(|u| u.scheme().len() > 1).map(|u| u.path().to_string()).unwrap_or_else(|| url.replace('\\', "/"));
    let last = path.rsplit('/').next()?;
    let last = percent_encoding::percent_decode_str(last).decode_utf8_lossy();
    let stem = last.strip_suffix(".torrent").or_else(|| last.strip_suffix(".TORRENT")).unwrap_or(&last);
    (!stem.is_empty()).then(|| stem.to_string())
}

/// One file of a torrent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TorrentFile {
    /// Its position in the torrent (the number that selects it).
    pub index: usize,
    /// The path inside the torrent ("Season 1\\Episode 1.mkv").
    pub path: String,
    pub size: u64,
}

/// A torrent's name and files, from its metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TorrentInfo {
    /// The info hash (40 hex digits): the name of the saved metadata.
    pub info_hash: String,
    pub name: String,
    /// The files, without BEP 47 padding files.
    pub files: Vec<TorrentFile>,
    /// True when the torrent is one file (it is saved as that file, else as a folder).
    pub single_file: bool,
}

impl TorrentInfo {
    pub fn total_size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    /// The size of the chosen files (None: all).
    pub fn selected_size(&self, only: Option<&[usize]>) -> u64 {
        self.files.iter().filter(|f| only.is_none_or(|o| o.contains(&f.index))).map(|f| f.size).sum()
    }

    /// The file or folder name for the download.
    pub fn save_name(&self) -> String {
        let name = http::sanitize_filename(self.name.trim());
        if name.is_empty() {
            self.info_hash.clone()
        } else {
            name
        }
    }

    fn from_meta(info: &TorrentMetaV1Info<ByteBufOwned>, info_hash: String) -> Result<Self, BoxError> {
        let name = info.name.as_ref().map(|n| String::from_utf8_lossy(n.as_ref()).into_owned()).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| info_hash.clone());
        let mut files = Vec::new();
        for (index, f) in info.iter_file_details().map_err(|e| e.to_string())?.enumerate() {
            if f.attrs().padding {
                continue;
            }
            files.push(TorrentFile { index, path: f.filename.to_string().map_err(|e| e.to_string())?, size: f.len });
        }
        Ok(Self { info_hash, name, files, single_file: info.length.is_some() && info.files.is_none() })
    }
}

/// Reads a .torrent file (its name and files) without the network.
pub fn info_from_torrent_file(bytes: &[u8]) -> Result<TorrentInfo, BoxError> {
    let parsed = librqbit::torrent_from_bytes::<ByteBufOwned>(bytes).map_err(|e| format!("Not a valid .torrent file ({})", e))?;
    TorrentInfo::from_meta(&parsed.info, parsed.info_hash.as_string())
}

/// The session's settings. DHT is set by the first torrent of the process.
#[derive(Debug, Clone, Default)]
pub struct TorrentSettings {
    /// Find peers through the DHT (needed for magnet links without trackers).
    pub dht: bool,
    /// Klippo's data folder: the DHT state and the metadata of torrents in the list.
    pub data_dir: PathBuf,
    /// Upload limit for each torrent in bytes per second (0: no limit).
    pub upload_bps: u64,
}

impl TorrentSettings {
    /// Where the metadata (.torrent) of a torrent in the list is kept, so that
    /// a magnet link does not ask peers for it again at each start.
    pub fn metadata_file(&self, info_hash: &str) -> Option<PathBuf> {
        let ok = info_hash.len() == 40 && info_hash.bytes().all(|b| b.is_ascii_hexdigit());
        ok.then(|| self.data_dir.join("torrents").join(format!("{}.torrent", info_hash.to_ascii_lowercase())))
    }

    pub(crate) fn keep_metadata(&self, info: &TorrentInfo, bytes: &[u8], memory: Option<&super::resume::PrivateSession>) {
        if let Some(memory) = memory {
            memory.set_torrent(Some(bytes));
            return;
        }
        if let Some(path) = self.metadata_file(&info.info_hash) {
            let _ = path.parent().map(std::fs::create_dir_all);
            let _ = std::fs::write(path, bytes);
        }
    }

    fn kept_metadata(&self, info_hash: &str, memory: Option<&super::resume::PrivateSession>) -> Option<(TorrentInfo, Vec<u8>)> {
        let bytes = match memory {
            Some(cache) => cache.torrent()?,
            None => std::fs::read(self.metadata_file(info_hash)?).ok()?,
        };
        let info = info_from_torrent_file(&bytes).ok().filter(|i| i.info_hash.eq_ignore_ascii_case(info_hash))?;
        Some((info, bytes))
    }
}

static SESSION: OnceCell<Arc<Session>> = OnceCell::const_new();
static PRIVATE_SESSION: OnceCell<Arc<Session>> = OnceCell::const_new();

async fn session(settings: &TorrentSettings, private: bool) -> Result<Arc<Session>, BoxError> {
    let pool = if private { &PRIVATE_SESSION } else { &SESSION };
    let s = pool
        .get_or_try_init(|| async {
            std::fs::create_dir_all(&settings.data_dir).map_err(|e| format!("{}: {}", settings.data_dir.display(), e))?;
            let opts = SessionOptions {
                disable_dht: !settings.dht,
                disable_dht_persistence: private,
                dht_config: Some(PersistentDhtConfig { config_filename: Some(settings.data_dir.join("torrent-dht.json")), dump_interval: None }),
                // Klippo keeps its own list; librqbit keeps nothing between runs.
                fastresume: false,
                persistence: None,
                // No port for incoming peer connections: Klippo connects to the peers.
                listen_port_range: None,
                enable_upnp_port_forwarding: false,
                ..Default::default()
            };
            Session::new_with_opts(settings.data_dir.clone(), opts).await.map_err(|e| BoxError::from(format!("BitTorrent could not start: {:#}", e)))
        })
        .await?;
    Ok(s.clone())
}

/// The .torrent bytes of an address or file (None for a magnet link).
async fn source_bytes(url: &str, request: &RequestOptions) -> Result<Option<Vec<u8>>, BoxError> {
    let url = url.trim();
    if is_magnet(url) {
        return Ok(None);
    }
    match url::Url::parse(url) {
        Ok(u) if matches!(u.scheme(), "http" | "https") => {
            let client = request.build_client()?;
            let resp = request.get(&client, url).send().await.map_err(|e| http::describe_error(&e))?;
            if !resp.status().is_success() {
                return Err(format!("The .torrent file could not be loaded: HTTP {}", resp.status().as_u16()).into());
            }
            let mut body = Vec::new();
            let mut stream = resp.bytes_stream();
            while let Some(chunk) = stream.next().await {
                body.extend_from_slice(&chunk.map_err(|e| http::describe_error(&e))?);
                if body.len() > MAX_TORRENT_FILE {
                    return Err("The .torrent file is too large".into());
                }
            }
            Ok(Some(body))
        }
        Ok(u) if u.scheme() == "file" => {
            let path = u.to_file_path().map_err(|_| "The .torrent path is not valid")?;
            Ok(Some(read_torrent_file(&path)?))
        }
        _ => Ok(Some(read_torrent_file(Path::new(url))?)),
    }
}

fn read_torrent_file(path: &Path) -> Result<Vec<u8>, BoxError> {
    let size = std::fs::metadata(path).map_err(|e| format!("{}: {}", path.display(), e))?.len();
    if size > MAX_TORRENT_FILE as u64 {
        return Err("The .torrent file is too large".into());
    }
    Ok(std::fs::read(path)?)
}

/// Reads the torrent's name and files, and keeps its metadata for the
/// download. A magnet link asks peers for them, which can take some time.
pub async fn read_info(url: &str, request: &RequestOptions, settings: &TorrentSettings) -> Result<(TorrentInfo, Vec<u8>, Vec<SocketAddr>), BoxError> {
    if let Some(bytes) = source_bytes(url, request).await? {
        let info = info_from_torrent_file(&bytes)?;
        settings.keep_metadata(&info, &bytes, request.private_session.as_ref());
        return Ok((info, bytes, Vec::new()));
    }
    let session = session(settings, request.private_session.is_some()).await?;
    let opts = AddTorrentOptions { list_only: true, ..Default::default() };
    match session.add_torrent(AddTorrent::Url(Cow::Owned(url.trim().to_string())), Some(opts)).await.map_err(|e| format!("{:#}", e))? {
        AddTorrentResponse::ListOnly(r) => {
            let info = TorrentInfo::from_meta(&r.info, r.info_hash.as_string())?;
            settings.keep_metadata(&info, &r.torrent_bytes, request.private_session.as_ref());
            Ok((info, r.torrent_bytes.to_vec(), r.seen_peers))
        }
        _ => Err("The torrent's files could not be read".into()),
    }
}

type InfoCallback = Box<dyn Fn(&TorrentInfo) + Send + Sync>;

pub struct TorrentGrabber {
    url: String,
    save_path: PathBuf,
    auto_name: bool,
    request: RequestOptions,
    settings: TorrentSettings,
    info_hash: Option<String>,
    only_files: Option<Vec<usize>>,
    speed_limit: u64,
    global_limiter: Option<TokenBucketLimiter>,
    on_info: Option<InfoCallback>,
    progress: Arc<HlsProgress>,
    cancel_tx: Arc<watch::Sender<bool>>,
    cancel_rx: watch::Receiver<bool>,
}

impl TorrentGrabber {
    /// `url`: a magnet link, a .torrent address or a .torrent file. The
    /// download becomes `save_path` (a file, or a folder for a torrent of many files).
    pub fn new(url: &str, save_path: &Path, settings: TorrentSettings) -> Self {
        let (cancel_tx, cancel_rx) = watch::channel(false);
        Self {
            url: url.trim().to_string(),
            save_path: save_path.to_path_buf(),
            auto_name: false,
            request: RequestOptions::default(),
            settings,
            info_hash: None,
            only_files: None,
            speed_limit: 0,
            global_limiter: None,
            on_info: None,
            progress: Arc::new(HlsProgress::default()),
            cancel_tx: Arc::new(cancel_tx),
            cancel_rx,
        }
    }

    /// The folder for the pieces of `save_path` until the download is complete.
    pub fn work_dir_for(save_path: &Path) -> PathBuf {
        super::parts::parts_dir(save_path, ".torrent_parts")
    }

    /// Name the result after the torrent (in the folder of `save_path`).
    pub fn set_auto_name(&mut self, auto: bool) {
        self.auto_name = auto;
    }

    /// Cookies, referrer and proxy for a .torrent address.
    pub fn set_request_options(&mut self, options: RequestOptions) {
        self.request = options;
    }

    /// The info hash from an earlier start: its kept metadata is used.
    pub fn set_info_hash(&mut self, info_hash: Option<String>) {
        self.info_hash = info_hash.filter(|h| !h.is_empty());
    }

    /// The files to download (positions in the torrent); None downloads all.
    pub fn set_only_files(&mut self, files: Option<Vec<usize>>) {
        self.only_files = files.filter(|f| !f.is_empty());
    }

    /// Bytes per second for this torrent (0: no limit), from the start.
    pub fn set_speed_limit(&mut self, bps: u64) {
        self.speed_limit = bps;
    }

    /// Klippo's limit for all downloads (read while the torrent runs).
    pub fn set_global_limiter(&mut self, limiter: Option<TokenBucketLimiter>) {
        self.global_limiter = limiter;
    }

    /// Called when the torrent's name and files are known.
    pub fn on_info(&mut self, f: impl Fn(&TorrentInfo) + Send + Sync + 'static) {
        self.on_info = Some(Box::new(f));
    }

    pub fn progress(&self) -> Arc<HlsProgress> {
        self.progress.clone()
    }

    pub fn control(&self) -> HlsControl {
        HlsControl::new(self.cancel_tx.clone())
    }

    /// Downloads the torrent; returns the file (a torrent of one file) or the folder.
    pub async fn run(&self) -> Result<PathBuf, BoxError> {
        let mut cancel_rx = self.cancel_rx.clone();
        // A magnet link names its torrent: its metadata from an earlier start is used.
        let hash = self.info_hash.clone().or_else(|| magnet_info_hash(&self.url));
        let kept = hash.as_deref().and_then(|h| self.settings.kept_metadata(h, self.request.private_session.as_ref()));
        let (info, bytes, peers) = match kept {
            Some((info, bytes)) => (info, bytes, Vec::new()),
            None => tokio::select! {
                r = read_info(&self.url, &self.request, &self.settings) => r?,
                _ = wait_for_true(&mut cancel_rx) => return Err(Box::new(DownloadStopped)),
            },
        };
        if let Some(f) = &self.on_info {
            f(&info);
        }
        let session = tokio::select! {
            s = session(&self.settings, self.request.private_session.is_some()) => s?,
            _ = wait_for_true(&mut cancel_rx) => return Err(Box::new(DownloadStopped)),
        };
        let only = self.only_files.clone().map(|o| o.into_iter().filter(|i| info.files.iter().any(|f| f.index == *i)).collect::<Vec<_>>()).filter(|o| !o.is_empty());
        self.progress.total_parts.store(1, Ordering::Relaxed);
        self.progress.known_total.store(info.selected_size(only.as_deref()), Ordering::Relaxed);
        let work = Self::work_dir_for(&self.save_path);
        std::fs::create_dir_all(&work).map_err(|e| format!("{}: {}", work.display(), e))?;

        let opts = AddTorrentOptions {
            output_folder: Some(work.to_string_lossy().into_owned()),
            // The work folder is Klippo's: at a new start, the pieces in it are checked and kept.
            overwrite: true,
            only_files: only.clone(),
            initial_peers: (!peers.is_empty()).then_some(peers),
            ratelimits: LimitsConfig { download_bps: limit(self.speed_limit), upload_bps: limit(self.settings.upload_bps) },
            ..Default::default()
        };
        let handle = match session.add_torrent(AddTorrent::TorrentFileBytes(bytes.into()), Some(opts)).await.map_err(|e| format!("{:#}", e))? {
            AddTorrentResponse::Added(_, h) => h,
            // The same torrent runs already (two list items for one torrent).
            AddTorrentResponse::AlreadyManaged(..) => return Err("This torrent is downloading already".into()),
            AddTorrentResponse::ListOnly(_) => return Err("The torrent did not start".into()),
        };
        let id = TorrentIdOrHash::Id(handle.id());

        let mut global = None;
        let result = loop {
            if let Some(limiter) = &self.global_limiter {
                let bps = limiter.limit();
                if global != Some(bps) {
                    global = Some(bps);
                    session.ratelimits.set_download_bps(limit(bps));
                }
            }
            let stats = handle.stats();
            if let Some(error) = stats.error {
                break Err(BoxError::from(error));
            }
            // While the pieces on disk are checked, the numbers count the check, not the download.
            if matches!(stats.state, TorrentStatsState::Live | TorrentStatsState::Paused) {
                self.progress.bytes.store(chosen_bytes(&info, only.as_deref(), &stats.file_progress).unwrap_or(stats.progress_bytes), Ordering::Relaxed);
            }
            if stats.finished {
                break Ok(());
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(500)) => {}
                _ = wait_for_true(&mut cancel_rx) => break Err(BoxError::from(DownloadStopped)),
            }
        };
        // Klippo does not seed: the torrent leaves the session, and its files are free.
        let _ = session.delete(id, false).await;
        result?;

        let target = self.finish(&info, &work, only.as_deref())?;
        if let Some(memory) = &self.request.private_session {
            memory.set_torrent(None);
        } else if let Some(path) = self.settings.metadata_file(&info.info_hash) {
            let _ = std::fs::remove_file(path);
        }
        self.progress.done_parts.store(1, Ordering::Relaxed);
        Ok(target)
    }

    /// Moves the complete file or folder out of the work folder.
    fn finish(&self, info: &TorrentInfo, work: &Path, only: Option<&[usize]>) -> Result<PathBuf, BoxError> {
        let wanted = match self.save_path.parent() {
            Some(dir) if self.auto_name => dir.join(info.save_name()),
            _ => self.save_path.clone(),
        };
        let target = http::unique_path(&wanted, |p| p.exists());
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir)?;
        }
        if info.single_file {
            let file = info.files.first().ok_or("The torrent has no files")?;
            move_path(&work.join(&file.path), &target)?;
            let _ = std::fs::remove_dir_all(work);
        } else {
            // Files that were not chosen can hold the ends of chosen pieces: they go.
            if let Some(only) = only {
                for f in info.files.iter().filter(|f| !only.contains(&f.index)) {
                    let _ = std::fs::remove_file(work.join(&f.path));
                }
                remove_empty_dirs(work);
            }
            std::fs::create_dir_all(work)?;
            move_path(work, &target)?;
        }
        Ok(target)
    }
}

/// The bytes of the chosen files on disk. librqbit counts whole pieces, and
/// a piece at a file border also holds bytes of a file that was not chosen.
fn chosen_bytes(info: &TorrentInfo, only: Option<&[usize]>, file_progress: &[u64]) -> Option<u64> {
    if file_progress.is_empty() {
        return None;
    }
    let chosen = info.files.iter().filter(|f| only.is_none_or(|o| o.contains(&f.index)));
    Some(chosen.map(|f| file_progress.get(f.index).copied().unwrap_or(0).min(f.size)).sum())
}

fn limit(bps: u64) -> Option<NonZeroU32> {
    NonZeroU32::new(bps.min(u64::from(u32::MAX)) as u32)
}

async fn wait_for_true(rx: &mut watch::Receiver<bool>) {
    while !*rx.borrow() {
        if rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Renames, or copies and deletes when the work folder is on another drive.
fn move_path(from: &Path, to: &Path) -> std::io::Result<()> {
    match std::fs::rename(from, to) {
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {
            if from.is_dir() {
                copy_dir(from, to)?;
                std::fs::remove_dir_all(from)
            } else {
                std::fs::copy(from, to)?;
                std::fs::remove_file(from)
            }
        }
        other => other,
    }
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Removes the empty folders under `dir` (not `dir`).
fn remove_empty_dirs(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            remove_empty_dirs(&path);
            let _ = std::fs::remove_dir(&path); // fails when it is not empty
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A bencoded .torrent with the given files (path, size) and piece length 16 KiB.
    pub(crate) fn torrent_bytes(name: &str, files: &[(&str, u64)]) -> Vec<u8> {
        fn s(out: &mut Vec<u8>, v: &[u8]) {
            out.extend_from_slice(format!("{}:", v.len()).as_bytes());
            out.extend_from_slice(v);
        }
        let total: u64 = files.iter().map(|f| f.1).sum();
        let pieces = total.div_ceil(16384).max(1);
        let mut info = b"d".to_vec();
        if files.len() == 1 {
            s(&mut info, b"length");
            info.extend_from_slice(format!("i{}e", files[0].1).as_bytes());
        } else {
            s(&mut info, b"files");
            info.push(b'l');
            for (path, size) in files {
                info.push(b'd');
                s(&mut info, b"length");
                info.extend_from_slice(format!("i{}e", size).as_bytes());
                s(&mut info, b"path");
                info.push(b'l');
                for part in path.split('/') {
                    s(&mut info, part.as_bytes());
                }
                info.extend_from_slice(b"ee");
            }
            info.push(b'e');
        }
        s(&mut info, b"name");
        s(&mut info, name.as_bytes());
        s(&mut info, b"piece length");
        info.extend_from_slice(b"i16384e");
        s(&mut info, b"pieces");
        s(&mut info, &vec![0u8; 20 * pieces as usize]);
        info.push(b'e');
        let mut out = b"d".to_vec();
        s(&mut out, b"announce");
        s(&mut out, b"http://127.0.0.1:1/announce");
        s(&mut out, b"info");
        out.extend_from_slice(&info);
        out.push(b'e');
        out
    }

    #[test]
    fn magnet_links_and_torrent_addresses() {
        assert!(is_magnet("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567"));
        assert!(is_magnet("  MAGNET:?xt=urn:btih:x"));
        assert!(!is_magnet("magnet:"));
        for yes in ["magnet:?xt=urn:btih:x", "https://x.org/a/b.torrent?key=1", "http://x.org/B.TORRENT", "C:\\Users\\a\\x.torrent", "file:///C:/a/x.torrent"] {
            assert!(is_torrent_source(yes), "{}", yes);
        }
        for no in ["https://x.org/a.torrent.html", "https://x.org/a.zip", "ftp://x.org/a.torrent", "magnet:"] {
            assert!(!is_torrent_source(no), "{}", no);
        }
        assert_eq!(display_name("magnet:?xt=urn:btih:x&dn=Big+Buck%20Bunny&tr=udp://t").as_deref(), Some("Big Buck Bunny"));
        assert_eq!(display_name("magnet:?xt=urn:btih:x"), None);
        let hex = "c12fe1c06bba254a9dc9f519b335aa7c1367a88a";
        assert_eq!(magnet_info_hash(&format!("magnet:?xt=urn:btih:{}&dn=a", hex.to_uppercase())).as_deref(), Some(hex));
        // The same hash in base32.
        assert_eq!(magnet_info_hash("magnet:?xt=urn:btih:YEX6DQDLXISUVHOJ6UM3GNNKPQJWPKEK").as_deref(), Some(hex));
        assert_eq!(magnet_info_hash("https://x.org/a.torrent"), None);
        assert_eq!(display_name("https://x.org/files/My%20Show.torrent?k=1").as_deref(), Some("My Show"));
        assert_eq!(display_name("C:\\dl\\linux.torrent").as_deref(), Some("linux"));
    }

    #[test]
    fn torrent_files_give_names_files_and_sizes() {
        let one = info_from_torrent_file(&torrent_bytes("ubuntu.iso", &[("ubuntu.iso", 40000)])).unwrap();
        assert!(one.single_file);
        assert_eq!((one.name.as_str(), one.files.len(), one.total_size()), ("ubuntu.iso", 1, 40000));
        assert_eq!(one.info_hash.len(), 40);
        assert_eq!(one.save_name(), "ubuntu.iso");

        let many = info_from_torrent_file(&torrent_bytes("Show: Season 1", &[("e1.mkv", 30000), ("sub/e2.mkv", 20000)])).unwrap();
        assert!(!many.single_file);
        assert_eq!(many.files.iter().map(|f| (f.index, f.size)).collect::<Vec<_>>(), vec![(0, 30000), (1, 20000)]);
        assert_eq!(many.files[1].path, format!("sub{}e2.mkv", std::path::MAIN_SEPARATOR));
        assert_eq!(many.selected_size(Some(&[1])), 20000);
        assert_eq!(many.selected_size(None), 50000);
        // The folder name loses the characters that Windows refuses.
        assert!(!many.save_name().contains(':'));
        assert!(info_from_torrent_file(b"not a torrent").is_err());
        // Saved in the download list as JSON and read back.
        let json = serde_json::to_string(&many).unwrap();
        assert_eq!(serde_json::from_str::<TorrentInfo>(&json).unwrap(), many);
    }

    #[test]
    fn progress_counts_the_chosen_files_only() {
        let file = |index, size| TorrentFile { index, path: format!("f{}", index), size };
        // File 1 is a padding file (not in the list); file 3 was not chosen.
        let info = TorrentInfo { files: vec![file(0, 100), file(2, 50), file(3, 70)], ..Default::default() };
        assert_eq!(chosen_bytes(&info, Some(&[0, 2]), &[100, 9, 40, 70]), Some(140));
        assert_eq!(chosen_bytes(&info, None, &[100, 9, 50, 70]), Some(220));
        assert_eq!(chosen_bytes(&info, None, &[]), None);
    }

    #[test]
    fn private_metadata_uses_only_the_current_session() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = torrent_bytes("movie.mp4", &[("movie.mp4", 100)]);
        let info = info_from_torrent_file(&bytes).unwrap();
        let settings = TorrentSettings { data_dir: dir.path().to_owned(), ..Default::default() };
        let session = super::super::resume::PrivateSession::default();
        settings.keep_metadata(&info, &bytes, Some(&session));
        assert!(settings.kept_metadata(&info.info_hash, None).is_none());
        assert!(settings.kept_metadata(&info.info_hash, Some(&session)).is_some());
        assert!(!dir.path().join("torrents").exists());
    }

    #[test]
    fn metadata_is_kept_by_info_hash() {
        let dir = std::env::temp_dir().join(format!("klippo-torrent-meta-{}", std::process::id()));
        let settings = TorrentSettings { data_dir: dir.clone(), ..Default::default() };
        let bytes = torrent_bytes("a.bin", &[("a.bin", 100)]);
        let info = info_from_torrent_file(&bytes).unwrap();
        settings.keep_metadata(&info, &bytes, None);
        assert_eq!(settings.kept_metadata(&info.info_hash.to_ascii_uppercase(), None).map(|k| k.1), Some(bytes));
        // Only an info hash names a file (no path from the list goes into a file name).
        assert_eq!(settings.metadata_file("..\\..\\x"), None);
        assert_eq!(settings.kept_metadata(&"0".repeat(40), None), None);
        let _ = std::fs::remove_dir_all(dir);
    }
}
