//! Runtime-only work. A pending transfer remains stoppable, and a pending link
//! lookup holds its queue slot until it succeeds, fails or the user cancels it.
use std::collections::HashMap;
use std::time::{Duration, Instant};

use eframe::egui;

use super::refresh::{self, NewAddress};
use super::state::{DownloadItem, DownloadKind, DownloadStatus, KlippoApp};
use super::video::job::Job;

const MAX_LOOKUPS: usize = 2;
const MAX_RETRIES: u8 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Connectivity {
    Offline,
    Online,
    Unknown,
}

// Resolve the optional Windows 10 2004 API at runtime. Older versions still
// get delayed retries. No traffic is sent to a third-party connectivity test.
#[cfg(windows)]
fn connectivity() -> Connectivity {
    use windows_sys::Win32::{
        Foundation::FreeLibrary,
        Networking::WinSock::{
            NetworkConnectivityLevelHintConstrainedInternetAccess as LIMITED, NetworkConnectivityLevelHintInternetAccess as INTERNET,
            NetworkConnectivityLevelHintLocalAccess as LOCAL, NetworkConnectivityLevelHintNone as NONE, NL_NETWORK_CONNECTIVITY_HINT,
        },
        System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32},
    };
    type GetHint = unsafe extern "system" fn(*mut NL_NETWORK_CONNECTIVITY_HINT) -> u32;
    // SAFETY: the function signature matches netioapi.h. The module stays
    // loaded through the call and the output is read only on success.
    unsafe {
        let module = LoadLibraryExW(windows_sys::w!("iphlpapi.dll"), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        if module.is_null() {
            return Connectivity::Unknown;
        }
        let mut result = Connectivity::Unknown;
        if let Some(proc) = GetProcAddress(module, c"GetNetworkConnectivityHint".as_ptr().cast()) {
            let hint_fn: GetHint = std::mem::transmute(proc);
            let mut hint = std::mem::MaybeUninit::uninit();
            if hint_fn(hint.as_mut_ptr()) == 0 {
                result = match hint.assume_init().ConnectivityLevel {
                    INTERNET => Connectivity::Online,
                    NONE | LOCAL | LIMITED => Connectivity::Offline,
                    _ => Connectivity::Unknown,
                };
            }
        }
        FreeLibrary(module);
        result
    }
}

#[cfg(not(windows))]
fn connectivity() -> Connectivity {
    Connectivity::Unknown
}

fn network_error(message: &str) -> bool {
    let e = message.to_ascii_lowercase();
    if [
        "http ",
        "certificate",
        "tls ",
        "ssl ",
        "forbidden",
        "permission denied",
        "access denied",
        "authentication",
        "proxy authentication",
        "no space",
        "invalid url",
        "cancelled",
        "canceled",
        "expired",
        "disk full",
    ]
    .iter()
    .any(|s| e.contains(s))
    {
        return false;
    }
    [
        "cannot connect to the server",
        "connection timed out",
        "couldn't reach the site",
        "the site stopped sending data",
        "video inspection timed out",
        "connection reset",
        "connection refused",
        "connection was interrupted",
        "connection closed before",
        "connection aborted",
        "network is unreachable",
        "network unreachable",
        "network is down",
        "network connection",
        "dns error",
        "failed to lookup address",
        "failed to connect",
        "no such host is known",
        "error sending request for url",
        "error decoding response body",
        "os error 10050",
        "os error 10051",
        "os error 10053",
        "os error 10054",
        "os error 10060",
        "os error 10065",
        "os error 11001",
    ]
    .iter()
    .any(|s| e.contains(s))
}

fn can_reconnect(item: &DownloadItem, message: &str) -> bool {
    !item.media.live
        && item.replayable_request()
        && matches!(item.kind, DownloadKind::Http | DownloadKind::Hls | DownloadKind::Youtube | DownloadKind::Ftp)
        && (item.downloaded_bytes == 0 || item.resumable_transfer())
        && !(item.kind == DownloadKind::Http && item.media.selected_chapters() > 0)
        && network_error(message)
}

#[derive(Debug, Clone, Copy)]
enum Pending {
    Refresh,
    Network { after: Instant, offline: bool, refresh: bool },
}

