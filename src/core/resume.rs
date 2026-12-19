use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use serde::{Deserialize, Serialize};
use super::segment::{Segment, SegmentStatus};

pub const STATE_EXTENSION: &str = ".klippo.state";

/// Owned by a private list entry, never global or serialized. Workers receive
/// a clone so that a paused transfer can continue until the GUI closes.
#[derive(Clone, Default)]
pub struct PrivateSession {
    record: Arc<Mutex<Option<String>>>,
    pub(crate) revision: Arc<Mutex<Option<String>>>,
    torrent: Arc<Mutex<Option<Vec<u8>>>>,
}

impl std::fmt::Debug for PrivateSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PrivateSession")
    }
}

impl PrivateSession {
    pub(crate) fn save(&self, data: Option<String>) -> io::Result<()> {
        *self.record.lock().map_err(|_| io::Error::other("Private session unavailable"))? = data;
        Ok(())
    }

    pub(crate) fn read(&self) -> Option<String> {
        self.record.lock().ok()?.clone()
    }

    pub(crate) fn set_torrent(&self, bytes: Option<&[u8]>) {
        if let Ok(mut cache) = self.torrent.lock() {
            *cache = bytes.map(<[u8]>::to_vec);
        }
    }

    pub(crate) fn torrent(&self) -> Option<Vec<u8>> {
        self.torrent.lock().ok()?.clone()
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct DownloadState {
    pub version: u32,
    pub url: String,
    pub output_path: String,
    pub total_size: Option<u64>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub segments: Vec<Segment>,
}

impl DownloadState {
    /// True when the remote file still looks like the one the saved
    /// segments were downloaded from.
    pub fn matches_remote(
        &self,
        total_size: Option<u64>,
        etag: Option<&str>,
        last_modified: Option<&str>,
        ignore_time_changes: bool,
    ) -> bool {
        if self.total_size != total_size {
            return false;
        }
        if let (Some(saved), Some(now)) = (self.etag.as_deref(), etag) {
            if saved != now {
                return false;
            }
        }
        if !ignore_time_changes {
            if let (Some(saved), Some(now)) = (self.last_modified.as_deref(), last_modified) {
                if saved != now {
                    return false;
                }
            }
        }
        true
    }

    /// True when the saved parts are a map of the whole file without gaps or
    /// overlaps, and the file on the disk (`file_len` bytes) holds all the
    /// bytes that the parts record as downloaded. A file that was cut, or put
    /// in the place of the download, fails here, and the download starts again
    /// instead of completing with bad data.
    pub fn is_consistent(&self, file_len: u64) -> bool {
        let Some(total) = self.total_size else { return false };
        let mut parts: Vec<&Segment> = self.segments.iter().collect();
        parts.sort_by_key(|s| s.start);
        let mut next = 0u64;
        for part in parts {
            if part.start != next || part.end < part.start || part.end >= total || part.current_offset < part.start {
                return false;
            }
            // A part with no bytes yet needs nothing from the file.
            let done = part.downloaded_bytes();
            if done > 0 && part.start + done > file_len {
                return false;
            }
            next = part.end + 1;
        }
        next == total
    }
}

#[derive(Clone)]
pub struct ResumeManager {
    file_path: PathBuf,
    state_file_path: PathBuf,
    session: Option<PrivateSession>,
}

impl ResumeManager {
    pub fn new<P: AsRef<Path>>(file_path: P) -> Self {
        let p = file_path.as_ref().to_path_buf();
        Self {
            state_file_path: Self::state_path_for(&p),
            file_path: p,
            session: None,
        }
    }

    pub fn with_session(mut self, session: Option<PrivateSession>) -> Self {
        self.session = session;
        self
    }

    /// Path of the sidecar state file that belongs to a download target.
    pub fn state_path_for(file_path: &Path) -> PathBuf {
        let mut state_name = file_path.as_os_str().to_os_string();
        state_name.push(STATE_EXTENSION);
        PathBuf::from(state_name)
    }

    pub fn exists(&self) -> bool {
        self.session.as_ref().map_or_else(|| self.state_file_path.exists(), |s| s.read().is_some())
    }

    pub fn save_state(
        &self,
        _url: &str,
        total_size: Option<u64>,
        etag: Option<&str>,
        last_modified: Option<&str>,
        segments: &[Segment],
    ) -> io::Result<()> {
        let state = DownloadState {
            version: 1,
            // Resume checks use validators and offsets. A URL could include credentials.
            url: String::new(),
            output_path: self.file_path.to_string_lossy().to_string(),
            total_size,
            etag: etag.map(String::from),
            last_modified: last_modified.map(String::from),
            segments: segments.to_vec(),
        };

        let json_data = serde_json::to_string_pretty(&state).map_err(io::Error::other)?;
        if let Some(session) = &self.session {
            return session.save(Some(json_data));
        }

        if let Some(parent) = self.state_file_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }

        // Atomic write via temp file. The data goes to the disk before the
        // rename: after a power failure the record is the old one or the new
        // one, not an empty file.
        let tmp_path = self.state_file_path.with_extension("tmp");
        {
            let mut f = File::create(&tmp_path)?;
            f.write_all(json_data.as_bytes())?;
            f.flush()?;
            f.sync_data()?;
        }

        fs::rename(&tmp_path, &self.state_file_path)?;
        Ok(())
    }

    pub fn load_state(&self) -> Option<DownloadState> {
        if let Some(session) = &self.session {
            return serde_json::from_str(&session.read()?).ok();
        }
        if !self.exists() {
            return None;
        }
        let data = fs::read_to_string(&self.state_file_path).ok()?;
        serde_json::from_str(&data).ok()
    }

    pub fn restore_segments(&self) -> Vec<Segment> {
        match self.load_state() {
            Some(state) => Self::reset_segments(state.segments),
            None => Vec::new(),
        }
    }

    /// Prepares saved segments for a new run: unfinished work goes back to Pending.
    pub fn reset_segments(segments: Vec<Segment>) -> Vec<Segment> {
        segments
            .into_iter()
            .map(|mut s| {
                if s.is_finished() {
                    s.status = SegmentStatus::Completed;
                } else if s.status != SegmentStatus::Completed {
                    s.status = SegmentStatus::Pending;
                }
                s.speed_bps = 0.0;
                s.retries = 0;
                s.connection_id = None;
                s
            })
            .collect()
    }

    pub fn cleanup(&self) {
        if let Some(session) = &self.session {
            let _ = session.save(None);
        } else if self.exists() {
            let _ = fs::remove_file(&self.state_file_path);
        }
    }

    pub fn state_file_path(&self) -> &Path {
        &self.state_file_path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_pause_and_resume_never_write_or_delete_disk_records() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("demo.mp4");
        let session = PrivateSession::default();
        let memory = ResumeManager::new(&path).with_session(Some(session.clone()));
        memory.save_state("https://example.org/video", Some(10), None, None, &[Segment::new(0, 0, 9)]).unwrap();
        assert!(memory.exists() && !ResumeManager::state_path_for(&path).exists());
        assert_eq!(ResumeManager::new(&path).with_session(Some(session)).restore_segments().len(), 1);
        assert!(ResumeManager::new(&path).load_state().is_none());
        std::fs::write(memory.state_file_path(), "unrelated").unwrap();
        memory.cleanup();
        assert!(!memory.exists());
        assert_eq!(std::fs::read_to_string(memory.state_file_path()).unwrap(), "unrelated");
    }

    fn state(total: u64, parts: &[(u64, u64, u64)]) -> DownloadState {
        DownloadState {
            version: 1,
            url: "http://example.com/file.bin".to_string(),
            output_path: "file.bin".to_string(),
            total_size: Some(total),
            etag: None,
            last_modified: None,
            segments: parts
                .iter()
                .enumerate()
                .map(|(id, &(start, end, offset))| {
                    let mut s = Segment::new(id, start, end);
                    s.current_offset = offset;
                    s
                })
                .collect(),
        }
    }

    #[test]
    fn a_record_must_map_the_whole_file() {
        // Three parts in the order of a split: the last one was added later.
        let good = state(300, &[(0, 99, 100), (200, 299, 250), (100, 199, 100)]);
        assert!(good.is_consistent(300));
        assert!(state(1, &[(0, 0, 0)]).is_consistent(1));

        assert!(!state(300, &[(0, 99, 100), (200, 299, 250)]).is_consistent(300), "a gap");
        assert!(!state(300, &[(0, 149, 100), (100, 299, 250)]).is_consistent(300), "an overlap");
        assert!(!state(300, &[(0, 99, 100), (100, 199, 100)]).is_consistent(300), "the end is missing");
        assert!(!state(300, &[(0, 99, 100), (100, 399, 100)]).is_consistent(400), "a part past the end");
        assert!(!state(300, &[(0, 299, 0), (10, 5, 10)]).is_consistent(300), "a part with its end before its start");
        assert!(!state(300, &[]).is_consistent(300), "no parts");
        let mut unknown = state(300, &[(0, 299, 0)]);
        unknown.total_size = None;
        assert!(!unknown.is_consistent(300));
    }

    #[test]
    fn a_record_must_agree_with_the_file_on_the_disk() {
        let s = state(300, &[(0, 99, 100), (100, 199, 150), (200, 299, 260)]);
        assert!(s.is_consistent(300), "the file has its full length");
        assert!(s.is_consistent(260), "all the recorded bytes are in the file");
        assert!(!s.is_consistent(259), "the file was cut: one recorded byte is missing");
        assert!(!s.is_consistent(0));
        // Nothing downloaded yet: a file of any length agrees.
        assert!(state(300, &[(0, 149, 0), (150, 299, 150)]).is_consistent(0));
    }

    #[test]
    fn the_record_is_replaced_as_a_whole() {
        let dir = tempfile::tempdir().unwrap();
        let manager = ResumeManager::new(dir.path().join("file.bin"));
        assert!(manager.load_state().is_none());
        manager.save_state("http://a/f", Some(300), Some("\"v1\""), None, &[Segment::new(0, 0, 299)]).unwrap();
        let mut moved = Segment::new(0, 0, 299);
        moved.current_offset = 120;
        manager.save_state("http://a/f", Some(300), Some("\"v1\""), None, &[moved]).unwrap();
        let loaded = manager.load_state().unwrap();
        assert_eq!(loaded.segments[0].current_offset, 120);
        assert!(loaded.matches_remote(Some(300), Some("\"v1\""), None, true));
        assert!(!manager.state_file_path().with_extension("tmp").exists(), "no temporary file stays");

        // A damaged record is not used.
        std::fs::write(manager.state_file_path(), b"{ not json").unwrap();
        assert!(manager.load_state().is_none());
        manager.cleanup();
        assert!(!manager.exists());
    }
}
