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
mod xml;
mod extractor;
pub mod tools;
pub(crate) mod resume;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub quality: Quality,
    pub integrity: integrity::Mode,
    pub repair: integrity::Repair,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub sites: std::collections::BTreeMap<String, presets::SitePreset>,
    /// Copied from the download settings for an inspection, never saved twice.
    #[serde(skip)]
    pub audio_languages: Vec<String>,
    pub organize: Organize,
    pub playlist_names: PlaylistNames,
    pub ffmpeg: String,
    pub extractor: String,
    /// DRM content keys: `KID:KEY` or a bare `KEY`, one per line.
    pub drm_keys: String,
    /// Path to a Widevine device (`.wvd`) file for license requests.
    pub widevine_device: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlaylistNames {
    #[default]
    Numbered,
    Title,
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
    Playlist,
    ChannelPlaylist,
    Date,
    Resolution,
}

impl Organize {
    pub const ALL: [Self; 7] = [Self::Off, Self::Site, Self::Channel, Self::Playlist, Self::ChannelPlaylist, Self::Date, Self::Resolution];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Category folder only",
            Self::Site => "Website",
            Self::Channel => "Channel or website",
            Self::Playlist => "Playlist",
            Self::ChannelPlaylist => "Channel / Playlist",
            Self::Date => "Date added",
            Self::Resolution => "Resolution",
        }
    }

    pub fn directory(self, parent: &Path, url: &str, info: &Media) -> PathBuf {
        fn child(parent: &Path, name: &str) -> PathBuf {
            let clean = sanitize_filename(&name.replace(['/', '\\'], "_").chars().take(70).collect::<String>());
            parent.join(if clean.is_empty() { "Other" } else { &clean })
        }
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
            Self::ChannelPlaylist => return Self::Playlist.directory(&Self::Channel.directory(parent, url, info), url, info),
            Self::Playlist if info.playlist.trim().is_empty() => return parent.to_owned(),
            Self::Playlist => info.playlist.clone(),
            Self::Date => chrono::Local::now().format("%Y-%m-%d").to_string(),
            Self::Resolution if info.audio_only => "Audio".into(),
            Self::Resolution if info.height > 0 => format!("{}p", info.height),
            Self::Resolution => "Original".into(),
        };
        child(parent, &component)
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Media {
    pub title: String,
    pub channel: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub playlist: String,
    /// Original one-based position, retained when only some entries are selected.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub playlist_position: Option<PlaylistPosition>,
    /// Only the chosen tracks belong in history.
    #[serde(skip)]
    pub captions: Vec<crate::core::tracks::Track>,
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
    #[serde(skip_serializing_if = "String::is_empty")]
    pub audio_language: String,
    /// None when the source does not tell us whether sound was present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expects_audio: Option<bool>,
    /// Identifier supplied by the optional site extractor.
    pub source_id: String,
    pub format_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistPosition {
    pub index: u32,
    pub count: u32,
}

impl Media {
    pub fn playlist_name(&self, name: &str, style: PlaylistNames) -> String {
        if let (PlaylistNames::Numbered, Some(position)) = (style, self.playlist_position) {
            if position.index > 0 {
                let width = position.count.max(position.index).to_string().len().max(2);
                let prefix = format!("{:0width$} - ", position.index);
                if !name.starts_with(&prefix) {
                    return format!("{prefix}{name}");
                }
            }
        }
        name.to_owned()
    }

    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    pub fn normalize(&mut self) {
        self.title = clean_text(&self.title, 240);
        self.channel = clean_text(&self.channel, 120);
        self.playlist = clean_text(&self.playlist, 160);
        self.source_id = clean_text(&self.source_id, 240);
        self.format_id = clean_text(&self.format_id, 120);
        self.audio_language = clean_text(&self.audio_language, 48);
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
    } else if host == "youtube.com" || host.ends_with(".youtube.com") || host == "youtube-nocookie.com" {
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

fn provider_id(url: &Url) -> Option<String> {
    if let Some(id) = youtube_id(url) {
        return Some(format!("youtube:{id}"));
    }
    let mut path = url.path_segments()?;
    let id = match url.host_str()? {
        "vimeo.com" | "www.vimeo.com" => path.next()?,
        "player.vimeo.com" if path.next()? == "video" => path.next()?,
        _ => return None,
    };
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).then(|| format!("vimeo:{id}"))
}

pub fn identity(link: &str) -> Option<String> {
    let mut parsed = web_url(link)?;
    if let Some(id) = provider_id(&parsed) {
        return Some(id);
    }
    let mut query: Vec<_> = parsed
        .query_pairs()
        .filter(|(key, _)| {
            let key = key.to_ascii_lowercase();
            !matches!(key.as_str(), "signature" | "sig" | "expires" | "expiry" | "token" | "policy" | "key-pair-id" | "auth_key" | "hdnea")
                && !key.starts_with("x-amz-")
                && !key.starts_with("x-goog-")
                && !key.starts_with("utm_")
                && !matches!(key.as_str(), "fbclid" | "gclid" | "msclkid")
        })
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    // Keep the order of repeated parameters (e.g. ordered track selections).
    query.sort_by(|a, b| a.0.cmp(&b.0));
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

fn compatible(am: &Media, bm: &Media) -> bool {
    // A new recording of the same channel captures a different time window.
    if am.live || bm.live || !am.same_chapter_selection(bm) {
        return false;
    }
    if am.audio_only != bm.audio_only || (am.height != 0 && bm.height != 0 && am.height != bm.height) {
        return false;
    }
    if !am.audio_language.is_empty() && !bm.audio_language.is_empty() && !am.audio_language.eq_ignore_ascii_case(&bm.audio_language) {
        return false;
    }
    am.format_id.is_empty() || bm.format_id.is_empty() || am.format_id == bm.format_id
}

fn source_key(link: &str, info: &Media) -> Option<String> {
    if !info.source_id.is_empty() {
        return Some(info.source_id.clone());
    }
    [link, &info.page].into_iter().find_map(|s| provider_id(&web_url(s)?))
}

// An endpoint can serve every clip on a page under one path. Do not
// collapse two signed URLs solely because their file names match. Keep
// identity() unchanged for an already selected transfer's resume data.
fn opaque_token(address: &str) -> bool {
    let Some(url) = web_url(address) else { return false };
    let mut opaque = false;
    for (name, value) in url.query_pairs() {
        let key = name.to_ascii_lowercase().replace(['-', '_'], "");
        if matches!(key.as_str(), "token" | "accesstoken" | "downloadtoken") {
            opaque = true;
        } else if !value.is_empty() {
            let field = key.strip_suffix("id").unwrap_or(&key);
            if matches!(key.as_str(), "id" | "v") || matches!(field,
                "asset" | "video" | "media" | "clip" | "lesson" | "file" | "stream" | "recording" | "content")
            {
                return false;
            }
        }
    }
    opaque
}

pub fn matches(a: &str, am: &Media, b: &str, bm: &Media) -> bool {
    if !compatible(am, bm) {
        return false;
    }
    if let (Some(left), Some(right)) = (source_key(a, am), source_key(b, bm)) {
        return left == right;
    }
    a.trim() == b.trim() || identity(a).is_some_and(|key| identity(b).as_ref() == Some(&key))
        && !opaque_token(a) && !opaque_token(b)
}

/// A hint to the person choosing files. Never use this to skip a transfer.
pub fn similar(am: &Media, bm: &Media) -> bool {
    fn folded(text: &str) -> String {
        text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
    }
    compatible(am, bm)
        && am.duration > 0 && bm.duration > 0 && am.duration.abs_diff(bm.duration) <= 1
        && !am.channel.trim().is_empty() && !am.title.trim().is_empty()
        && folded(&am.channel) == folded(&bm.channel) && folded(&am.title) == folded(&bm.title)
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
    fn two_clips_selected_by_token_are_separate_even_at_the_same_quality() {
        let m = Media::default();
        let first = "https://cdn.test/video.mp4?quality=hd&token=first";
        assert!(matches(first, &m, first, &m));
        assert!(!matches(first, &m, "https://cdn.test/video.mp4?quality=hd&token=second", &m));
        assert!(matches("https://cdn.test/video.mp4?assetId=22&token=a", &m, "https://cdn.test/video.mp4?assetId=22&token=b", &m));
    }

    #[test]
    fn connects_distinct_cdn_links_to_the_provider_and_keeps_variants() {
        let mut a = Media { source_id: "youtube:abcdefghijk".into(), format_id: "137+140".into(), ..Default::default() };
        let b = Media { page: "https://www.youtube-nocookie.com/embed/abcdefghijk".into(), ..Default::default() };
        assert!(matches("https://a.test/123", &a, "https://b.test/456", &b));
        assert!(!matches("https://a.test/123", &a, "https://b.test/456", &Media { format_id: "137+251".into(), ..b.clone() }));
        let dubbed = Media { audio_language: "ta".into(), ..a.clone() };
        let original = Media { audio_language: "en".into(), ..a.clone() };
        assert!(!matches("https://a.test/123", &dubbed, "https://b.test/456", &original));
        a.live = true;
        assert!(!matches("https://a.test/123", &a, "https://b.test/456", &b));
        assert_eq!(identity("https://vimeo.com/12345"), identity("https://player.vimeo.com/video/12345?h=a"));
        assert_ne!(identity("https://vimeo.com/12345"), identity("https://other.test/12345"));
        assert_eq!(identity("https://x.test/a?q=1&lang=ta"), identity("https://x.test/a?lang=ta&fbclid=2&q=1"));
        assert_ne!(identity("https://x.test/a?q=1&q=2"), identity("https://x.test/a?q=2&q=1"));
    }

    #[test]
    fn title_matches_only_warn_when_duration_and_author_agree() {
        let a = Media { channel: "Music".into(), title: "One  more".into(), duration: 122, ..Default::default() };
        let mut b = Media { title: "one MORE".into(), duration: 123, ..a.clone() };
        assert!(similar(&a, &b));
        assert!(!matches("https://a.test/x", &a, "https://b.test/y", &b));
        b.channel.clear();
        assert!(!similar(&a, &b));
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
        assert_eq!(Organize::Playlist.directory(parent, "", &m), parent);
        m.channel = "Studio".into();
        m.playlist = "CON".into();
        assert_eq!(Organize::ChannelPlaylist.directory(parent, "", &m), parent.join("Studio").join("_CON"));
        m.playlist = r"..\../evil".into();
        assert_eq!(Organize::Playlist.directory(parent, "", &m).parent(), Some(parent));
    }
}
