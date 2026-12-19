//! Shared media identity, display metadata and user preferences. Keep download
//! addresses intact and derive a separate, conservative key for comparisons.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use url::Url;

use crate::core::http::sanitize_filename;

pub mod convert;
pub mod chapters;
pub mod discover;
pub mod ffmpeg;
pub mod integrity;
pub mod presets;
pub mod poster;
mod html;
mod extractor;
pub mod tools;
pub(crate) mod resume;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub quality: Quality,
    pub integrity: integrity::Mode,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub sites: std::collections::BTreeMap<String, presets::SitePreset>,
    /// Copied from the download settings for an inspection, never saved twice.
    #[serde(skip)]
    pub audio_languages: Vec<String>,
    pub organize: Organize,
    pub ffmpeg: String,
    pub extractor: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Quality {
    #[default]
    Best,
    UltraHd,
    FullHd,
    Hd,
    Audio,
}

impl Quality {
    pub const ALL: [Self; 5] = [Self::Best, Self::UltraHd, Self::FullHd, Self::Hd, Self::Audio];

    pub fn label(self) -> &'static str {
        match self {
            Self::Best => "Best available",
            Self::UltraHd => "4K · up to 2160p",
            Self::FullHd => "Up to 1080p",
            Self::Hd => "Up to 720p",
            Self::Audio => "Audio only",
        }
    }

    /// Prefer the best variant under the cap, then the nearest higher one.
    /// If no audio-only stream is present show video choices for confirmation.
    pub fn rank(self, height: u32, audio: bool, bandwidth: u64) -> (bool, bool, bool, u32, u64) {
        let limit = match self {
            Self::UltraHd => 2160,
            Self::FullHd => 1080,
            Self::Hd => 720,
            _ => u32::MAX,
        };
        let under = height <= limit;
        (audio == (self == Self::Audio), height > 0 || audio, under, if under { height } else { u32::MAX - height }, bandwidth)
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Organize {
    #[default]
    Off,
    Site,
    Channel,
    Date,
    Resolution,
}

impl Organize {
    pub const ALL: [Self; 5] = [Self::Off, Self::Site, Self::Channel, Self::Date, Self::Resolution];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Category folder only",
            Self::Site => "Website",
            Self::Channel => "Channel or website",
            Self::Date => "Date added",
            Self::Resolution => "Resolution",
        }
    }

    pub fn directory(self, parent: &Path, url: &str, info: &Media) -> PathBuf {
        let site = || {
            web_url(&info.page)
                .or_else(|| web_url(url))
                .and_then(|u| u.host_str().map(|s| s.trim_start_matches("www.").to_owned()))
                .unwrap_or_else(|| "Other".into())
        };
        let component = match self {
            Self::Off => return parent.to_owned(),
            Self::Site => site(),
            Self::Channel if !info.channel.trim().is_empty() => info.channel.clone(),
            Self::Channel => site(),
            Self::Date => chrono::Local::now().format("%Y-%m-%d").to_string(),
            Self::Resolution if info.audio_only => "Audio".into(),
            Self::Resolution if info.height > 0 => format!("{}p", info.height),
            Self::Resolution => "Original".into(),
        };
        let clean = sanitize_filename(&component.replace(['/', '\\'], "_").chars().take(70).collect::<String>());
        parent.join(if clean.is_empty() { "Other" } else { &clean })
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Media {
    pub title: String,
    pub channel: String,
    pub page: String,
    pub poster: String,
    pub height: u32,
    pub duration: u64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub live: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub chapters: Vec<chapters::Chapter>,
    pub estimate: Option<u64>,
    pub audio_only: bool,
    /// None when the source does not tell us whether sound was present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expects_audio: Option<bool>,
    /// Identifier supplied by the optional site extractor.
    pub source_id: String,
    pub format_id: String,
}

impl Media {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    pub fn normalize(&mut self) {
        self.title = clean_text(&self.title, 240);
        self.channel = clean_text(&self.channel, 120);
        self.source_id = clean_text(&self.source_id, 240);
        self.format_id = clean_text(&self.format_id, 120);
        self.height = self.height.min(32768);
        self.estimate = self.estimate.filter(|&n| n > 0);
        if self.live {
            self.estimate = None;
            self.duration = 0;
            self.chapters.clear();
        }
        chapters::normalize(&mut self.chapters, self.duration);
        for url in [&mut self.page, &mut self.poster] {
            if url.len() > 8192 || web_url(url).is_none() {
                url.clear();
            }
        }
    }

    pub fn quality_text(&self) -> String {
        match (self.audio_only, self.height) {
            (true, _) => "Audio only".into(),
            (_, 0) => String::new(),
            (_, h) => format!("{h}p"),
        }
    }

    pub fn duration_text(&self) -> String {
        let s = self.duration;
        if s == 0 {
            String::new()
        } else if s < 3600 {
            format!("{}:{:02}", s / 60, s % 60)
        } else {
            format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
        }
    }
}

pub fn clean_text(raw: &str, limit: usize) -> String {
    raw.chars()
        .filter(|c| !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .take(limit)
        .collect::<String>()
        .trim()
        .to_owned()
}

pub fn web_url(value: &str) -> Option<Url> {
    Url::parse(value.trim())
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some() && u.username().is_empty() && u.password().is_none())
}

pub fn youtube_id(url: &Url) -> Option<String> {
    let host = url.host_str()?.trim_start_matches("www.");
    let id = if host == "youtu.be" {
        url.path_segments()?.next()?.to_string()
    } else if host == "youtube.com" || host.ends_with(".youtube.com") {
        match url.path_segments()?.next()? {
            "watch" => url.query_pairs().find(|(k, _)| k == "v")?.1.into_owned(),
            "shorts" | "embed" | "live" => url.path_segments()?.nth(1)?.to_string(),
            _ => return None,
        }
    } else {
        return None;
    };
    (id.len() == 11 && id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))).then_some(id)
}

