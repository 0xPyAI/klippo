//! A preset belongs to a page's host, never to a signed media or CDN URL.
use super::{discover::Video, web_url, Preferences, Quality};
use crate::core::tracks;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Container {
    #[default]
    Any,
    Mp4,
    Webm,
}

impl Container {
    pub fn label(self) -> &'static str {
        match self {
            Self::Any => "Any format",
            Self::Mp4 => "MP4 / M4A",
            Self::Webm => "WebM",
        }
    }

    fn preferred(self, ext: &str) -> bool {
        match self {
            Self::Any => false,
            Self::Mp4 => matches!(ext, "mp4" | "m4a" | "m4v"),
            Self::Webm => ext == "webm",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SitePreset {
    pub quality: Quality,
    pub format: Container,
    pub languages: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteEdit {
    pub host: String,
    pub preset: Option<SitePreset>,
}

impl SiteEdit {
    pub fn valid(&self) -> bool {
        self.host.len() <= 253
            && site(&format!("https://{}", self.host)).as_deref() == Some(&self.host)
            && self
                .preset
                .as_ref()
                .is_none_or(|p| p.languages.len() <= 160 && p.languages.chars().all(|c| c.is_alphanumeric() || " ,;_-:".contains(c)))
    }
}

pub fn site(address: &str) -> Option<String> {
    let parsed = web_url(address)?;
    let host = parsed.host_str()?.trim_end_matches('.');
    let key = host.strip_prefix("www.").unwrap_or(host);
    (!key.is_empty()).then(|| key.to_owned())
}

pub fn language_rank(lang: &str, languages: &[String]) -> (usize, u8) {
    let track = tracks::Track { lang: lang.into(), ..Default::default() };
    languages
        .iter()
        .enumerate()
        .find_map(|(i, wanted)| {
            let score = tracks::score(&track, wanted);
            (score > 0).then_some((languages.len() - i, score))
        })
        .unwrap_or_default()
}

impl SitePreset {
    pub fn audio(&self, fallback: &[String]) -> Vec<String> {
        let languages = tracks::parse_languages(&self.languages);
        if languages.is_empty() {
            fallback.to_vec()
        } else {
            languages
        }
    }

    pub fn choice(&self, video: &Video) -> usize {
        if self.format == Container::Any && self.languages.trim().is_empty() {
            return video.preferred(self.quality);
        }
        let languages = tracks::parse_languages(&self.languages);
        video
            .variants
            .iter()
            .enumerate()
            .max_by_key(|(_, v)| {
                let (kind, known, under, height, rate) = self.quality.rank(v.height, v.audio_only, v.bandwidth);
                (kind, known, under, height, language_rank(&v.language, &languages), self.format.preferred(&v.ext), rate)
            })
            .map_or(0, |(i, _)| i)
    }
}

impl Preferences {
    pub fn for_page(&self, address: &str) -> SitePreset {
        site(address).and_then(|host| self.sites.get(&host)).cloned().unwrap_or(SitePreset { quality: self.quality, ..Default::default() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::video::discover::Variant;

    #[test]
    fn presets_are_specific_to_the_page_and_keep_other_qualities_available() {
        let mut prefs = Preferences::default();
        let chosen = SitePreset { quality: Quality::Hd, format: Container::Webm, languages: "ta, en".into() };
        let host = site("https://www.EXAMPLE.org/watch?id=private#time").unwrap();
        assert_eq!(host, "example.org");
        prefs.sites.insert(host, chosen.clone());
        assert_eq!(prefs.for_page("https://example.org/other"), chosen);
        assert_eq!(prefs.for_page("https://example.org.evil.test/").quality, Quality::Best);
        assert_eq!(prefs.for_page("https://media.example.org/").quality, Quality::Best);
        assert!(site("file:///movie.mp4").is_none());
        assert_eq!(chosen.audio(&[]), ["ta", "en"]);
        let mut video = Video::default();
        for (height, ext, bandwidth) in [(1080, "mp4", 400), (720, "mp4", 300), (720, "webm", 200)] {
            video.variants.push(Variant { height, ext: ext.into(), bandwidth, ..Default::default() });
        }
        assert_eq!(chosen.choice(&video), 2);
        assert_eq!(SitePreset::default().choice(&video), 0);
        video.variants.pop();
        assert_eq!(chosen.choice(&video), 1);
        assert_eq!(video.variants.len(), 2);
    }

    #[test]
    fn never_accept_a_url_or_query_in_a_site_preference() {
        let mut edit = SiteEdit { host: "site.example".into(), preset: Some(SitePreset::default()) };
        assert!(edit.valid());
        edit.preset.as_mut().unwrap().languages = "https://site.example/?key=test".into();
        assert!(!edit.valid());
        edit.preset = None;
        for host in ["https://site.example", "user@site.example", "site.example/a", "site.example?q=1", "site.example#id"] {
            edit.host = host.into();
            assert!(!edit.valid());
        }
    }
}
