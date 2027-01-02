//! Audio language and subtitles of a video in "Download File Info": Klippo
//! reads what the stream offers (HLS and DASH; the extension sends YouTube's),
//! selects by the languages in Options > Downloads, and the user can change
//! the choice before the download starts.

use std::time::Duration;

use crate::core::tracks::{self, StreamTracks};
use crate::core::youtube::YoutubeSpec;
use crate::gui::state::{AddDialog, AppSettings, DownloadKind, KlippoApp, NewDownload, ProbeState};

/// The stream's choices in the dialog.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum TracksState {
    #[default]
    Idle,
    /// Klippo reads the stream.
    Pending { probe_id: u64 },
    Done(StreamTracks),
    /// The choices could not be read (the download itself still works).
    Failed(String),
}

impl AppSettings {
    /// The audio languages to choose first.
    pub fn audio_langs(&self) -> Vec<String> {
        tracks::parse_languages(&self.audio_languages)
    }

    pub(crate) fn audio_for(&self, page: &str, fallback: &str) -> Vec<String> {
        let source = if page.is_empty() { fallback } else { page };
        self.video.for_page(source).audio(&self.audio_langs())
    }

    /// The subtitle languages to download (None: subtitles are off; empty: all).
    pub fn subtitle_langs(&self) -> Option<Vec<String>> {
        self.subtitles_enabled.then(|| tracks::parse_languages(&self.subtitle_languages))
    }

    /// Apply the same language preference to interactive and queued downloads.
    pub fn prepare_youtube(&self, spec: &mut YoutubeSpec, media: &mut crate::core::video::Media) {
        let langs = self.audio_for(&media.page, &spec.watch_url());
        if !langs.is_empty() && spec.audio_tracks.len() > 1 {
            let (indices, available): (Vec<_>, Vec<_>) = spec.audio_tracks.iter().enumerate()
                .filter(|(i, _)| spec.audio_format(*i).is_some())
                .map(|(i, t)| (i, t.as_track())).unzip();
            if let Some(i) = tracks::choose_audio(&available, &langs).and_then(|t| available.iter().position(|x| x == t)) {
                let index = indices[i];
                if Some(index) != spec.audio_track_index() && spec.use_audio_track(index) {
                    // The browser's aggregate covered a different language.
                    media.estimate = None;
                }
            }
        }
        media.read_youtube(spec);
    }
}

/// `url` with `key=value` in its fragment (`#height=720&audio=es`).
fn with_fragment_value(url: &str, key: &str, value: &str) -> String {
    let (base, fragment) = url.split_once('#').unwrap_or((url, ""));
    let mut pairs: Vec<String> = fragment.split('&').filter(|p| !p.is_empty() && !p.starts_with(&format!("{}=", key))).map(str::to_string).collect();
    if !value.is_empty() { pairs.push(format!("{}={}", key, value)); }
    if pairs.is_empty() { base.to_owned() } else { format!("{}#{}", base, pairs.join("&")) }
}

fn browser_audio(add: &AddDialog, found: &StreamTracks, languages: &[String]) -> Option<usize> {
    match crate::core::hls::pinned_audio(&add.url) {
        Some("embedded") => found.audio.iter().position(|t| t.url.is_empty()),
        Some("selected") => found.audio.iter().position(|t| Some(&t.url) == add.audio_url.as_ref()),
        _ if languages.is_empty() => found.audio.iter().position(|t| Some(&t.url) == add.audio_url.as_ref()),
        _ => None,
    }
}

impl KlippoApp {
    /// Reads the audio and subtitle choices of an HLS or DASH stream in the dialog.
    pub fn tick_add_tracks(&mut self) {
        if !self.add.open || self.inspector.is_some() || self.add.kind != DownloadKind::Hls
            || self.add.youtube.is_some() || self.add.tracks != TracksState::Idle {
            return;
        }
        let url = self.add.url.trim().to_string();
        if url::Url::parse(&url).map(|u| !matches!(u.scheme(), "http" | "https")).unwrap_or(true) {
            return;
        }
        // A typed address waits until typing pauses.
        if self.add.url_changed_at.is_some_and(|t| t.elapsed() < Duration::from_millis(600)) {
            return;
        }
        self.probe_seq += 1;
        let probe_id = self.probe_seq;
        let options = self.request_options_for(&url, None);
        let languages = self.settings.audio_for(&self.add.media.page, &url);
        self.bridge.probe_tracks(probe_id, url, self.add.master_url.clone(), languages, options);
        self.add.tracks = TracksState::Pending { probe_id };
    }