#[derive(Default, Debug, Clone, Copy)]
pub(super) struct Attempt {
    pending: Option<Pending>,
    refreshed: bool,
    preflight: bool,
    retries: u8,
}

impl Attempt {
    pub(super) fn label(self) -> Option<&'static str> {
        match self.pending? {
            Pending::Refresh => Some("Refreshing link"),
            Pending::Network { offline: true, .. } => Some("Waiting for internet"),
            Pending::Network { .. } => Some("Reconnecting"),
        }
    }

    pub(super) fn automatic(self) -> bool {
        self.refreshed || self.retries > 0
    }

    pub(super) fn waiting(self) -> bool {
        matches!(self.pending, Some(Pending::Network { .. }))
    }

    pub(super) fn offline(self) -> bool {
        matches!(self.pending, Some(Pending::Network { offline: true, .. }))
    }

    // A retried page lookup still owns its slot. An interrupted file goes
    // through queue dispatch again, so another ready file can use the slot.
    pub(super) fn yields_slot(self) -> bool {
        matches!(self.pending, Some(Pending::Network { refresh: false, .. }))
    }

    fn wait(&mut self, now: Instant, refresh: bool) -> bool {
        if self.retries >= MAX_RETRIES {
            return false;
        }
        let delay = Duration::from_secs(5 << self.retries);
        self.pending = Some(Pending::Network { after: now + delay, offline: false, refresh });
        true
    }

    fn ready(&mut self, now: Instant, state: Connectivity) -> bool {
        let Some(Pending::Network { after, ref mut offline, refresh }) = self.pending else { return false };
        if state == Connectivity::Offline {
            *offline = true;
            return false;
        }
        if now < after && (!*offline || state != Connectivity::Online) {
            return false;
        }
        self.retries += 1;
        self.pending = refresh.then_some(Pending::Refresh);
        true
    }
}

#[derive(Default)]
pub(super) struct Recovery {
    lookups: HashMap<u64, Job<NewAddress>>,
    last_hint: Option<(Instant, Connectivity)>,
}

impl Recovery {
    pub(super) fn cancel(&mut self, id: u64) {
        self.lookups.remove(&id);
    }

    fn network(&mut self, now: Instant) -> Connectivity {
        if let Some((at, hint)) = self.last_hint {
            if now.saturating_duration_since(at) < Duration::from_secs(2) {
                return hint;
            }
        }
        let hint = connectivity();
        self.last_hint = Some((now, hint));
        hint
    }
}

impl KlippoApp {
    fn automatic_page(&self, item: &DownloadItem) -> Option<String> {
        let settings = self.settings_backup.as_ref().unwrap_or(&self.settings);
        if !settings.auto_refresh_links {
            return None;
        }
        let page = refresh::auto_page(item)?;
        if self.settings.site_logins.iter().any(|login| login.matches(&item.url) || login.matches(&page)) {
            return None;
        }
        Some(page)
    }

    fn begin_refresh(&mut self, id: u64, preflight: bool) {
        let Some(item) = self.item_mut(id) else { return };
        item.recovery.refreshed = true;
        item.recovery.preflight = preflight;
        item.recovery.pending = Some(Pending::Refresh);
        item.status = DownloadStatus::Connecting;
        item.error_message = None;
        item.schedule = None;
        self.retry_not_before.remove(&id);
        self.save_downloads();
    }

    pub(super) fn refresh_before_start(&mut self, id: u64) -> bool {
        let Some(item) = self.item(id) else { return false };
        if item.recovery.pending.is_some() {
            return true;
        }
        if !item.recovery.refreshed
            && !item.restart_requested
            && (item.schedule.is_some() || item.queue.is_some() || item.recovery.retries > 0)
            && refresh::expiring(item, chrono::Utc::now().timestamp())
            && self.automatic_page(item).is_some()
        {
            self.begin_refresh(id, true);
            return true;
        }
        false
    }

