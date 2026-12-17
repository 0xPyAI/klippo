//! Scheduler > "Periodic synchronization": finished files stay in the queue,
//! and each start of the queue asks the server for each file's version (size,
//! date, ETag). A file that changed on the server, or that is not on this
//! computer any more, downloads again; the others stay as they are.

use serde::{Deserialize, Serialize};

use crate::gui::manager::ProbeInfo;
use crate::gui::state::{DownloadKind, DownloadStatus, KlippoApp};

/// What the server said about a file: its size, its date and its ETag.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerVersion {
    pub size: Option<u64>,
    pub last_modified: Option<String>,
    pub etag: Option<String>,
}

/// Results of the checks of one queue start.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncTally {
    pub changed: usize,
    pub same: usize,
    pub failed: usize,
}

/// Why the file must download again, or None when it did not change.
/// `old` is the version of the last download (None for files from older
/// Klippo versions), `local_size` the size of the file on this computer.
pub fn sync_verdict(old: Option<&ServerVersion>, new: &ServerVersion, local_size: Option<u64>) -> Option<String> {
    let Some(local) = local_size else {
        return Some("the file is not on this computer".to_string());
    };
    if let Some(size) = new.size.filter(|s| *s != local) {
        return Some(format!("the server has {size} bytes, the file here has {local}"));
    }
    let old = old?;
    let differs = |a: &Option<String>, b: &Option<String>| matches!((a, b), (Some(a), Some(b)) if a.trim() != b.trim());
    if differs(&old.etag, &new.etag) {
        return Some("the server has a new version (ETag)".to_string());
    }
    if differs(&old.last_modified, &new.last_modified) {
        return Some(format!("the date on the server changed to {}", new.last_modified.as_deref().unwrap_or("").trim()));
    }
    None
}

impl KlippoApp {
    /// True for a queue in "Periodic synchronization" mode.
    pub fn is_sync_queue(&self, queue: Option<u32>) -> bool {
        queue.is_some_and(|q| self.settings.queues.iter().any(|c| c.id == q && c.repeat_enabled))
    }

    /// Asks the server about each finished file of a synchronization queue.
    pub(crate) fn start_sync_checks(&mut self, queue: u32) {
        if !self.is_sync_queue(Some(queue)) {
            return;
        }
        let items: Vec<(u64, String, std::path::PathBuf)> = self
            .downloads
            .iter()
            .filter(|d| d.queue == Some(queue) && d.status == DownloadStatus::Completed && d.kind == DownloadKind::Http)
            .filter(|d| !self.sync_checks.values().any(|id| *id == d.id))
            .map(|d| (d.id, d.url.clone(), d.save_path.parent().map(|p| p.to_path_buf()).unwrap_or_default()))
            .collect();
        if items.is_empty() {
            return;
        }
        self.sync_tally.insert(queue, SyncTally::default());
        for (id, url, dir) in items {
            self.probe_seq += 1;
            let probe_id = self.probe_seq;
            let options = self.request_options_for_item(&url, id);
            self.sync_checks.insert(probe_id, id);
            self.bridge.probe(probe_id, url, dir, options);
        }
        let count = self.sync_checks.len();
        self.set_status(format!("{}: checking {count} finished file(s) on the server", self.queue_name(queue)));
    }

    /// True while the server has not answered for a file of this queue.
    pub fn sync_checks_pending(&self, queue: u32) -> bool {
        self.sync_checks.values().any(|id| self.item(*id).is_some_and(|d| d.queue == Some(queue)))
    }

    /// Takes the answer for a probe that a sync check sent; false for other probes.
    pub(crate) fn take_sync_check(&mut self, probe_id: u64, result: &Result<Box<ProbeInfo>, String>) -> bool {
        let Some(id) = self.sync_checks.remove(&probe_id) else { return false };
        let Some(item) = self.item(id) else { return true };
        let Some(queue) = item.queue else { return true };
        let now = chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
        let mut tally = self.sync_tally.get(&queue).copied().unwrap_or_default();
        match result {
            Ok(info) => {
                let new = ServerVersion { size: info.total_size, last_modified: info.last_modified.clone(), etag: info.etag.clone() };
                let local = std::fs::metadata(&item.save_path).ok().filter(|m| m.is_file()).map(|m| m.len());
                match sync_verdict(item.server_version.as_ref(), &new, local) {
                    Some(reason) => {
                        tally.changed += 1;
                        let name = item.filename.clone();
                        if let Some(item) = self.item_mut(id) {
                            item.status = DownloadStatus::Queued;
                            item.error_message = None;
                            item.last_try = now;
                        }
                        self.sync_fresh.insert(id);
                        self.set_status(format!("{name}: downloads again ({reason})"));
                    }
                    None => {
                        tally.same += 1;
                        if let Some(item) = self.item_mut(id) {
                            item.last_try = now;
                            // Files from older versions get the version now.
                            item.server_version.get_or_insert(new);
                        }
                    }
                }
            }
            Err(error) => {
                tally.failed += 1;
                let name = item.filename.clone();
                self.set_status(format!("{name}: the check on the server failed ({error})"));
            }
        }
        self.sync_tally.insert(queue, tally);
        if !self.sync_checks_pending(queue) {
            self.sync_tally.remove(&queue);
            let failed = if tally.failed > 0 { format!(", {} could not be checked", tally.failed) } else { String::new() };
            self.set_status(format!("{}: {} file(s) changed, {} did not change{failed}", self.queue_name(queue), tally.changed, tally.same));
        }
        self.save_downloads();
        self.queue_tick();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(size: Option<u64>, date: Option<&str>, etag: Option<&str>) -> ServerVersion {
        ServerVersion { size, last_modified: date.map(String::from), etag: etag.map(String::from) }
    }

    #[test]
    fn a_file_that_did_not_change_stays() {
        let old = version(Some(100), Some("Wed, 16 Dec 2026 10:00:00 GMT"), Some("\"abc\""));
        assert_eq!(sync_verdict(Some(&old), &old.clone(), Some(100)), None);
        // A server that sends less than before: nothing says that the file changed.
        assert_eq!(sync_verdict(Some(&old), &version(None, None, None), Some(100)), None);
    }

    #[test]
    fn a_new_size_date_or_etag_downloads_again() {
        let old = version(Some(100), Some("Wed, 16 Dec 2026 10:00:00 GMT"), Some("\"abc\""));
        let size = sync_verdict(Some(&old), &version(Some(120), None, None), Some(100)).unwrap();
        assert!(size.contains("120"), "{size}");
        let etag = sync_verdict(Some(&old), &version(Some(100), None, Some("\"def\"")), Some(100)).unwrap();
        assert!(etag.contains("ETag"), "{etag}");
        let date = sync_verdict(Some(&old), &version(Some(100), Some("Thu, 17 Dec 2026 09:00:00 GMT"), None), Some(100)).unwrap();
        assert!(date.contains("17 Dec"), "{date}");
    }

    #[test]
    fn a_missing_or_different_local_file_downloads_again() {
        let old = version(Some(100), None, None);
        assert!(sync_verdict(Some(&old), &old.clone(), None).unwrap().contains("not on this computer"));
        assert!(sync_verdict(Some(&old), &old.clone(), Some(40)).is_some(), "a cut file");
    }

    #[test]
    fn files_from_older_versions_compare_by_size() {
        assert_eq!(sync_verdict(None, &version(Some(100), Some("x"), Some("y")), Some(100)), None);
        assert!(sync_verdict(None, &version(Some(101), None, None), Some(100)).is_some());
    }
}
