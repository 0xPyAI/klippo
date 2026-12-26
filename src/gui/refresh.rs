//! Renew expired file and video sessions without renaming the output. A
//! refreshed stream must also pass the on-disk revision check in the engine.
use crate::core::{
    http,
    video::{self, Media},
    ResumeManager, YoutubeSpec,
};
use crate::gui::ipc::IpcMessage;
use crate::gui::manager::ProbeInfo;
use crate::gui::state::{format_bytes, DownloadItem, DownloadKind, KlippoApp, NewDownload};
use crate::gui::video::job::Job;
use eframe::egui;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewAddress {
    pub url: String,
    pub filename: Option<String>,
    pub referer: Option<String>,
    pub cookies: Option<String>,
    pub user_agent: Option<String>,
    pub post_data: Option<String>,
    pub post_type: Option<String>,
    pub browser_proxy: Option<String>,
    pub media: Media,
    pub youtube: Option<YoutubeSpec>,
    pub audio_url: Option<String>,
    pub master_url: Option<String>,
    pub stream: bool,
    pub captured: bool,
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
            media: msg.media.clone(),
            youtube: msg.youtube.clone(),
            audio_url: msg.audio_url.clone(),
            master_url: msg.master_url.clone(),
            stream: msg.hls || msg.audio_url.is_some() || crate::gui::state::is_hls_url(&msg.url),
            captured: msg.from_browser,
        }
    }

    pub fn from_new(new: &NewDownload) -> Self {
        Self {
            url: new.url.clone(),
            filename: Some(new.filename.clone()),
            referer: new.referer.clone(),
            cookies: new.cookies.clone(),
            user_agent: new.user_agent.clone(),
            post_data: new.post_data.clone(),
            post_type: new.post_type.clone(),
            browser_proxy: new.browser_proxy.clone(),
            media: new.media.clone(),
            youtube: new.youtube.clone(),
            audio_url: new.audio_url.clone(),
            master_url: new.master_url.clone(),
            stream: new.kind == DownloadKind::Hls,
            captured: true,
        }
    }

    fn compatible_kind(&self, item: &DownloadItem) -> bool {
        match item.kind {
            DownloadKind::Youtube => self.youtube.as_ref().zip(item.youtube.as_ref()).is_some_and(|(a, b)| {
                !a.live && !a.video_id.is_empty() && a.video_id == b.video_id && a.video.is_some() == b.video.is_some()
            }),
            DownloadKind::Hls => self.youtube.is_none() && self.stream && self.media.live == item.media.live,
            DownloadKind::Http => self.youtube.is_none() && !self.stream,
            _ => false,
        }
    }

    fn same_source(&self, item: &DownloadItem) -> bool {
        if !self.compatible_kind(item) {
            return false;
        }
        if item.kind == DownloadKind::Youtube {
            return true;
        }
        if !self.media.source_id.is_empty() && !item.media.source_id.is_empty() {
            return self.media.source_id == item.media.source_id;
        }
        let same = |a: &str, b: &str| video::identity(a).is_some_and(|id| video::identity(b).as_deref() == Some(&id));
        let page = self.referer.as_deref().unwrap_or(&self.media.page);
        same(&self.url, &item.url)
            || same(&self.media.page, &item.media.page)
            || same(page, item.referer.as_deref().unwrap_or(&item.media.page))
            || (item.kind == DownloadKind::Http && self.filename.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(&item.filename)))
    }

    pub fn label(&self) -> String {
        let title = if self.media.title.is_empty() { self.filename.as_deref().unwrap_or("Media") } else { &self.media.title };
        let hint = if self.media.format_id.is_empty() {
            self.media.estimate.map(|n| format!("~{}", format_bytes(n))).unwrap_or_default()
        } else {
            self.media.format_id.clone()
        };
        [title.to_string(), self.media.quality_text(), hint].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
    }
}