    pub(super) fn recover_failure(&mut self, id: u64, error: &str) -> bool {
        let Some(item) = self.item(id) else { return false };
        if item.status != DownloadStatus::Failed || self.refresh.as_ref().is_some_and(|r| r.id == id) {
            return false;
        }
        if !item.recovery.refreshed && refresh::expired_error(item, error) && self.automatic_page(item).is_some() {
            self.begin_refresh(id, false);
            return true;
        }
        if self.settings_backup.as_ref().unwrap_or(&self.settings).reconnect && can_reconnect(item, error) {
            let Some(item) = self.item_mut(id) else { return false };
            if item.recovery.wait(Instant::now(), false) {
                item.status = DownloadStatus::Connecting;
                item.error_message = None;
                self.retry_not_before.remove(&id);
                self.set_status("Connection interrupted. Klippo will try again when the network is available.");
                return true;
            }
            self.queue_skip.insert(id);
        } else if item.recovery.automatic() && (refresh::looks_expired(error) || error.contains("saved parts")) {
            self.queue_skip.insert(id);
        }
        false
    }

    pub(super) fn recovery_tick(&mut self, ctx: &egui::Context) {
        if !self.downloads.iter().any(|d| d.recovery.pending.is_some()) {
            return;
        }
        let now = Instant::now();
        let hint = if self.downloads.iter().any(|d| d.recovery.waiting()) { self.recovery.network(now) } else { Connectivity::Unknown };
        self.poll_recovery(ctx, now, hint);
    }

    fn poll_recovery(&mut self, ctx: &egui::Context, now: Instant, hint: Connectivity) {
        let ids = super::queues::ordered_ids(self.downloads.iter().filter(|d| d.recovery.pending.is_some()));
        for id in ids {
            let Some(item) = self.item(id) else { continue };
            if item.status != DownloadStatus::Connecting {
                self.recovery.cancel(id);
                self.item_mut(id).unwrap().recovery = Attempt::default();
                continue;
            }
            if item.recovery.waiting() {
                if !self.settings_backup.as_ref().unwrap_or(&self.settings).reconnect {
                    self.pause_download(id);
                    continue;
                }
                if self.limit_reached() {
                    continue;
                }
                let item = self.item_mut(id).unwrap();
                if !item.recovery.ready(now, hint) {
                    continue;
                }
                if item.recovery.pending.is_none() {
                    if item.queue.is_some_and(|q| self.running_queues.contains(&q)) {
                        // Let the queue re-evaluate priority and free slots.
                        self.item_mut(id).unwrap().status = DownloadStatus::Queued;
                    } else {
                        self.start_item(id, false);
                    }
                    continue;
                }
            }
            if !self.settings_backup.as_ref().unwrap_or(&self.settings).auto_refresh_links {
                self.pause_download(id);
                continue;
            }
            if self.limit_reached() {
                continue;
            }
            if let Some(job) = self.recovery.lookups.get(&id) {
                if let Some(result) = job.poll() {
                    self.recovery.cancel(id);
                    self.finish_refresh(id, result);
                }
            } else if self.recovery.lookups.len() < MAX_LOOKUPS {
                let item = self.item(id).unwrap().clone();
                let Some(page) = self.automatic_page(&item) else {
                    self.finish_refresh(id, Err("The source requires manual confirmation.".into()));
                    continue;
                };
                let options = self.page_request_options(&page);
                let prefs = self.settings.inspection_preferences(&self.settings.video.for_page(&page));
                let job = Job::start(ctx, "refresh", move |_| refresh::renew(item, page, options, prefs));
                self.recovery.lookups.insert(id, job);
            }
        }
    }

