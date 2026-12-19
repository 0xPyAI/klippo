//! BitTorrent in the window: which addresses are torrents, the torrent's
//! files in "Download File Info" (the user chooses which to download), and
//! the name and size of a torrent in the list when its metadata comes.

use std::time::Duration;

use crate::core::http;
use crate::core::torrent::{self, TorrentInfo, TorrentSettings};
use crate::gui::state::{app_data_dir, AppSettings, Category, DownloadKind, DownloadStatus, KlippoApp, NewDownload};

/// The torrent's files in the dialog.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum TorrentProbe {
    #[default]
    Idle,
    /// Klippo reads the .torrent file, or asks peers for the metadata of a magnet link.
    Pending { probe_id: u64 },
    Done(TorrentInfo),
    /// The files could not be read (the download can still start: it gets all files).
    Failed(String),
}

impl AppSettings {
    /// DHT, upload limit and data folder for the torrent session.
    pub fn torrent_settings(&self) -> TorrentSettings {
        TorrentSettings { dht: self.torrent_dht, data_dir: app_data_dir(), upload_bps: self.torrent_upload_kbps.saturating_mul(1024) }
    }

    /// True for a magnet link, and (when the setting is on) for a .torrent
    /// address or a file the browser names `*.torrent`.
    pub fn is_torrent_link(&self, url: &str, filename: Option<&str>) -> bool {
        if torrent::is_magnet(url) {
            return true;
        }
        if !self.torrent_open_links || crate::core::ftp::is_ftp_url(url) {
            return false;
        }
        torrent::is_torrent_source(url) || filename.is_some_and(|f| f.trim().to_ascii_lowercase().ends_with(".torrent"))
    }
}

/// A name for a torrent before its metadata comes: a magnet link's `dn`, or
/// the name of the .torrent file (from the browser, or from the address).
pub fn torrent_label(url: &str, filename: Option<&str>) -> Option<String> {
    if torrent::is_magnet(url) {
        return torrent::display_name(url);
    }
    filename.filter(|f| f.trim().to_ascii_lowercase().ends_with(".torrent")).and_then(torrent::display_name).or_else(|| torrent::display_name(url))
}

/// The category of the torrent's largest file.
pub fn torrent_category(info: &TorrentInfo) -> Category {
    let largest = info.files.iter().max_by_key(|f| f.size).map(|f| f.path.as_str()).unwrap_or(&info.name);
    Category::from_filename(largest)
}

impl KlippoApp {
    /// Names the dialog's download after the torrent (before its metadata comes).
    pub(crate) fn name_add_torrent(&mut self, name: Option<String>) {
        let name = name.map(|n| http::sanitize_filename(n.trim())).filter(|n| !n.is_empty());
        self.add.filename = name.unwrap_or_else(|| "torrent".to_string());
        self.add.category = Category::from_filename(&self.add.filename);
        self.update_add_dir_for_category();
    }

    /// Reads the dialog's torrent (its name and files) once typing has paused.
    pub fn tick_add_torrent(&mut self) {
        if !self.add.open || self.add.kind != DownloadKind::Torrent || self.add.torrent != TorrentProbe::Idle {
            return;
        }
        let url = self.add.url.trim().to_string();
        if !torrent::is_torrent_source(&url) && !url.starts_with("http://") && !url.starts_with("https://") {
            return;
        }
        if self.add.url_changed_at.is_some_and(|t| t.elapsed() < Duration::from_millis(600)) {
            return;
        }
        self.probe_seq += 1;
        let probe_id = self.probe_seq;
        let mut options = self.request_options_for(&url, None);
        // The user can still opt into privacy before confirming this dialog.
        options.private_session = Some(self.add.torrent_session.clone());
        self.bridge.probe_torrent(probe_id, url, options, self.settings.torrent_settings());
        self.add.torrent = TorrentProbe::Pending { probe_id };
    }