#[derive(Default)]
pub struct RefreshDialog {
    pub id: u64,
    pub typed: String,
    pub checking: Option<(u64, NewAddress)>,
    pub mismatch: Option<(NewAddress, String)>,
    pub error: Option<String>,
    pub(crate) lookup: Option<Job<Vec<NewAddress>>>,
    pub choices: Vec<NewAddress>,
    pub selected: usize,
    pub restart: bool,
    pub queue_after: Option<u32>,
    pub schedule_after: Option<super::schedule::Schedule>,
}

impl RefreshDialog {
    pub fn busy(&self) -> bool {
        self.checking.is_some() || self.mismatch.is_some() || self.lookup.is_some()
    }
    pub fn poll(&mut self) {
        if let Some(result) = self.lookup.as_ref().and_then(Job::poll) {
            self.lookup = None;
            match result {
                Ok(choices) if !choices.is_empty() => {
                    self.choices = choices;
                    self.selected = 0;
                }
                Ok(_) => self.error = Some("No compatible format found. Capture this video again in your browser.".into()),
                Err(e) => self.error = Some(e),
            }
        }
    }
}

pub fn refreshable(item: &DownloadItem) -> bool {
    matches!(item.kind, DownloadKind::Http | DownloadKind::Hls | DownloadKind::Youtube)
        && (item.status.can_start() || item.status.transferring())
}

pub fn recommend_refresh(item: &DownloadItem) -> bool {
    item.status == super::state::DownloadStatus::Failed && refreshable(item)
        && item.error_message.as_deref().is_some_and(looks_expired)
}