    fn finish_refresh(&mut self, id: u64, result: Result<NewAddress, String>) {
        let Some(item) = self.item(id).filter(|i| matches!(i.recovery.pending, Some(Pending::Refresh))) else { return };
        let result = result.and_then(|address| {
            if self.automatic_page(item).is_none() || self.settings.site_logins.iter().any(|login| login.matches(&address.url)) {
                Err("The source requires manual confirmation.".into())
            } else {
                Ok(address)
            }
        });
        let reconnect = self.settings_backup.as_ref().unwrap_or(&self.settings).reconnect;
        let item = self.item_mut(id).unwrap();
        item.recovery.pending = None;
        match result {
            Ok(address) => {
                refresh::apply_address(item, &address);
                item.filename_auto = false;
                if item.downloaded_bytes == 0 {
                    item.total_size = address.media.estimate;
                }
                self.start_item(id, false);
                self.set_status("Video link refreshed. Continuing with the original format.");
            }
            Err(e) => {
                if reconnect && can_reconnect(item, &e) && item.recovery.wait(Instant::now(), true) {
                    return;
                }
                // A page can keep offering the same short-lived URL until
                // its deadline. Give the unexpired original its first try.
                if item.recovery.preflight
                    && item.downloaded_bytes == 0
                    && refresh::expiry(item).is_some_and(|t| t > chrono::Utc::now().timestamp())
                {
                    self.start_item(id, false);
                    return;
                }
                item.status = DownloadStatus::Failed;
                // Page errors may include signed URLs. Keep them out of history.
                item.error_message = Some("Link expired. Choose Refresh download address to confirm the replacement.".into());
                self.queue_skip.insert(id);
                self.set_status("Could not confirm the video. Use Refresh download address to continue.");
                self.save_downloads();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lost_network_waits_without_spending_retries_and_reconnects_once() {
        let now = Instant::now();
        let mut attempt = Attempt::default();
        assert!(attempt.wait(now, false));
        assert!(!attempt.ready(now + Duration::from_secs(1), Connectivity::Offline));
        assert_eq!(attempt.label(), Some("Waiting for internet"));
        assert!(attempt.offline() && attempt.yields_slot());
        assert!(attempt.ready(now + Duration::from_secs(2), Connectivity::Online));
        assert!(!attempt.ready(now + Duration::from_secs(3), Connectivity::Online));
        assert!(attempt.wait(now, true));
        assert!(!attempt.yields_slot());
        assert!(!attempt.ready(now + Duration::from_secs(5000), Connectivity::Offline));
        assert_eq!(attempt.retries, 1);
        assert!(attempt.ready(now + Duration::from_secs(5001), Connectivity::Online));
        assert!(matches!(attempt.pending, Some(Pending::Refresh)));
    }

    #[test]
    fn retry_delays_increase_and_stop_even_on_platforms_without_a_hint() {
        let now = Instant::now();
        let mut attempt = Attempt::default();
        for delay in [5, 10, 20, 40, 80] {
            assert!(attempt.wait(now, false));
            assert!(!attempt.ready(now + Duration::from_secs(delay - 1), Connectivity::Online));
            assert!(attempt.ready(now + Duration::from_secs(delay), Connectivity::Unknown));
        }
        assert!(!attempt.wait(now, false));
    }

    #[test]
    fn reconnect_retries_only_interrupted_replayable_transfers() {
        let mut item: DownloadItem = serde_json::from_value(serde_json::json!({
            "id":2, "url":"https://example.org/file", "filename":"file", "save_path":"file", "category":"General",
            "downloaded_bytes":2, "status":"Failed", "speed_bps":0., "date_added":"", "resumable":true,"connections":4,"segments":[]
        }))
        .unwrap();
        for error in [
            "Cannot connect to the server: DNS error",
            "Connection reset",
            "Connection timed out",
            "The connection was interrupted",
            "Connection closed before the part was complete",
        ] {
            assert!(can_reconnect(&item, error), "{error}");
        }
        for error in [
            "HTTP 403",
            "HTTP 429",
            "cannot connect to the server: certificate expired",
            "Disk full",
            "HTTP 401",
            "cancelled",
            "saved parts do not match",
            "Checksum mismatch",
        ] {
            assert!(!can_reconnect(&item, error), "{error}");
        }
        item.resumable = false;
        assert!(!can_reconnect(&item, "Connection reset"));
        item.downloaded_bytes = 0;
        assert!(can_reconnect(&item, "Connection reset"));
        item.post_data = Some("submit".into());
        assert!(!can_reconnect(&item, "Connection reset"));
        item.post_data = None;
        item.url.push_str("?one-time-token=x");
        assert!(!can_reconnect(&item, "Connection reset"));
        item.url = "https://example.org/file?token=x".into();
        assert!(can_reconnect(&item, "Connection reset"));
        item.media.live = true;
        assert!(!can_reconnect(&item, "Connection reset"));
    }
}