    /// Takes the stream's choices; an answer for an older address is dropped.
    pub(crate) fn apply_tracks_result(&mut self, probe_id: u64, result: Result<StreamTracks, String>) {
        if self.add.tracks != (TracksState::Pending { probe_id }) {
            return;
        }
        match result {
            Ok(found) => self.show_tracks(found),
            Err(_) if !self.add.media.captions.is_empty() => self.show_tracks(StreamTracks::default()),
            Err(e) => self.add.tracks = TracksState::Failed(e),
        }
    }

    /// Honor a manual browser selection before applying language preferences.
    pub(crate) fn show_tracks(&mut self, mut found: StreamTracks) {
        for track in &self.add.media.captions {
            if !found.subtitles.iter().any(|s| s.url == track.url || (s.lang == track.lang && s.auto == track.auto && s.forced == track.forced)) {
                found.subtitles.push(track.clone());
            }
        }
        if found.live && self.add.kind == DownloadKind::Hls {
            self.add.media.live = true;
            self.add.media.chapters.clear();
            self.add.media.estimate = None;
            self.add.media.duration = 0;
        }
        let langs = self.settings.audio_for(&self.add.media.page, &self.add.url);
        let from_browser = browser_audio(&self.add, &found, &langs);
        self.add.audio_choice = found.selected_audio.or(from_browser)
            .or_else(|| tracks::choose_audio(&found.audio, &langs).and_then(|t| found.audio.iter().position(|x| x == t)))
            .unwrap_or(0);
        if let Some(track) = found.audio.get(self.add.audio_choice).filter(|track| !track.lang.is_empty()) {
            self.add.media.audio_language = crate::core::video::clean_text(&track.lang, 48);
        }
        let picked = self.settings.subtitle_langs().map(|w| tracks::choose_subtitles(&found.subtitles, &w)).unwrap_or_default();
        self.add.subtitle_choice = found.subtitles.iter().map(|t| picked.contains(t)).collect();
        self.add.tracks = TracksState::Done(found);
    }

    /// The YouTube video's choices, which the extension sent with it.
    pub(crate) fn show_youtube_tracks(&mut self) {
        let Some(spec) = self.add.youtube.as_ref() else { return };
        let found = StreamTracks {
            audio: spec.audio_tracks.iter().map(|t| t.as_track()).collect(),
            subtitles: spec.captions.clone(),
            selected_audio: spec.audio_track_index(),
            ..Default::default()
        };
        if found.audio.len() > 1 || !found.subtitles.is_empty() {
            self.show_tracks(found);
        }
    }
}

impl AddDialog {
    fn selected_audio(&self) -> Option<&tracks::Track> {
        match &self.tracks {
            TracksState::Done(found) if found.audio.len() > 1 => found.audio.get(self.audio_choice),
            _ => None,
        }
    }

    /// A single size for the dialog, disk budget and queued download. An aggregate
    /// from the browser is valid only while its original audio stays selected.
    pub(crate) fn download_size(&self) -> Option<u64> {
        if self.media.live {
            return None;
        }
        let selected = self.selected_audio();
        if let Some(yt) = &self.youtube {
            if selected.is_some() && yt.audio_format(self.audio_choice).is_some()
                && yt.audio_track_index() != Some(self.audio_choice) {
                return yt.estimated_size_for(self.audio_choice);
            }
            return yt.estimated_size().or(self.media.estimate);
        }
        if self.kind == DownloadKind::Hls {
            if let Some(track) = selected {
                if track.url.is_empty() && self.audio_url.is_none() {
                    return self.media.estimate;
                }
                if !track.url.contains("://") || self.audio_url.as_deref() != Some(&track.url) {
                    return track.download_estimate;
                }
            }
            // A playlist's Content-Length describes the manifest itself.
            return self.media.estimate;
        }
        match &self.probe {
            ProbeState::Done(info) => info.total_size.or(self.media.estimate),
            _ => self.media.estimate.or_else(|| self.browser_size.filter(|_| self.kind == DownloadKind::Http && self.from_browser)),
        }
    }

