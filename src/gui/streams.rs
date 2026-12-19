//! Audio language and subtitles of a video in "Download File Info": Klippo
//! reads what the stream offers (HLS and DASH; the extension sends YouTube's),
//! selects by the languages in Options > Downloads, and the user can change
//! the choice before the download starts.

use std::time::Duration;

use crate::core::tracks::{self, StreamTracks};
use crate::core::youtube::YoutubeSpec;
use crate::gui::state::{AppSettings, DownloadKind, KlippoApp, NewDownload};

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

    /// The subtitle languages to download (None: subtitles are off; empty: all).
    pub fn subtitle_langs(&self) -> Option<Vec<String>> {
        self.subtitles_enabled.then(|| tracks::parse_languages(&self.subtitle_languages))
    }

    /// Takes the YouTube audio track in the first wanted language.
    pub fn prefer_youtube_audio(&self, spec: &mut YoutubeSpec) {
        let langs = self.audio_langs();
        if langs.is_empty() || spec.audio_tracks.len() < 2 {
            return;
        }
        let list: Vec<_> = spec.audio_tracks.iter().map(|t| t.as_track()).collect();
        if let Some(i) = tracks::choose_audio(&list, &langs).and_then(|t| list.iter().position(|x| x == t)) {
            spec.use_audio_track(i);
        }
    }
}

/// `url` with `key=value` in its fragment (`#height=720&audio=es`).
fn with_fragment_value(url: &str, key: &str, value: &str) -> String {
    let (base, fragment) = url.split_once('#').unwrap_or((url, ""));
    let mut pairs: Vec<String> = fragment.split('&').filter(|p| !p.is_empty() && !p.starts_with(&format!("{}=", key))).map(str::to_string).collect();
    pairs.push(format!("{}={}", key, value));
    format!("{}#{}", base, pairs.join("&"))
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
        self.bridge.probe_tracks(probe_id, url, self.add.master_url.clone(), options);
        self.add.tracks = TracksState::Pending { probe_id };
    }

    /// Takes the stream's choices; an answer for an older address is dropped.
    pub(crate) fn apply_tracks_result(&mut self, probe_id: u64, result: Result<StreamTracks, String>) {
        if self.add.tracks != (TracksState::Pending { probe_id }) {
            return;
        }
        match result {
            Ok(found) => self.show_tracks(found),
            Err(e) => self.add.tracks = TracksState::Failed(e),
        }
    }

    /// Shows the choices, selected by the settings. Without audio languages
    /// in the settings, the audio that the browser sent stays.
    pub(crate) fn show_tracks(&mut self, found: StreamTracks) {
        let langs = self.settings.audio_langs();
        let from_browser = if langs.is_empty() { self.add.audio_url.as_ref().and_then(|a| found.audio.iter().position(|t| &t.url == a)) } else { None };
        let youtube = self.add.youtube.as_ref().and_then(YoutubeSpec::audio_track_index);
        self.add.audio_choice = from_browser
            .or(youtube.filter(|_| langs.is_empty()))
            .or_else(|| tracks::choose_audio(&found.audio, &langs).and_then(|t| found.audio.iter().position(|x| x == t)))
            .unwrap_or(0);
        let picked = self.settings.subtitle_langs().map(|w| tracks::choose_subtitles(&found.subtitles, &w)).unwrap_or_default();
        self.add.subtitle_choice = found.subtitles.iter().map(|t| picked.contains(t)).collect();
        self.add.tracks = TracksState::Done(found);
    }

    /// The YouTube video's choices, which the extension sent with it.
    pub(crate) fn show_youtube_tracks(&mut self) {
        let Some(spec) = self.add.youtube.as_ref() else { return };
        let found = StreamTracks { audio: spec.audio_tracks.iter().map(|t| t.as_track()).collect(), subtitles: spec.captions.clone() };
        if found.audio.len() > 1 || !found.subtitles.is_empty() {
            self.show_tracks(found);
        }
    }

    /// Puts the dialog's choice into the new download.
    pub(crate) fn apply_track_choices(&self, new: &mut NewDownload) {
        let TracksState::Done(found) = &self.add.tracks else { return };
        if found.audio.len() > 1 {
            if let Some(track) = found.audio.get(self.add.audio_choice) {
                match new.kind {
                    DownloadKind::Youtube => {
                        if let Some(spec) = new.youtube.as_mut() {
                            spec.use_audio_track(self.add.audio_choice);
                            new.total_size = spec.total_size();
                        }
                    }
                    // HLS: the audio playlist; DASH: the language in the address.
                    _ if track.url.contains("://") => new.audio_url = Some(track.url.clone()),
                    _ => new.url = with_fragment_value(&new.url, "audio", &track.url),
                }
            }
        }
        // Some (also an empty list): the user chose, so the settings do not change the choice later.
        new.subtitles = Some(found.subtitles.iter().zip(&self.add.subtitle_choice).filter(|(_, on)| **on).map(|(t, _)| t.clone()).collect());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_choose_the_youtube_audio_language() {
        use crate::core::youtube::{YoutubeAudioTrack, YoutubeFormat};
        let f = |xtags: &str| Some(YoutubeFormat { itag: 140, xtags: xtags.into(), mime: "audio/mp4".into(), ..Default::default() });
        let mut spec = YoutubeSpec {
            audio: f("original").unwrap(),
            audio_tracks: vec![
                YoutubeAudioTrack { name: "English original".into(), lang: "en".into(), default: true, m4a: f("original"), opus: None },
                YoutubeAudioTrack { name: "Tamil".into(), lang: "ta".into(), default: false, m4a: f("ta"), opus: None },
            ],
            ..Default::default()
        };
        let mut settings = AppSettings::default();
        settings.prefer_youtube_audio(&mut spec);
        assert_eq!(spec.audio.xtags, "original", "no languages in the settings: the video's default");
        settings.audio_languages = "fr, tamil".into();
        settings.prefer_youtube_audio(&mut spec);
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