pub fn identity(link: &str) -> Option<String> {
    let mut parsed = web_url(link)?;
    if let Some(id) = youtube_id(&parsed) {
        return Some(format!("youtube:{id}"));
    }
    let query: Vec<_> = parsed
        .query_pairs()
        .filter(|(key, _)| {
            let key = key.to_ascii_lowercase();
            !matches!(key.as_str(), "signature" | "sig" | "expires" | "expiry" | "token" | "policy" | "key-pair-id" | "auth_key" | "hdnea")
                && !key.starts_with("x-amz-")
                && !key.starts_with("x-goog-")
                && !key.starts_with("utm_")
        })
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    parsed.set_query(None);
    if !query.is_empty() {
        parsed.query_pairs_mut().extend_pairs(query);
    }
    // DASH representation choices are stored in the fragment.
    if !parsed.fragment().is_some_and(|s| s.starts_with("height=") || s.starts_with("audio=")) {
        parsed.set_fragment(None);
    }
    Some(parsed.into())
}

pub fn matches(a: &str, am: &Media, b: &str, bm: &Media) -> bool {
    // A new recording of the same channel captures a different time window.
    if am.live || bm.live || !am.same_chapter_selection(bm) {
        return false;
    }
    if am.audio_only != bm.audio_only || (am.height != 0 && bm.height != 0 && am.height != bm.height) {
        return false;
    }
    if !am.source_id.is_empty() && !bm.source_id.is_empty() {
        return am.source_id == bm.source_id;
    }
    a.trim() == b.trim() || identity(a).is_some_and(|key| identity(b).as_ref() == Some(&key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_media_ignores_expiring_signatures_but_keeps_identity_and_quality() {
        let m = Media::default();
        assert!(matches("https://cdn.test/a.mp4?id=23&sig=old", &m, "https://cdn.test/a.mp4?token=new&id=23", &m));
        assert!(!matches("https://cdn.test/a.mp4?id=24", &m, "https://cdn.test/a.mp4?id=23", &m));
        assert!(!matches("https://a/v.mpd#height=720", &m, "https://a/v.mpd#height=1080", &m));
        assert!(matches("https://youtu.be/abcdefghijk", &m, "https://youtube.com/watch?v=abcdefghijk&t=45", &m));
        assert!(youtube_id(&web_url("https://notyoutube.com/watch?v=abcdefghijk").unwrap()).is_none());
        assert!(!matches("https://a/v", &m, "https://a/v", &Media { audio_only: true, ..Default::default() }));
    }

    #[test]
    fn quality_uses_a_cap_and_audio_is_explicit() {
        let pick = |q: Quality| {
            [(0, true), (2160, false), (720, false), (1440, false), (1080, false)]
                .into_iter()
                .max_by_key(|&(h, a)| q.rank(h, a, 0))
                .unwrap()
        };
        assert_eq!(pick(Quality::FullHd), (1080, false));
        assert_eq!(pick(Quality::Audio), (0, true));
        assert_eq!(pick(Quality::Best), (2160, false));
        assert!(Quality::Hd.rank(1080, false, 0) > Quality::Hd.rank(2160, false, 0));
        assert!(Quality::Hd.rank(1080, false, 0) > Quality::Hd.rank(0, false, 0));
    }

    #[test]
    fn channel_cannot_escape_the_selected_folder() {
        let parent = Path::new("Videos");
        let mut m = Media { channel: "../x\\..\\malicious:movie".into(), height: 1080, ..Default::default() };
        assert_eq!(Organize::Channel.directory(parent, "", &m).parent(), Some(parent));
        assert_eq!(Organize::Resolution.directory(parent, "", &m), parent.join("1080p"));
        m.channel.clear();
        assert_eq!(Organize::Channel.directory(parent, "https://www.media.test/clip", &m), parent.join("media.test"));
    }
}