    /// Puts the dialog's choice into the new download.
    pub(crate) fn apply_track_choices(&self, new: &mut NewDownload) {
        new.total_size = self.download_size();
        let include_subtitles = !self.media.live && self.media.selected_chapters() == 0;
        if !include_subtitles {
            new.subtitles = Some(Vec::new());
        }
        if matches!(new.kind, DownloadKind::Youtube | DownloadKind::Hls) {
            new.media.estimate = new.total_size;
        }
        if new.media.live {
            new.media.duration = 0;
            new.media.chapters.clear();
        }
        let TracksState::Done(found) = &self.tracks else { return };
        if let Some(track) = self.selected_audio() {
            new.media.audio_language = crate::core::video::clean_text(&track.lang, 48);
            match new.kind {
                DownloadKind::Youtube => {
                    if let Some(spec) = new.youtube.as_mut() {
                        spec.use_audio_track(self.audio_choice);
                        new.media.read_youtube(spec);
                    }
                }
                // An empty HLS track URL explicitly keeps the in-band audio.
                DownloadKind::Hls if track.url.is_empty() => {
                    new.audio_url = None;
                    new.url = with_fragment_value(&new.url, "klippo-audio", "embedded");
                }
                // HLS: the audio playlist; DASH: the language in the address.
                _ if track.url.contains("://") => {
                    new.url = with_fragment_value(&new.url, "klippo-audio", "");
                    new.audio_url = Some(track.url.clone());
                }
                _ => new.url = with_fragment_value(&new.url, "audio", &track.url),
            }
        }
        // Some (also an empty list): the user chose, so the settings do not change the choice later.
        if include_subtitles {
            new.subtitles = Some(found.subtitles.iter().zip(&self.subtitle_choice).filter(|(_, on)| **on).map(|(t, _)| t.clone()).collect());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queued(add: &AddDialog) -> NewDownload {
        let mut new = NewDownload {
            kind: add.kind, media: add.media.clone(), url: add.url.clone(),
            youtube: add.youtube.clone(), audio_url: add.audio_url.clone(), ..Default::default()
        };
        add.apply_track_choices(&mut new);
        assert_eq!(new.total_size, add.download_size());
        assert_eq!(new.media.estimate, new.total_size);
        new
    }

    #[test]
    fn youtube_chapter_selection_keeps_the_chosen_audio_and_suppresses_full_length_subtitles() {
        use crate::core::video::chapters::Chapter;
        use crate::core::youtube::{YoutubeAudioTrack, YoutubeFormat};
        let audio = |lang: &str| YoutubeFormat { itag: 140, xtags: lang.into(), size: Some(1000), ..Default::default() };
        let spec = YoutubeSpec {
            audio: audio("en"),
            audio_tracks: vec![
                YoutubeAudioTrack { lang: "en".into(), m4a: Some(audio("en")), ..Default::default() },
                YoutubeAudioTrack { lang: "es".into(), m4a: Some(audio("es")), ..Default::default() },
            ],
            ..Default::default()
        };
        let tracks = TracksState::Done(StreamTracks {
            audio: spec.audio_tracks.iter().map(|t| t.as_track()).collect(),
            subtitles: vec![tracks::Track { lang: "en".into(), ..Default::default() }],
            ..Default::default()
        });
        let mut add = AddDialog {
            kind: DownloadKind::Youtube,
            tracks,
            youtube: Some(spec),
            audio_choice: 1,
            subtitle_choice: vec![true],
            ..Default::default()
        };
        add.media.chapters = vec![Chapter { title: "Song".into(), start_ms: 1000, end_ms: 2500, selected: true }];
        let job = queued(&add);
        assert_eq!(job.media.audio_language, "es");
        assert_eq!(job.youtube.unwrap().audio.xtags, "es");
        assert!(job.media.audio_only && job.media.chapter_plan("").is_some());
        assert_eq!(job.subtitles, Some(Vec::new()));
        add.media.chapters[0].selected = false;
        assert_eq!(queued(&add).subtitles.unwrap().len(), 1);
    }

    #[test]
    fn youtube_language_changes_the_preview_disk_budget_and_queue_together() {
        use crate::core::youtube::{YoutubeAudioTrack, YoutubeFormat};
        const MIB: u64 = 1 << 20;
        let audio = |lang: &str, size| YoutubeFormat { itag: 140, xtags: lang.into(), size, ..Default::default() };
        let spec = YoutubeSpec {
            video: Some(YoutubeFormat { size: Some(10 * MIB), mime: "video/mp4".into(), ..Default::default() }),
            audio: audio("en", Some(MIB)),
            audio_tracks: vec![
                YoutubeAudioTrack { lang: "en".into(), default: true, m4a: Some(audio("en", Some(MIB))), ..Default::default() },
                YoutubeAudioTrack { lang: "es".into(), m4a: Some(audio("es", Some(2 * MIB))), ..Default::default() },
                YoutubeAudioTrack { lang: "de".into(), m4a: Some(audio("de", None)), download_estimate: Some(13 * MIB), ..Default::default() },
                YoutubeAudioTrack { lang: "fr".into(), m4a: Some(audio("fr", None)), ..Default::default() },
            ],
            ..Default::default()
        };
        let tracks = TracksState::Done(StreamTracks {
            audio: spec.audio_tracks.iter().map(|t| t.as_track()).collect(), ..Default::default()
        });
        let mut add = AddDialog { kind: DownloadKind::Youtube, tracks, youtube: Some(spec), ..Default::default() };
        add.media.estimate = Some(11 * MIB);
        for (index, expected, lang) in [(0, Some(11), "en"), (1, Some(12), "es"), (2, Some(13), "de"), (3, None, "fr"), (0, Some(11), "en")] {
            add.audio_choice = index;
            assert_eq!(add.download_size(), expected.map(|mib| mib * MIB));
            let chosen = queued(&add).youtube.unwrap();
            assert_eq!(chosen.audio.xtags, lang);
            if index >= 2 {
                assert_eq!(chosen.total_size(), None, "transfer lengths must stay exact");
            }
        }
        let mut spec = add.youtube.unwrap();
        let settings = AppSettings { audio_languages: "fr".into(), ..Default::default() };
        settings.prepare_youtube(&mut spec, &mut add.media);
        assert_eq!(spec.audio.xtags, "fr");
        assert_eq!(add.media.estimate, None, "an old aggregate must not survive a settings override");
    }

    #[test]
    fn dash_dialog_size_matches_the_download_language_and_height() {
        let url = "https://example.org/movie.mpd#height=720";
        let xml = r#"<MPD mediaPresentationDuration="PT60S"><Period>
          <AdaptationSet mimeType="video/mp4"><Representation height="720" bandwidth="800000"/></AdaptationSet>
          <AdaptationSet mimeType="audio/mp4" lang="fr"><Role value="alternate"/><Representation bandwidth="256000"/></AdaptationSet>
          <AdaptationSet mimeType="audio/mp4" lang="en"><Role value="main"/><Representation bandwidth="64000"/></AdaptationSet>
        </Period></MPD>"#;
        let mpd = crate::core::dash::parse(xml, &url::Url::parse(url).unwrap()).unwrap();
        let found = mpd.tracks(Some(720));
        let mut add = AddDialog {
            kind: DownloadKind::Hls, url: url.into(), audio_choice: found.selected_audio.unwrap(),
            tracks: TracksState::Done(found), ..Default::default()
        };
        add.media.estimate = Some(7_920_000);
        assert_eq!(add.download_size(), Some(6_480_000));
        assert_eq!(queued(&add).url, format!("{url}&audio=en"));
        add.audio_choice = 0;
        assert_eq!(add.download_size(), Some(7_920_000));
        assert_eq!(queued(&add).url, format!("{url}&audio=fr"));
    }

    #[test]
    fn playlist_length_never_replaces_a_stream_size() {
        let info = crate::gui::manager::ProbeInfo {
            url: "https://example.org/media".into(), filename: "media".into(), total_size: Some(1024),
            content_type: None, resumable: false, etag: None, last_modified: None,
        };
        let mut add = AddDialog { kind: DownloadKind::Hls, probe: ProbeState::Done(info), ..Default::default() };
        assert_eq!(queued(&add).total_size, None);
        add.media.estimate = Some(1_500_000);
        assert_eq!(queued(&add).total_size, Some(1_500_000));
        add.kind = DownloadKind::Http;
        assert_eq!(add.download_size(), Some(1024));
    }

    #[test]
    fn browser_soundtrack_overrides_the_saved_language_only_when_pinned() {
        let found = StreamTracks {
            audio: vec![
                tracks::Track { lang: "en".into(), ..Default::default() },
                tracks::Track { lang: "ta".into(), url: "https://example.org/ta".into(), ..Default::default() },
            ],
            ..Default::default()
        };
        let mut add = AddDialog {
            url: "https://example.org/movie?sig=a%2Bb".into(), audio_url: Some(found.audio[1].url.clone()),
            kind: DownloadKind::Hls, ..Default::default()
        };
        assert_eq!(browser_audio(&add, &found, &["en".into()]), None);
        add.url.push_str("#klippo-audio=selected");
        assert_eq!(browser_audio(&add, &found, &["en".into()]), Some(1));
        add.url = add.url.replace("selected", "embedded");
        assert_eq!(browser_audio(&add, &found, &["ta".into()]), Some(0));
    }

    #[test]
    fn embedded_audio_survives_queueing_and_can_be_changed_back_to_a_dub() {
        let dub = "https://example.org/de.m3u8";
        let url = "https://example.org/v.m3u8?sig=a%2Bb#height=720";
        let found = StreamTracks {
            audio: vec![
                tracks::Track { lang: "en".into(), default: true, ..Default::default() },
                tracks::Track { lang: "de".into(), url: dub.into(), ..Default::default() },
            ],
            ..Default::default()
        };
        let mut add = AddDialog {
            kind: DownloadKind::Hls, url: url.into(), audio_url: Some(dub.into()), audio_choice: 0,
            tracks: TracksState::Done(found), ..Default::default()
        };
        add.media.estimate = Some(800_000);
        let embedded = queued(&add);
        assert_eq!(embedded.audio_url, None);
        assert_eq!(embedded.url, format!("{url}&klippo-audio=embedded"));
        assert_eq!(embedded.total_size, None);
        assert_eq!(embedded.media.audio_language, "en");
        add.audio_choice = 1;
        add.url = embedded.url;
        let chosen = queued(&add);
        assert_eq!(chosen.audio_url.as_deref(), Some(dub));
        assert_eq!(chosen.url, url);
        assert_eq!(chosen.media.audio_language, "de");
    }

    #[test]
    fn hls_audio_change_discards_only_the_previous_renditions_estimate() {
        let en = "https://example.org/en.m3u8";
        let es = "https://example.org/es.m3u8";
        let found = StreamTracks {
            audio: [en, es].map(|url| tracks::Track { url: url.into(), ..Default::default() }).to_vec(),
            ..Default::default()
        };
        let mut add = AddDialog {
            kind: DownloadKind::Hls, audio_url: Some(en.into()), tracks: TracksState::Done(found), ..Default::default()
        };
        add.media.estimate = Some(750_000);
        assert_eq!(queued(&add).total_size, Some(750_000));
        add.audio_choice = 1;
        assert_eq!(add.download_size(), None);
        assert_eq!(queued(&add).audio_url.as_deref(), Some(es));
        add.audio_choice = 0;
        assert_eq!(queued(&add).total_size, Some(750_000));
    }

    #[test]
    fn settings_choose_the_youtube_audio_language() {
        use crate::core::youtube::{YoutubeAudioTrack, YoutubeFormat};
        let f = |xtags: &str| Some(YoutubeFormat { itag: 140, xtags: xtags.into(), mime: "audio/mp4".into(), ..Default::default() });
        let mut spec = YoutubeSpec {
            audio: f("original").unwrap(),
            audio_tracks: vec![
                YoutubeAudioTrack { name: "English original".into(), lang: "en".into(), default: true, m4a: f("original"), ..Default::default() },
                YoutubeAudioTrack { name: "Tamil".into(), lang: "ta".into(), default: false, m4a: f("ta"), ..Default::default() },
            ],
            ..Default::default()
        };
        let mut settings = AppSettings::default();
        settings.prepare_youtube(&mut spec, &mut Default::default());
        assert_eq!(spec.audio.xtags, "original", "no languages in the settings: the video's default");
        settings.audio_languages = "fr, tamil".into();
        settings.prepare_youtube(&mut spec, &mut Default::default());
        assert_eq!(spec.audio.xtags, "ta");
        assert_eq!(settings.subtitle_langs(), None);
        settings.subtitles_enabled = true;
        assert_eq!(settings.subtitle_langs(), Some(Vec::new()), "no languages: all subtitles");
    }

    #[test]
    fn the_audio_choice_goes_into_the_fragment() {
        assert_eq!(with_fragment_value("https://x/a.mpd", "audio", "es"), "https://x/a.mpd#audio=es");
        assert_eq!(with_fragment_value("https://x/a.mpd#height=720", "audio", "en:description"), "https://x/a.mpd#height=720&audio=en:description");
        assert_eq!(with_fragment_value("https://x/a.mpd#audio=en&height=720", "audio", "de"), "https://x/a.mpd#height=720&audio=de");
    }
}