pub fn page_for(item: &DownloadItem) -> Option<String> {
    if let Some(icon) = http::flaticon_icon(&item.url) {
        // Older captures can have a 403 and only the generated URL. Reopen
        // the matching icon page when known, never a different icon or token.
        return icon.page.or_else(|| {
            [item.referer.as_deref(), Some(&item.media.page)]
                .into_iter()
                .flatten()
                .filter_map(http::flaticon_icon)
                .find_map(|source| source.page.filter(|_| source.id == icon.id))
        });
    }
    item.youtube
        .as_ref()
        .map(YoutubeSpec::watch_url)
        .or_else(|| video::web_url(&item.media.page).map(Into::into))
        .or_else(|| video::web_url(item.referer.as_deref()?).map(Into::into))
        .or_else(|| item.master_url.as_deref().and_then(video::web_url).map(Into::into))
        .or_else(|| {
            // Old failed downloads may contain only the interactive file page.
            // Never open an arbitrary direct link again as a recovery page.
            if !http::torupload_page(&item.url) {
                return None;
            }
            let mut page = video::web_url(&item.url)?;
            page.set_fragment(None);
            page.set_query(None);
            Some(page.into())
        })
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

pub(crate) fn browser_error(error: &str) -> bool {
    [http::WEBPAGE_HELP, http::TORUPLOAD_HELP, http::FLATICON_HELP].into_iter().any(|help| error.contains(help))
}

/// Browser sessions can fix an expired direct link. Manifests and
/// YouTube have separate, format-aware recovery flows.
pub(crate) fn browser_file(item: &DownloadItem) -> bool {
    item.kind == DownloadKind::Http && item.error_message.as_deref().is_some_and(|error| {
        let lower = error.to_ascii_lowercase();
        browser_error(error) || ["http 401", "http 403", "http 410", "forbidden"].iter().any(|s| lower.contains(s))
    })
}

pub fn looks_expired(error: &str) -> bool {
    if browser_error(error) {
        return true;
    }
    let e = error.to_lowercase();
    [
        "http 401", "http 403", "http 404", "http 410", "expired", "forbidden", "gone", "no recorded stream",
        "saved parts do not match", "saved parts could not be confirmed",
    ].iter().any(|k| e.contains(k))
}

fn file_verdict(item: &DownloadItem, address: &NewAddress, probe: &ProbeInfo) -> RefreshVerdict {
    let verdict = refresh_verdict(item.total_size, probe.total_size);
    if verdict != RefreshVerdict::Continue || item.downloaded_bytes == 0 {
        return verdict;
    }
    let state = ResumeManager::new(&item.save_path).with_session(item.private_session.clone()).load_state();
    let same = video::identity(&item.url).is_some_and(|id| video::identity(&address.url).as_deref() == Some(&id));
    let Some(state) = state else {
        return RefreshVerdict::AskFirst("The partial file has no valid resume information.".into());
    };
    if !probe.resumable || !state.matches_remote(probe.total_size, probe.etag.as_deref(), probe.last_modified.as_deref(), false) {
        return RefreshVerdict::AskFirst("The file version changed or the server no longer supports resuming.".into());
    }
    let strong =
        state.etag.as_deref().is_some_and(|tag| !tag.trim().is_empty() && !tag.starts_with("W/") && Some(tag) == probe.etag.as_deref());
    if !strong && (!same || state.etag.is_some() && probe.etag.is_none()) {
        return RefreshVerdict::AskFirst("The server could not confirm that this link points to the original file.".into());
    }
    RefreshVerdict::Continue
}

fn renew_audio(old: &YoutubeSpec, new: &mut YoutubeSpec) -> bool {
    if new.audio == old.audio {
        return false;
    }
    if let Some(index) =
        new.audio_tracks.iter().position(|track| track.m4a.as_ref() == Some(&old.audio) || track.opus.as_ref() == Some(&old.audio))
    {
        return new.use_audio_track(index);
    }
    false
}

fn stream_verdict(item: &DownloadItem, address: &mut NewAddress) -> RefreshVerdict {
    if let (Some(old), Some(new)) = (&item.youtube, &mut address.youtube) {
        if renew_audio(old, new) {
            address.media.estimate = None;
        }
        address.media.read_youtube(new);
        if old.video != new.video || old.audio != new.audio {
            return RefreshVerdict::AskFirst(
                "The format or audio track has changed. Capture the original quality and language to keep your progress.".into(),
            );
        }
    } else {
        let current = &item.media;
        let next = &address.media;
        if !address.same_source(item)
            || (!next.is_empty() && current.audio_only != next.audio_only)
            || (current.height > 0 && next.height > 0 && current.height != next.height)
            || (!current.format_id.is_empty() && !next.format_id.is_empty() && current.format_id != next.format_id)
        {
            return RefreshVerdict::AskFirst("The source or quality differs from your original selection.".into());
        }
    }
    RefreshVerdict::Continue
}

fn choices_for(videos: Vec<video::discover::Video>, media: &Media, original: &str, hls: bool) -> Vec<NewAddress> {
    let mut choices = Vec::new();
    for v in videos {
        if !v.info.source_id.is_empty() && !media.source_id.is_empty() && media.source_id != v.info.source_id {
            continue;
        }
        for (i, c) in v.variants.iter().enumerate() {
            if c.stream != hls || c.audio_only != media.audio_only {
                continue;
            }
            let next = v.metadata(i);
            choices.push(NewAddress {
                url: c.url.clone(),
                audio_url: c.audio.clone(),
                master_url: c.master.clone(),
                stream: hls,
                referer: (next.page != c.url).then(|| next.page.clone()),
                media: next,
                ..Default::default()
            });
        }
    }
    let old_key = video::identity(original);
    choices.sort_by_key(|a| {
        let format = !media.format_id.is_empty() && media.format_id == a.media.format_id;
        let same = old_key.is_some() && video::identity(&a.url) == old_key;
        (!same, !format, media.height.abs_diff(a.media.height), media.title != a.media.title)
    });
    choices
}

mod automatic;
pub(super) use automatic::{auto_page, expired_error, expiring, expiry, renew};

impl KlippoApp {
    pub fn open_refresh_dialog(&mut self, id: u64) {
        let Some(item) = self.item(id).filter(|i| refreshable(i)) else {
            return;
        };
        if item.status.transferring() {
            self.pause_download(id);
        }
        self.refresh = Some(RefreshDialog { id, ..Default::default() });
    }

    pub fn lookup_video(&mut self, page: String, ctx: &egui::Context) {
        let Some(id) = self.refresh.as_ref().map(|r| r.id) else {
            return;
        };
        let Some(item) = self.item(id) else {
            return;
        };
        let media = item.media.clone();
        let original = item.url.clone();
        let hls = item.kind == DownloadKind::Hls;
        let prefs = self.settings.inspection_preferences(&self.settings.video.for_page(&page));
        let options = self.page_request_options(&page);
        let Some(r) = self.refresh.as_mut() else {
            return;
        };
        r.error = None;
        r.choices.clear();
        r.lookup = Some(Job::start(ctx, "renew", move |_| async move {
            let videos = video::discover::inspect(&page, &options, &prefs, false).await?;
            Ok(choices_for(videos, &media, &original, hls))
        }));
    }

    pub(crate) fn refresh_take_message(&mut self, msg: &IpcMessage) -> bool {
        if !msg.from_browser || msg.url.trim().is_empty() || !msg.batch_urls.is_empty() || msg.adopt_path.is_some() {
            return false;
        }
        let Some(r) = self.refresh.as_ref().filter(|r| !r.busy()) else {
            return false;
        };
        let Some(item) = self.item(r.id).filter(|i| i.private == msg.private) else {
            return false;
        };
        let address = NewAddress::from_message(msg);
        if !address.same_source(item) {
            return false;
        }
        self.refresh_check(address);
        true
    }

    pub fn refresh_check(&mut self, mut address: NewAddress) {
        let Some(id) = self.refresh.as_ref().map(|r| r.id) else {
            return;
        };
        let Some(mut item) = self.item(id).cloned().filter(refreshable) else {
            self.refresh = None;
            return;
        };
        if video::web_url(&address.url).is_none() || !address.compatible_kind(&item) {
            if let Some(r) = self.refresh.as_mut() {
                r.error = Some("Use a matching video or file link without a username or password.".into());
            }
            return;
        }
        if item.kind != DownloadKind::Http {
            let verdict = stream_verdict(&item, &mut address);
            self.offer_refresh(address, verdict);
            return;
        }
        apply_address(&mut item, &address);
        if !item.replayable_request() {
            // Probing would spend this replacement. Do not reuse partial
            // bytes from another address without file identity checks.
            let reason = "Klippo cannot check this link without using it. It may work only once.".to_owned();
            self.offer_refresh(address, RefreshVerdict::AskFirst(reason));
            return;
        }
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

    fn offer_refresh(&mut self, address: NewAddress, verdict: RefreshVerdict) {
        let Some(r) = self.refresh.as_mut() else {
            return;
        };
        if r.restart {
            r.mismatch = Some((address, "Starting over will discard the partial download.".into()));
        } else if let RefreshVerdict::AskFirst(text) = verdict {
            r.mismatch = Some((address, text));
        } else {
            self.refresh_apply(address, false);
        }
    }

    pub(crate) fn take_refresh_probe(&mut self, probe_id: u64, result: &Result<Box<ProbeInfo>, String>) -> bool {
        let Some(r) = self.refresh.as_mut() else {
            return false;
        };
        if r.checking.as_ref().is_none_or(|(id, _)| *id != probe_id) {
            return false;
        }
        let (_, address) = r.checking.take().unwrap();
        let id = r.id;
        match result {
            Err(e) => r.error = Some(format!("The new address did not work. {e}")),
            Ok(info)
                if info
                    .content_type
                    .as_ref()
                    .is_some_and(|t| t.to_ascii_lowercase().contains("html") || video::discover::manifest_type(t)) =>
            {
                r.error = Some("This address returned a web page or a playlist. Choose a direct file link.".into());
            }
            Ok(info) => {
                if let Some(item) = self.item(id) {
                    let verdict = file_verdict(item, &address, info);
                    self.offer_refresh(address, verdict);
                }
            }
        }
        true
    }

    pub fn refresh_apply(&mut self, address: NewAddress, fresh: bool) {
        let Some(refresh) = self.refresh.take() else {
            return;
        };
        let id = refresh.id;
        let Some(item) = self.item_mut(id).filter(|i| i.status.can_start()) else {
            return;
        };
        if !address.compatible_kind(item) {
            return;
        }
        apply_address(item, &address);
        if fresh {
            item.server_version = None;
            item.total_size = address.media.estimate;
        }
        if let Some(schedule) = refresh.schedule_after.or(item.schedule).filter(|_| refresh.queue_after.is_none()) {
            item.restart_requested |= fresh;
            if fresh {
                item.segments.clear();
                item.downloaded_bytes = 0;
            }
            item.schedule_start(Some(schedule));
            self.save_downloads();
            self.set_status("Updated the scheduled download link.");
            return;
        }
        if let Some(queue) = refresh.queue_after {
            item.schedule = None;
            item.restart_requested = fresh;
            if fresh {
                item.segments.clear();
                item.downloaded_bytes = 0;
            }
            item.status = crate::gui::state::DownloadStatus::Queued;
            item.queue = Some(queue);
            self.queue_skip.remove(&id);
            self.save_downloads();
            self.set_status("Updated the link in the queue.");
            return;
        }
        self.save_downloads();
        if fresh {
            self.redownload(id);
        } else {
            self.resume_download(id);
        }
        self.set_status("Using the refreshed link.");
    }
}

pub(crate) fn apply_address(item: &mut DownloadItem, address: &NewAddress) {
    let same_origin = video::web_url(&item.url).zip(video::web_url(&address.url)).is_some_and(|(a, b)| a.origin() == b.origin());
    // Never forward an old site's cookies, login or form to a new origin.
    if !same_origin {
        item.cookies = None;
        item.username = None;
        item.password = None;
        item.referer = None;
        item.browser_proxy = None;
        item.user_agent = None;
    }
    item.url = address.url.clone();
    if address.referer.is_some() {
        item.referer = address.referer.clone();
    }
    if address.captured || address.cookies.is_some() {
        item.cookies = address.cookies.clone();
    }
    if address.user_agent.is_some() {
        item.user_agent = address.user_agent.clone();
    }
    // A typed replacement is a GET even if it points to the same site.
    item.post_data = address.post_data.clone();
    item.post_type = address.post_type.clone();
    if address.browser_proxy.is_some() {
        item.browser_proxy = address.browser_proxy.clone();
    }
    if !address.media.is_empty() {
        let mut next = address.media.clone();
        next.captions.clear();
        if next.title.is_empty() {
            next.title.clone_from(&item.media.title);
        }
        if next.page.is_empty() {
            next.page.clone_from(&item.media.page);
        }
        if next.channel.is_empty() {
            next.channel.clone_from(&item.media.channel);
        }
        if item.media.playlist_position.is_some() {
            next.playlist_position = item.media.playlist_position;
        }
        if !item.media.playlist.is_empty() {
            next.playlist.clone_from(&item.media.playlist);
        }
        if next.poster.is_empty() {
            next.poster.clone_from(&item.media.poster);
        }
        if next.height == 0 {
            next.height = item.media.height;
        }
        if next.audio_language.is_empty() {
            next.audio_language.clone_from(&item.media.audio_language);
        }
        next.normalize();
        // The signed URLs can change without changing the requested clips.
        if item.media.selected_chapters() > 0 {
            next.chapters.clone_from(&item.media.chapters);
            next.audio_only = item.media.audio_only;
        }
        item.media = next;
    }
    if let Some(yt) = &address.youtube {
        item.youtube = Some(yt.clone());
        item.media.read_youtube(yt);
        item.total_size = item.media.estimate;
        if let Some(chosen) = &mut item.subtitles {
            *chosen =
                chosen.iter().filter_map(|old| yt.captions.iter().find(|t| t.lang == old.lang && t.name == old.name).cloned()).collect();
        }
    } else if address.stream || !address.media.captions.is_empty() {
        item.master_url = address.master_url.clone();
        item.audio_url = address.audio_url.clone();
        // Old caption URLs often carry the same expired token. Resolve the
        // refreshed playlist's language preferences at transfer time.
        if !address.media.captions.is_empty() {
            if let Some(chosen) = &mut item.subtitles {
                *chosen = chosen.iter().filter_map(|old| address.media.captions.iter()
                    .find(|t| t.lang == old.lang && t.auto == old.auto && t.forced == old.forced).cloned()).collect();
            }
        } else if item.subtitles.as_ref().is_some_and(|s| !s.is_empty()) {
            item.subtitles = None;
        }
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
        assert!(looks_expired(crate::core::http::WEBPAGE_HELP));
        assert!(looks_expired(crate::core::http::TORUPLOAD_HELP));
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
        // Credentials stay on the original host.
        apply_address(&mut item, &NewAddress::typed("https://mirror.example.org/movie.mp4"));
        assert_eq!(item.cookies, None);
        assert_eq!(item.referer, None);
    }

    fn partial() -> DownloadItem {
        serde_json::from_value(serde_json::json!({
            "id":1,"url":"https://cdn.example.com/old.mp4?sig=secret","filename":"movie.mp4","save_path":"C:/d/movie.mp4",
            "category":"Video","total_size":1000,"downloaded_bytes":500,"status":"Failed","speed_bps":0.,
            "eta_seconds":null,"date_added":"","resumable":true,"connections":4,"segments":[]
        }))
        .unwrap()
    }

    #[test]
    fn browser_recovery_guides_direct_denials_and_discards_stale_forms() {
        let mut item = partial();
        for code in [401, 403, 410] {
            item.error_message = Some(format!("Server returned HTTP {code}"));
            assert!(browser_file(&item));
        }
        item.kind = DownloadKind::Hls;
        assert!(!browser_file(&item));
        item.kind = DownloadKind::Http;
        item.error_message = Some("Server returned HTTP 503".into());
        assert!(!browser_file(&item));
        item.post_data = Some("b2xk".into());
        item.post_type = Some("application/x-www-form-urlencoded".into());
        assert!(!item.replayable_request());
        apply_address(&mut item, &NewAddress::typed("https://cdn.example.com/fresh.mp4"));
        assert!(item.replayable_request());
        assert!(item.post_type.is_none());
    }

    #[test]
    fn flaticon_recovery_only_opens_a_matching_public_icon_page() {
        let mut item = partial();
        let page = "https://www.flaticon.com/free-animated-icon/clock_12345678";
        item.url = "https://www.flaticon.com/download/icon/12345678?token=secret".into();
        item.error_message = Some("Server returned HTTP 403 Forbidden".into());
        assert!(recommend_refresh(&item));
        assert_eq!(page_for(&item), None);
        item.referer = Some("https://www.flaticon.com/free-icon/camera_654321".into());
        assert_eq!(page_for(&item), None);
        item.referer = Some(format!("{page}?origin=search#private"));
        assert_eq!(page_for(&item).as_deref(), Some(page));
        assert!(auto_page(&item).is_none());
        item.url = format!("{page}?term=private");
        item.error_message = Some(http::FLATICON_HELP.into());
        assert!(recommend_refresh(&item));
        assert_eq!(page_for(&item).as_deref(), Some(page));
    }

    #[test]
    fn recovery_distinguishes_network_failures_from_expired_and_interactive_links() {
        let mut item = partial();
        item.error_message = Some("Connection reset".into());
        assert!(!recommend_refresh(&item));
        assert!(page_for(&item).is_none());
        item.error_message = Some("HTTP 403 Forbidden".into());
        assert!(recommend_refresh(&item));
        assert!(page_for(&item).is_none());
        item.url = "https://torupload.com/filedl/sample?temporary=1#private".into();
        item.error_message = Some(crate::core::http::TORUPLOAD_HELP.into());
        assert!(recommend_refresh(&item));
        assert_eq!(page_for(&item).as_deref(), Some("https://torupload.com/filedl/sample"));
        item.status = super::super::state::DownloadStatus::Completed;
        assert!(!recommend_refresh(&item));
    }

    #[test]
    fn refresh_matches_identity_and_checks_remote_version_before_reusing_bytes() {
        let mut item = partial();
        let dir = tempfile::tempdir().unwrap();
        item.save_path = dir.path().join("movie.mp4");
        let next = NewAddress::typed("https://cdn.example.com/old.mp4?sig=new");
        let other = NewAddress::typed("https://cdn.example.com/unrelated.mp4");
        assert!(next.same_source(&item));
        assert!(!other.same_source(&item));
        let mut probe = ProbeInfo {
            url: next.url.clone(),
            filename: item.filename.clone(),
            total_size: Some(1000),
            resumable: true,
            content_type: None,
            etag: Some("version".into()),
            last_modified: None,
        };
        ResumeManager::new(&item.save_path).save_state(&item.url, Some(1000), Some("version"), None, &[]).unwrap();
        assert_eq!(file_verdict(&item, &next, &probe), RefreshVerdict::Continue);
        probe.etag = Some("other version".into());
        assert!(matches!(file_verdict(&item, &next, &probe), RefreshVerdict::AskFirst(_)));
        probe.etag = None;
        assert!(matches!(file_verdict(&item, &other, &probe), RefreshVerdict::AskFirst(_)));
    }

    #[test]
    fn chapter_refresh_keeps_the_requested_ranges_when_the_new_address_has_no_markers() {
        use crate::core::video::chapters::Chapter;
        let mut item = partial();
        item.media.chapters = vec![Chapter { title: "Chosen".into(), start_ms: 2500, end_ms: 4100, selected: true }];
        let mut next = NewAddress { url: item.url.clone(), ..Default::default() };
        next.media.title = "Updated title".into();
        apply_address(&mut item, &next);
        assert_eq!(item.media.selected_chapters(), 1);
        assert_eq!(item.media.chapters[0].start_ms, 2500);
        assert_eq!(item.media.title, "Updated title");
    }

    #[test]
    fn fresh_youtube_session_keeps_selected_language_and_refreshes_caption_links() {
        use crate::core::{tracks::Track, youtube::YoutubeAudioTrack, YoutubeFormat};
        let audio = YoutubeFormat { itag: 140, xtags: "es".into(), ..Default::default() };
        let old = YoutubeSpec { video_id: "abcdefghijk".into(), audio: audio.clone(), ..Default::default() };
        let mut item = partial();
        item.kind = DownloadKind::Youtube;
        item.youtube = Some(old.clone());
        item.subtitles = Some(vec![Track { lang: "en".into(), url: "expired".into(), ..Default::default() }]);
        let new = YoutubeSpec {
            audio: YoutubeFormat { itag: 140, xtags: "original".into(), ..Default::default() },
            audio_tracks: vec![YoutubeAudioTrack { m4a: Some(audio.clone()), download_estimate: Some(2_000_000), ..Default::default() }],
            captions: vec![Track { lang: "en".into(), url: "fresh".into(), ..Default::default() }],
            sabr_url: "https://example.com/fresh".into(),
            ..old
        };
        let mut next = NewAddress { youtube: Some(new), url: "https://www.youtube.com/watch?v=abcdefghijk".into(), ..Default::default() };
        next.media.estimate = Some(1_000_000);
        assert!(next.same_source(&item));
        assert_eq!(stream_verdict(&item, &mut next), RefreshVerdict::Continue);
        apply_address(&mut item, &next);
        assert_eq!(item.youtube.as_ref().unwrap().audio, audio);
        assert_eq!(item.total_size, Some(2_000_000));
        assert_eq!(item.media.estimate, item.total_size);
        assert_eq!(item.subtitles.as_ref().unwrap()[0].url, "fresh");
        next.youtube.as_mut().unwrap().video_id = "other".into();
        assert!(!next.same_source(&item));
    }
}
