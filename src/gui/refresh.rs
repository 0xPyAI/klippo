//! "Refresh download address": a download whose link expired gets a new
//! address, from the browser (the user clicks the download link again on the
//! web page) or typed in, and continues where it stopped.

use crate::gui::ipc::IpcMessage;
use crate::gui::manager::ProbeInfo;
use crate::gui::state::{format_bytes, DownloadKind, DownloadStatus, KlippoApp};

/// A new address with the browser's data for it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewAddress {
    pub url: String,
    /// The name that the browser gave the file, when it came from the browser.
    pub filename: Option<String>,
    pub referer: Option<String>,
    pub cookies: Option<String>,
    pub user_agent: Option<String>,
    pub post_data: Option<String>,
    pub post_type: Option<String>,
    pub browser_proxy: Option<String>,
}

impl NewAddress {
    pub fn typed(url: &str) -> Self {
        Self { url: url.trim().to_string(), ..Default::default() }
    }

    pub fn from_message(msg: &IpcMessage) -> Self {
        Self {
            url: msg.url.trim().to_string(),
            filename: msg.filename.clone(),
            referer: msg.referer.clone(),
            cookies: msg.cookies.clone(),
            user_agent: msg.user_agent.clone(),
            post_data: msg.post_data.clone(),
            post_type: msg.post_type.clone(),
            browser_proxy: msg.browser_proxy.clone(),
        }
    }
}

/// The open "Refresh download address" dialog.
#[derive(Debug, Clone, Default)]
pub struct RefreshDialog {
    pub id: u64,
    /// The address in the text box.
    pub typed: String,
    /// The new address that waits for the server's answer (probe id).
    pub checking: Option<(u64, NewAddress)>,
    /// The new address gives a file of another size: it needs the user's OK.
    pub mismatch: Option<(NewAddress, String)>,
    pub error: Option<String>,
}

/// What to do with a new address after the server answered. `old_size` is the
/// size of the download, `new_size` the size at the new address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefreshVerdict {
    /// The same file: the download continues where it stopped.
    Continue,
    /// Another size: the user must agree, then the download starts again.
    AskFirst(String),
}

pub fn refresh_verdict(old_size: Option<u64>, new_size: Option<u64>) -> RefreshVerdict {
    match (old_size, new_size) {
        (Some(old), Some(new)) if old != new => RefreshVerdict::AskFirst(format!(
            "The new address gives a file of {} ({new} bytes), but the download is {} ({old} bytes).",
            format_bytes(new),
            format_bytes(old)
        )),
        (Some(old), None) => RefreshVerdict::AskFirst(format!(
            "The server does not give the size at the new address, so Klippo cannot see that it is the same file of {}.",
            format_bytes(old)
        )),
        _ => RefreshVerdict::Continue,
    }
}

/// True for an error that an expired or changed link can cause.
pub fn looks_expired(error: &str) -> bool {
    let e = error.to_lowercase();
    ["http 403", "http 404", "http 410", "expired", "forbidden", "gone"].iter().any(|k| e.contains(k))
}

impl KlippoApp {
    /// Opens the dialog for a download from a web address (not for streams).
    pub fn open_refresh_dialog(&mut self, id: u64) {
        let Some(item) = self.item(id) else { return };
        if item.kind != DownloadKind::Http || item.status == DownloadStatus::Completed {
            return;
        }
        if item.status.is_active() {
            self.pause_download(id);
        }
        self.refresh = Some(RefreshDialog { id, ..Default::default() });
    }

    /// Takes a link that the browser sent while the dialog waits. False when
    /// the message is not for the dialog.
    pub(crate) fn refresh_take_message(&mut self, msg: &IpcMessage) -> bool {
        let waiting = self.refresh.as_ref().is_some_and(|r| {
            r.checking.is_none() && r.mismatch.is_none() && self.item(r.id).is_some_and(|i| i.private == msg.private)
        });
        if !waiting || !msg.from_browser || msg.url.trim().is_empty() || !msg.batch_urls.is_empty() || msg.adopt_path.is_some() {
            return false;
        }
        self.refresh_check(NewAddress::from_message(msg));
        true
    }

    /// Asks the server about the new address, with the browser's data for it.
    pub fn refresh_check(&mut self, address: NewAddress) {
        let Some(id) = self.refresh.as_ref().map(|r| r.id) else { return };
        let Some(mut item) = self.item(id).cloned() else { return };
        if url::Url::parse(&address.url).map(|u| !matches!(u.scheme(), "http" | "https" | "ftp")).unwrap_or(true) {
            if let Some(r) = self.refresh.as_mut() {
                r.error = Some("This is not a web address (http, https or ftp).".to_string());
            }
            return;
        }
        apply_address(&mut item, &address);
        self.probe_seq += 1;
        let probe_id = self.probe_seq;
        let options = self.request_options_for_copy(&address.url, &item);
        let dir = item.save_path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        self.bridge.probe(probe_id, address.url.clone(), dir, options);
        if let Some(r) = self.refresh.as_mut() {
            r.error = None;
            r.checking = Some((probe_id, address));
        }
    }