    /// Takes the torrent's files; an answer for an older address is dropped.
    pub(crate) fn apply_torrent_probe(&mut self, probe_id: u64, result: Result<TorrentInfo, String>) {
        if self.add.torrent != (TorrentProbe::Pending { probe_id }) {
            return;
        }
        match result {
            Ok(info) => {
                self.add.torrent_choice = vec![true; info.files.len()];
                if !self.add.filename_edited {
                    self.add.filename = info.save_name();
                    self.add.category = torrent_category(&info);
                    self.update_add_dir_for_category();
                }
                self.add.torrent = TorrentProbe::Done(info);
            }
            Err(e) => self.add.torrent = TorrentProbe::Failed(e),
        }
    }

    /// The files chosen in the dialog go with the new download.
    pub(crate) fn apply_torrent_choice(&self, new: &mut NewDownload) {
        if new.kind != DownloadKind::Torrent {
            return;
        }
        new.resumable = true;
        let TorrentProbe::Done(ref info) = self.add.torrent else { return };
        let chosen: Vec<usize> = info.files.iter().zip(&self.add.torrent_choice).filter(|(_, on)| **on).map(|(f, _)| f.index).collect();
        // All files (or none, which cannot be a download): no choice to keep.
        new.torrent_files = (!chosen.is_empty() && chosen.len() < info.files.len()).then_some(chosen);
        new.total_size = Some(info.selected_size(new.torrent_files.as_deref()));
        // The name is the torrent's (or the user's): it stays.
        new.filename_auto = false;
        new.torrent = Some(info.clone());
        new.torrent_session = Some(self.add.torrent_session.clone());
    }

    /// A running torrent's metadata came: its name and size in the list.
    pub(crate) fn apply_torrent_info(&mut self, id: u64, info: TorrentInfo) {
        let Some(item) = self.item_mut(id) else { return };
        item.total_size = Some(info.selected_size(item.torrent_files.as_deref()));
        if item.filename_auto && item.status != DownloadStatus::Completed {
            item.filename = info.save_name();
        }
        item.torrent = Some(info);
        self.save_downloads();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::torrent::TorrentFile;

    #[test]
    fn magnet_and_torrent_links() {
        let mut s = AppSettings::default();
        assert!(s.is_torrent_link("magnet:?xt=urn:btih:abc", None));
        assert!(s.is_torrent_link("https://x.org/a.torrent", None));
        assert!(s.is_torrent_link("https://x.org/download.php?id=4", Some("Show.torrent")));
        assert!(!s.is_torrent_link("https://x.org/a.zip", Some("a.zip")));
        assert!(!s.is_torrent_link("ftp://x.org/a.torrent", None));
        // Off: Klippo saves the .torrent file; a magnet link is still a torrent.
        s.torrent_open_links = false;
        assert!(!s.is_torrent_link("https://x.org/a.torrent", None));
        assert!(s.is_torrent_link("magnet:?xt=urn:btih:abc", None));
        assert_eq!(s.torrent_settings().upload_bps, 0);
        s.torrent_upload_kbps = 50;
        assert_eq!(s.torrent_settings().upload_bps, 50 * 1024);
    }

    #[test]
    fn a_torrent_is_named_before_its_metadata_comes() {
        assert_eq!(torrent_label("magnet:?xt=urn:btih:abc&dn=Big+Show", Some("x.torrent")).as_deref(), Some("Big Show"));
        assert_eq!(torrent_label("magnet:?xt=urn:btih:abc", None), None);
        // A download address that names nothing: the browser's file name counts.
        assert_eq!(torrent_label("https://x.org/download.php?id=4", Some("Ubuntu 24.04.torrent")).as_deref(), Some("Ubuntu 24.04"));
        assert_eq!(torrent_label("https://x.org/files/linux.torrent", None).as_deref(), Some("linux"));
    }

    #[test]
    fn the_largest_file_names_the_category() {
        let file = |index, path: &str, size| TorrentFile { index, path: path.to_string(), size };
        let info = TorrentInfo { name: "Show".into(), files: vec![file(0, "a.srt", 10), file(1, "a.mkv", 9000), file(2, "a.nfo", 5)], ..Default::default() };
        assert_eq!(torrent_category(&info), Category::from_filename("a.mkv"));
    }
}