    /// Takes the server's answer for the new address; false for other probes.
    pub(crate) fn take_refresh_probe(&mut self, probe_id: u64, result: &Result<Box<ProbeInfo>, String>) -> bool {
        let Some(refresh) = self.refresh.as_mut() else { return false };
        let Some((_, address)) = refresh.checking.take().filter(|(p, _)| *p == probe_id) else { return false };
        let id = refresh.id;
        match result {
            Err(e) => refresh.error = Some(format!("The new address does not work: {e}")),
            Ok(info) => {
                let old_size = self.item(id).and_then(|i| i.total_size);
                match refresh_verdict(old_size, info.total_size) {
                    RefreshVerdict::Continue => self.refresh_apply(address, false),
                    RefreshVerdict::AskFirst(text) => {
                        if let Some(r) = self.refresh.as_mut() {
                            r.mismatch = Some((address, text));
                        }
                    }
                }
            }
        }
        true
    }

    /// Puts the new address in the download and starts it: from where it
    /// stopped, or from the start when `fresh`.
    pub fn refresh_apply(&mut self, address: NewAddress, fresh: bool) {
        let Some(id) = self.refresh.take().map(|r| r.id) else { return };
        let Some(item) = self.item_mut(id) else { return };
        apply_address(item, &address);
        let name = item.filename.clone();
        self.save_downloads();
        if fresh {
            self.redownload(id);
        } else {
            self.resume_download(id);
        }
        self.set_status(format!("{name}: new address; the download continues"));
    }
}

/// Puts the new address and the browser's data for it in a download. The
/// file name stays: the server's name for the new address does not rename it.
fn apply_address(item: &mut crate::gui::state::DownloadItem, address: &NewAddress) {
    item.url = address.url.clone();
    if address.referer.is_some() {
        item.referer = address.referer.clone();
    }
    if address.cookies.is_some() {
        item.cookies = address.cookies.clone();
    }
    if address.user_agent.is_some() {
        item.user_agent = address.user_agent.clone();
    }
    if address.post_data.is_some() || address.filename.is_some() {
        // A link from the browser brings its own form data, or none.
        item.post_data = address.post_data.clone();
        item.post_type = address.post_type.clone();
    }
    if address.browser_proxy.is_some() {
        item.browser_proxy = address.browser_proxy.clone();
    }
    item.via_browser_proxy = false;
    item.error_message = None;
    item.filename_auto = false;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_size_continues_and_another_size_asks() {
        assert_eq!(refresh_verdict(Some(1000), Some(1000)), RefreshVerdict::Continue);
        assert_eq!(refresh_verdict(None, Some(5)), RefreshVerdict::Continue, "a download of unknown size");
        assert_eq!(refresh_verdict(None, None), RefreshVerdict::Continue);
        let RefreshVerdict::AskFirst(text) = refresh_verdict(Some(1000), Some(2000)) else { panic!("another size must ask") };
        assert!(text.contains("2000 bytes") && text.contains("1000 bytes"), "{text}");
        assert!(matches!(refresh_verdict(Some(1000), None), RefreshVerdict::AskFirst(_)), "no size: Klippo cannot compare");
    }

    #[test]
    fn expired_links_are_known_by_their_errors() {
        assert!(looks_expired("HTTP 403 Forbidden"));
        assert!(looks_expired("HTTP 410 Gone"));
        assert!(looks_expired("The link expired"));
        assert!(!looks_expired("HTTP 503 Service Unavailable"));
        assert!(!looks_expired("Connection timed out"));
    }

    #[test]
    fn a_new_address_keeps_the_name_and_takes_the_browser_data() {
        let mut item: crate::gui::state::DownloadItem = serde_json::from_value(serde_json::json!({
            "id": 1, "url": "https://cdn.example.com/old?sig=1", "filename": "movie.mp4", "save_path": "C:/d/movie.mp4",
            "category": "Video", "total_size": 1000, "downloaded_bytes": 500, "status": "Failed", "speed_bps": 0.0,
            "eta_seconds": null, "date_added": "", "resumable": true, "connections": 8, "segments": [],
            "error_message": "HTTP 403 Forbidden", "filename_auto": true, "cookies": "old=1", "referer": "https://example.com/page",
            "via_browser_proxy": true, "post_data": "b2xk"
        }))
        .unwrap();
        let mut msg = IpcMessage { url: " https://cdn.example.com/new?sig=2 ".to_string(), from_browser: true, ..Default::default() };
        msg.cookies = Some("new=2".to_string());
        msg.filename = Some("movie.mp4".to_string());
        apply_address(&mut item, &NewAddress::from_message(&msg));
        assert_eq!(item.url, "https://cdn.example.com/new?sig=2");
        assert_eq!(item.cookies.as_deref(), Some("new=2"));
        assert_eq!(item.referer.as_deref(), Some("https://example.com/page"), "no referer from the browser: the old one stays");
        assert_eq!(item.post_data, None, "a plain link from the browser has no form data");
        assert_eq!(item.error_message, None);
        assert!(!item.filename_auto, "the name stays movie.mp4");
        assert!(!item.via_browser_proxy);
        // A typed address changes only the address.
        apply_address(&mut item, &NewAddress::typed("https://mirror.example.org/movie.mp4"));
        assert_eq!(item.cookies.as_deref(), Some("new=2"));
    }
}
