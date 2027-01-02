//! Audio languages and subtitles of a stream: what a stream offers, the choice
//! by the user's languages, and subtitle files saved next to the video as SRT.
//!
//! Subtitles come as WebVTT (one file, or an HLS playlist of WebVTT parts) or
//! TTML (one file, DASH). Times follow the HLS rule: a WebVTT time of 0 is the
//! MPEG-TS time 0 unless `X-TIMESTAMP-MAP` says otherwise, and the video's
//! first time (`start`) becomes 0 in the saved file, as in the video file.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use reqwest::header::RANGE;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use url::Url;

use super::hls;
use super::http::{self, RequestOptions};

/// An audio or subtitle track that a stream offers.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Track {
    /// What the stream calls it ("English", "Español (CC)").
    pub name: String,
    /// Language code (BCP 47 such as "en" or "pt-BR", or ISO 639-2 such as "eng"); can be empty.
    pub lang: String,
    /// HLS: the rendition playlist. DASH audio: "lang" or "lang:role". Subtitles: the file or playlist.
    pub url: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub default: bool,
    /// An alternate HLS mix such as audio description or commentary.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub role: String,
    /// Subtitles only for the parts in another language.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub forced: bool,
    /// Made by speech recognition (YouTube "auto-generated").
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub auto: bool,
    /// A separate caption URL discovered on the page, independent of the media request.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub external: bool,
    /// Estimated video plus this audio rendition. Only used in the picker.
    #[serde(skip)]
    pub download_estimate: Option<u64>,
}

impl Track {
    /// The name for lists: the stream's name, else the language name.
    pub fn label(&self) -> String {
        let mut label = if self.name.trim().is_empty() { language_name(&self.lang) } else { self.name.trim().to_string() };
        if label.is_empty() {
            label = "Unknown language".to_string();
        }
        if self.role == "description" && !label.to_lowercase().contains("descri") {
            label.push_str(" (audio description)");
        }
        if self.forced && !label.to_lowercase().contains("forced") {
            label.push_str(" (forced)");
        }
        if self.auto && !label.to_lowercase().contains("auto") {
            label.push_str(" (auto)");
        }
        label
    }
}

/// The audio and subtitle choices of one stream.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamTracks {
    pub audio: Vec<Track>,
    pub subtitles: Vec<Track>,
    pub live: bool,
    /// The rendition selected by the manifest reader for this request.
    pub selected_audio: Option<usize>,
}

// ---------------------------------------------------------------------------
// Languages
// ---------------------------------------------------------------------------

/// (ISO 639-1, ISO 639-2/T, English name).
const LANGUAGES: &[(&str, &str, &str)] = &[
    ("ar", "ara", "Arabic"),
    ("bg", "bul", "Bulgarian"),
    ("bn", "ben", "Bengali"),
    ("ca", "cat", "Catalan"),
    ("cs", "ces", "Czech"),
    ("da", "dan", "Danish"),
    ("de", "deu", "German"),
    ("el", "ell", "Greek"),
    ("en", "eng", "English"),
    ("es", "spa", "Spanish"),
    ("et", "est", "Estonian"),
    ("eu", "eus", "Basque"),
    ("fa", "fas", "Persian"),
    ("fi", "fin", "Finnish"),
    ("fr", "fra", "French"),
    ("gl", "glg", "Galician"),
    ("gu", "guj", "Gujarati"),
    ("he", "heb", "Hebrew"),
    ("hi", "hin", "Hindi"),
    ("hr", "hrv", "Croatian"),
    ("hu", "hun", "Hungarian"),
    ("id", "ind", "Indonesian"),
    ("is", "isl", "Icelandic"),
    ("it", "ita", "Italian"),
    ("ja", "jpn", "Japanese"),
    ("kn", "kan", "Kannada"),
    ("ko", "kor", "Korean"),
    ("lt", "lit", "Lithuanian"),
    ("lv", "lav", "Latvian"),
    ("ml", "mal", "Malayalam"),
    ("mr", "mar", "Marathi"),
    ("ms", "msa", "Malay"),
    ("nb", "nob", "Norwegian Bokmål"),
    ("nl", "nld", "Dutch"),
    ("no", "nor", "Norwegian"),
    ("pa", "pan", "Punjabi"),
    ("pl", "pol", "Polish"),
    ("pt", "por", "Portuguese"),
    ("ro", "ron", "Romanian"),
    ("ru", "rus", "Russian"),
    ("sk", "slk", "Slovak"),
    ("sl", "slv", "Slovenian"),
    ("sr", "srp", "Serbian"),
    ("sv", "swe", "Swedish"),
    ("sw", "swa", "Swahili"),
    ("ta", "tam", "Tamil"),
    ("te", "tel", "Telugu"),
    ("th", "tha", "Thai"),
    ("tl", "tgl", "Tagalog"),
    ("tr", "tur", "Turkish"),
    ("uk", "ukr", "Ukrainian"),
    ("ur", "urd", "Urdu"),
    ("vi", "vie", "Vietnamese"),
    ("zh", "zho", "Chinese"),
];

/// ISO 639-2/B codes that differ from the /T codes.
const BIBLIOGRAPHIC: &[(&str, &str)] = &[
    ("chi", "zh"),
    ("cze", "cs"),
    ("dut", "nl"),
    ("fre", "fr"),
    ("ger", "de"),
    ("gre", "el"),
    ("ice", "is"),
    ("may", "ms"),
    ("per", "fa"),
    ("rum", "ro"),
    ("slo", "sk"),
    ("baq", "eu"),
];

/// The main part of a language code, as ISO 639-1 where known: "pt-BR" -> "pt", "eng" -> "en".
pub fn primary_language(code: &str) -> String {
    let main = code.trim().split(['-', '_']).next().unwrap_or("").to_ascii_lowercase();
    if main.len() == 3 {
        if let Some((short, ..)) = LANGUAGES.iter().find(|(_, long, _)| *long == main) {
            return short.to_string();
        }
        if let Some((_, short)) = BIBLIOGRAPHIC.iter().find(|(long, _)| *long == main) {
            return short.to_string();
        }
    }
    main
}

/// The English name of a language code ("pt-BR" -> "Portuguese (BR)"); the code when unknown.
pub fn language_name(code: &str) -> String {
    let code = code.trim();
    let main = primary_language(code);
    let region = code.split(['-', '_']).nth(1).filter(|r| !r.is_empty());
    match LANGUAGES.iter().find(|(short, ..)| *short == main) {
        Some((.., name)) => match region {
            Some(r) => format!("{} ({})", name, r.to_uppercase()),
            None => name.to_string(),
        },
        None => code.to_string(),
    }
}

/// The languages of a setting such as "en, pt-BR; Tamil" (lowercase, in order).
pub fn parse_languages(setting: &str) -> Vec<String> {
    setting
        .split([',', ';', ' ', '\t'])
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

/// How well a track fits a wanted language: 3 = same code, 2 = same main
/// language, 1 = the name starts with the wanted word, 0 = no.
pub(super) fn score(track: &Track, wanted: &str) -> u8 {
    let wanted = wanted.trim().to_lowercase();
    if wanted.is_empty() {
        return 0;
    }
    let lang = track.lang.trim().to_lowercase().replace('_', "-");
    if !lang.is_empty() && lang == wanted.replace('_', "-") {
        return 3;
    }
    if !lang.is_empty() && primary_language(&lang) == primary_language(&wanted) && !wanted.contains('-') {
        return 2;
    }
    let names = [track.name.to_lowercase(), language_name(&track.lang).to_lowercase()];
    if wanted.len() >= 3 && names.iter().any(|n| n.starts_with(&wanted)) {
        return 1;
    }
    0
}

fn audio_score(track: &Track, wanted: &str) -> u8 {
    if let Some((lang, role)) = wanted.split_once(':') {
        let role = if role == "main" { "" } else { role };
        if !track.role.eq_ignore_ascii_case(role) {
            return 0;
        }
        score(track, lang)
    } else {
        score(track, wanted)
    }
}

/// Match the requested language, including an optional HLS mix.
pub fn fits(track: &Track, wanted: &str) -> bool {
    audio_score(track, wanted) > 0
}

/// Keep language order. Within a language prefer normal sound over
/// narration, then the closest language code, the default and the first.
pub fn choose_audio<'a>(tracks: &'a [Track], wanted: &[String]) -> Option<&'a Track> {
    for language in wanted.iter().map(String::as_str).chain(std::iter::once("")) {
        let best = tracks.iter().rev().filter_map(|t| {
            let fit = if language.is_empty() { 1 } else { audio_score(t, language) };
            (fit > 0).then_some(((t.role.is_empty(), fit, t.default), t))
        }).max_by_key(|(rank, _)| *rank);
        if let Some((_, track)) = best {
            return Some(track);
        }
    }
    None
}

/// The subtitles to download for the wanted languages (all for an empty list).
/// Speech-recognition tracks come only when no written track has that language.
pub fn choose_subtitles(tracks: &[Track], wanted: &[String]) -> Vec<Track> {
    let fits = |t: &Track| wanted.is_empty() || wanted.iter().any(|w| score(t, w) > 0);
    let written: Vec<&Track> = tracks.iter().filter(|t| !t.auto && fits(t)).collect();
    let mut out: Vec<Track> = written.iter().map(|t| (*t).clone()).collect();
    for t in tracks.iter().filter(|t| t.auto && fits(t)) {
        if !written.iter().any(|w| primary_language(&w.lang) == primary_language(&t.lang)) {
            out.push(t.clone());
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Subtitle formats
// ---------------------------------------------------------------------------

/// One subtitle line group with its times, in seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct Cue {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// A WebVTT file: its cues and its `X-TIMESTAMP-MAP` (MPEG-TS ticks, local seconds).
#[derive(Debug, Default)]
pub struct Vtt {
    pub cues: Vec<Cue>,
    pub map: Option<(u64, f64)>,
}

/// "01:02:03.456", "02:03.456" or "02:03,456" in seconds.
fn vtt_time(text: &str) -> Option<f64> {
    let text = text.trim().replace(',', ".");
    let parts: Vec<&str> = text.split(':').collect();
    let (h, m, s) = match parts.as_slice() {
        [m, s] => (0.0, m.parse::<f64>().ok()?, s.parse::<f64>().ok()?),
        [h, m, s] => (h.parse::<f64>().ok()?, m.parse::<f64>().ok()?, s.parse::<f64>().ok()?),
        _ => return None,
    };
    (s.is_finite() && m >= 0.0 && s >= 0.0).then_some(h * 3600.0 + m * 60.0 + s)
}

fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp..];
        let Some(semi) = after.find(';').filter(|s| *s <= 10) else {
            out.push('&');
            rest = &after[1..];
            continue;
        };
        let entity = &after[1..semi];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            "lrm" => Some('\u{200E}'),
            "rlm" => Some('\u{200F}'),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &after[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &after[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Cue text for SRT: `<i>`, `<b>` and `<u>` stay; other tags (voices, classes,
/// karaoke times) go; entities become characters; empty lines go.
fn clean_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        let after = &rest[open..];
        let Some(close) = after.find('>') else {
            out.push_str(after);
            rest = "";
            break;
        };
        let tag = after[1..close].trim().to_lowercase();
        if matches!(tag.as_str(), "i" | "/i" | "b" | "/b" | "u" | "/u") {
            out.push_str(&after[..=close]);
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    decode_entities(&out).lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")
}

/// Reads a WebVTT file. Speech-recognition captions (words with their own
/// times) repeat the line before in each cue: the repeats go.
pub fn parse_vtt(text: &str) -> Vtt {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n").replace('\r', "\n");
    let mut vtt = Vtt::default();
    let karaoke = text.contains("><c>") || text.contains("<00:");
    let mut blocks = text.split("\n\n");
    if let Some(header) = blocks.next() {
        for line in header.lines() {
            if let Some(map) = line.trim().strip_prefix("X-TIMESTAMP-MAP=") {
                let (mut mpegts, mut local) = (None, None);
                for part in map.split(',') {
                    if let Some(v) = part.trim().strip_prefix("MPEGTS:") {
                        mpegts = v.trim().parse::<u64>().ok();
                    } else if let Some(v) = part.trim().strip_prefix("LOCAL:") {
                        local = vtt_time(v);
                    }
                }
                vtt.map = mpegts.map(|m| (m, local.unwrap_or(0.0)));
            }
        }
        // A file without the blank line after the header has its first cue here.
        if header.contains("-->") {
            let first: String = header.lines().skip_while(|l| !l.contains("-->")).collect::<Vec<_>>().join("\n");
            read_block(&first, &mut vtt.cues);
        }
    }
    for block in blocks {
        let head = block.trim_start();
        if head.starts_with("NOTE") || head.starts_with("STYLE") || head.starts_with("REGION") {
            continue;
        }
        read_block(block, &mut vtt.cues);
    }
    if karaoke {
        let mut kept: Vec<Cue> = Vec::with_capacity(vtt.cues.len());
        for mut cue in std::mem::take(&mut vtt.cues) {
            if cue.end - cue.start < 0.05 {
                continue; // the short cue that only moves the lines up
            }
            if let Some(last_line) = kept.last().and_then(|p| p.text.lines().last().map(str::to_string)) {
                let mut lines: Vec<&str> = cue.text.lines().collect();
                if lines.len() > 1 && lines[0] == last_line {
                    lines.remove(0);
                    cue.text = lines.join("\n");
                }
            }
            kept.push(cue);
        }
        vtt.cues = kept;
    }
    vtt
}

fn read_block(block: &str, cues: &mut Vec<Cue>) {
    let mut lines = block.lines().skip_while(|l| l.trim().is_empty());
    let mut timing = lines.next().unwrap_or("");
    if !timing.contains("-->") {
        timing = lines.next().unwrap_or(""); // the line before was the cue's name
    }
    let Some((a, b)) = timing.split_once("-->") else { return };
    let start = vtt_time(a);
    let end = b.split_whitespace().next().and_then(vtt_time);
    let (Some(start), Some(end)) = (start, end) else { return };
    let text = clean_text(&lines.collect::<Vec<_>>().join("\n"));
    if !text.is_empty() && end > start {
        cues.push(Cue { start, end, text });
    }
}

/// A TTML time: "00:00:01.500", "00:00:01:12" (frames), "1.5s", "1500ms", "45t".
fn ttml_time(text: &str, tick_rate: f64, frame_rate: f64) -> Option<f64> {
    let t = text.trim();
    if t.contains(':') {
        let parts: Vec<&str> = t.split(':').collect();
        return match parts.as_slice() {
            [h, m, s] => Some(h.parse::<f64>().ok()? * 3600.0 + m.parse::<f64>().ok()? * 60.0 + s.parse::<f64>().ok()?),
            [h, m, s, f] => Some(h.parse::<f64>().ok()? * 3600.0 + m.parse::<f64>().ok()? * 60.0 + s.parse::<f64>().ok()? + f.parse::<f64>().ok()? / frame_rate),
            _ => None,
        };
    }
    let split = t.find(|c: char| c.is_ascii_alphabetic())?;
    let (number, unit) = t.split_at(split);
    let n: f64 = number.parse().ok()?;
    Some(match unit {
        "h" => n * 3600.0,
        "m" => n * 60.0,
        "s" => n,
        "ms" => n / 1000.0,
        "f" => n / frame_rate,
        "t" => n / tick_rate,
        _ => return None,
    })
}

fn xml_attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = tag;
    while let Some(at) = rest.find(name) {
        let before_ok = at == 0 || rest.as_bytes()[at - 1].is_ascii_whitespace() || rest.as_bytes()[at - 1] == b':';
        let after = rest[at + name.len()..].trim_start();
        if before_ok {
            if let Some(value) = after.strip_prefix('=') {
                let value = value.trim_start();
                let quote = value.chars().next()?;
                if quote == '"' || quote == '\'' {
                    let body = &value[1..];
                    return body.find(quote).map(|end| &body[..end]);
                }
            }
        }
        rest = &rest[at + name.len()..];
    }
    None
}

/// Reads a TTML (or IMSC, EBU-TT-D) file: each `<p>` with its times.
pub fn parse_ttml(text: &str) -> Vec<Cue> {
    let root = text.find("<tt").map(|i| &text[i..]).unwrap_or(text);
    let root_tag = &root[..root.find('>').unwrap_or(0)];
    let frame_rate = xml_attr(root_tag, "frameRate").and_then(|v| v.parse::<f64>().ok()).filter(|r| *r > 0.0).unwrap_or(30.0);
    let tick_rate = xml_attr(root_tag, "tickRate").and_then(|v| v.parse::<f64>().ok()).filter(|r| *r > 0.0).unwrap_or(frame_rate);
    let mut cues = Vec::new();
    let mut rest = root;
    while let Some(open) = find_tag(rest, "p") {
        let after = &rest[open..];
        let Some(tag_end) = after.find('>') else { break };
        let tag = &after[..tag_end];
        let body_start = tag_end + 1;
        if tag.ends_with('/') {
            rest = &after[body_start..]; // an empty <p/>
            continue;
        }
        let Some(close) = find_close(&after[body_start..], "p") else { break };
        let body = &after[body_start..body_start + close];
        rest = &after[body_start + close..];
        let time = |name: &str| xml_attr(tag, name).and_then(|v| ttml_time(v, tick_rate, frame_rate));
        let Some(start) = time("begin") else { continue };
        let Some(end) = time("end").or_else(|| time("dur").map(|d| start + d)) else { continue };
        let mut lines = String::new();
        let mut inner = body;
        while let Some(lt) = inner.find('<') {
            lines.push_str(&inner[..lt].replace(['\n', '\r', '\t'], " "));
            let gt = inner[lt..].find('>').map_or(inner.len(), |g| lt + g);
            let name = inner[lt + 1..gt].trim_start_matches('/').split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
            if name.rsplit(':').next() == Some("br") {
                lines.push('\n');
            }
            inner = &inner[(gt + 1).min(inner.len())..];
        }
        lines.push_str(&inner.replace(['\n', '\r', '\t'], " "));
        let text = decode_entities(&lines)
            .lines()
            .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        if !text.is_empty() && end > start {
            cues.push(Cue { start, end, text });
        }
    }
    cues
}

/// The start of the next `<name ...>` or `<prefix:name ...>` tag.
fn find_tag(text: &str, name: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(lt) = text[from..].find('<').map(|i| from + i) {
        let rest = &text[lt + 1..];
        let tag_name = rest.split(|c: char| c.is_whitespace() || c == '>' || c == '/').next().unwrap_or("");
        if tag_name.rsplit(':').next() == Some(name) {
            return Some(lt);
        }
        from = lt + 1;
    }
    None
}

/// The position of `</name>` or `</prefix:name>`.
fn find_close(text: &str, name: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(at) = text[from..].find("</").map(|i| from + i) {
        let tag_name = text[at + 2..].split(|c: char| c.is_whitespace() || c == '>').next().unwrap_or("");
        if tag_name.rsplit(':').next() == Some(name) {
            return Some(at);
        }
        from = at + 2;
    }
    None
}

fn srt_time(seconds: f64) -> String {
    let ms = (seconds.max(0.0) * 1000.0).round() as u64;
    format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

/// The cues as an SRT file, in time order.
pub fn to_srt(cues: &[Cue]) -> String {
    let mut sorted: Vec<&Cue> = cues.iter().filter(|c| c.end > c.start && c.end > 0.0).collect();
    sorted.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut out = String::new();
    for (i, c) in sorted.iter().enumerate() {
        out.push_str(&format!("{}\r\n{} --> {}\r\n{}\r\n\r\n", i + 1, srt_time(c.start), srt_time(c.end), c.text.replace('\n', "\r\n")));
    }
    out
}

/// Seconds to add to a WebVTT file's times so that the video's first time
/// (`start`, seconds of the MPEG-TS clock) is 0.
fn vtt_offset(map: Option<(u64, f64)>, start: f64) -> f64 {
    let (mpegts, local) = map.unwrap_or((0, 0.0));
    let start_ticks = (start * 90_000.0).round() as i64;
    let mut ticks = mpegts as i64 - start_ticks;
    // The 33-bit MPEG-TS clock can wrap between the two times.
    let wrap = 1i64 << 33;
    if ticks > wrap / 2 {
        ticks -= wrap;
    } else if ticks < -wrap / 2 {
        ticks += wrap;
    }
    ticks as f64 / 90_000.0 - local
}

/// The cues of one subtitle file (WebVTT, SubRip or TTML), on the video's time line.
pub fn cues_of(text: &str, start: f64) -> Result<Vec<Cue>, String> {
    let body = text.trim_start_matches('\u{feff}').trim_start();
    if body.starts_with("WEBVTT") {
        let vtt = parse_vtt(body);
        let offset = vtt_offset(vtt.map, start);
        Ok(vtt
            .cues
            .into_iter()
            .map(|c| Cue { start: (c.start + offset).max(0.0), end: c.end + offset, text: c.text })
            .filter(|c| c.end > 0.0)
            .collect())
    } else if body.starts_with("<?xml") || body.starts_with("<tt") || body.contains("<tt ") || body.contains(":tt ") {
        Ok(parse_ttml(body))
    } else {
        let mut lines = body.lines();
        if lines.next().is_some_and(|s| s.trim().parse::<u32>().is_ok()) && lines.next().is_some_and(|s| s.contains("-->")) {
            let mut cues = Vec::new();
            for block in body.replace("\r\n", "\n").split("\n\n") {
                read_block(block, &mut cues);
            }
            return Ok(cues);
        }
        Err("the subtitles are not WebVTT, SRT or TTML".to_string())
    }
}

// ---------------------------------------------------------------------------
// Download
// ---------------------------------------------------------------------------

/// The largest subtitle file or part read (a damaged server must not fill the memory).
const MAX_TEXT: usize = 32 << 20;

async fn fetch_text(client: &Client, request: &RequestOptions, url: &str, range: Option<(u64, u64)>) -> Result<String, String> {
    let mut req = request.get(client, url);
    if let Some((offset, len)) = range {
        req = req.header(RANGE, format!("bytes={}-{}", offset, offset + len.max(1) - 1));
    }
    let mut resp = req.send().await.map_err(|e| http::describe_error(&e))?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status().as_u16()));
    }
    if resp.content_length().is_some_and(|l| l as usize > MAX_TEXT) {
        return Err("the subtitle file is too large".to_string());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| http::describe_error(&e))? {
        if bytes.len() + chunk.len() > MAX_TEXT {
            return Err("the subtitle file is too large".to_string());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// The cues of a subtitle file, or of all parts of an HLS subtitle playlist.
async fn fetch_cues(client: &Client, request: &RequestOptions, url: &str, start: f64) -> Result<Vec<Cue>, String> {
    let text = fetch_text(client, request, url, None).await?;
    if !text.trim_start_matches('\u{feff}').trim_start().starts_with("#EXTM3U") {
        return cues_of(&text, start);
    }
    let base = Url::parse(url).map_err(|e| e.to_string())?;
    let media = hls::media_playlist(&text, &base).map_err(|e| e.to_string())?;
    if media.segments.iter().any(|s| s.key.is_some()) {
        return Err("the subtitles are encrypted".to_string());
    }
    if media.segments.len() > 50_000 {
        return Err("the subtitle playlist has too many parts".to_string());
    }
    let mut cues: Vec<Cue> = Vec::new();
    let mut seen = HashSet::new();
    for seg in &media.segments {
        let part = fetch_text(client, request, &seg.url, seg.byte_range).await?;
        for cue in cues_of(&part, start)? {
            // A cue across two parts is in both.
            if seen.insert((cue.start.to_bits(), cue.end.to_bits(), cue.text.clone())) {
                cues.push(cue);
            }
        }
    }
    Ok(cues)
}

/// "Movie.mp4" with English subtitles: "Movie.en.srt" (".en.forced.srt",
/// ".en.auto.srt"; ".en.2.srt" for a second English track).
pub fn sidecar_path(video: &Path, track: &Track, used: &mut HashSet<PathBuf>) -> PathBuf {
    let stem = video.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "video".to_string());
    let mut lang: String = track.lang.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(20).collect();
    if lang.is_empty() {
        lang = "und".to_string();
    }
    let mut tag = lang;
    if track.forced {
        tag.push_str(".forced");
    }
    if track.auto {
        tag.push_str(".auto");
    }
    let mut n = 1;
    loop {
        let name = if n == 1 { format!("{}.{}.srt", stem, tag) } else { format!("{}.{}.{}.srt", stem, tag, n) };
        let path = video.with_file_name(name);
        if used.insert(path.clone()) {
            return path;
        }
        n += 1;
    }
}

fn write_sidecar(video: &Path, track: &Track, used: &mut HashSet<PathBuf>, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut tmp = tempfile::NamedTempFile::new_in(video.parent().unwrap_or_else(|| Path::new(".")))?;
    tmp.write_all(text.as_bytes())?;
    loop {
        let path = sidecar_path(video, track, used);
        match tmp.persist_noclobber(&path) {
            Ok(_) => return Ok(()),
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => tmp = e.file,
            Err(e) => return Err(e.error),
        }
    }
}

/// Saves each track as an SRT file next to `video`; `start` is the video's
/// first time on the MPEG-TS clock (seconds). Returns the problems, if any:
/// a missing subtitle file does not fail the video.
pub async fn save_subtitles(request: &RequestOptions, tracks: &[Track], video: &Path, start: f64) -> Vec<String> {
    if tracks.is_empty() {
        return Vec::new();
    }
    let client = match request.build_client() {
        Ok(c) => c,
        Err(e) => return vec![format!("Subtitles not saved: {}", e)],
    };
    let mut used = HashSet::new();
    let mut problems = Vec::new();
    let external = RequestOptions { proxy: request.proxy.clone(), ..Default::default() };
    for track in tracks {
        let (options, offset) = if track.external { (&external, 0.) } else { (request, start) };
        let result = match fetch_cues(&client, options, &track.url, offset).await {
            Ok(cues) if cues.is_empty() => Err("no subtitle lines".to_string()),
            Ok(cues) => write_sidecar(video, track, &mut used, &to_srt(&cues)).map_err(|e| e.to_string()),
            Err(e) => Err(e),
        };
        if let Err(e) = result {
            problems.push(format!("Subtitles \"{}\" not saved: {}", track.label(), e));
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(name: &str, lang: &str, default: bool) -> Track {
        Track { name: name.into(), lang: lang.into(), url: format!("https://x/{}.m3u8", lang), default, ..Default::default() }
    }

    #[test]
    fn multiline_subrip_and_multiple_languages_preserve_existing_files() {
        let cues = cues_of("1\r\n00:00:01,000 --> 00:00:03,500\r\nOne\r\nTwo\r\n\r\n2\r\n00:00:04,000 --> 00:00:05,000\r\nThree", 0.).unwrap();
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].text, "One\nTwo");
        assert_eq!(cues[0].end, 3.5);
        let dir = tempfile::tempdir().unwrap();
        let mut used = HashSet::new();
        std::fs::write(dir.path().join("Clip.en.srt"), "original").unwrap();
        for lang in ["en", "ta"] {
            write_sidecar(&dir.path().join("Clip.mp4"), &track("", lang, false), &mut used, &to_srt(&cues)).unwrap();
        }
        assert_eq!(std::fs::read_to_string(dir.path().join("Clip.en.srt")).unwrap(), "original");
        assert!(dir.path().join("Clip.en.2.srt").is_file());
        assert!(dir.path().join("Clip.ta.srt").is_file());
    }

    #[test]
    fn languages_match_by_code_main_part_and_name() {
        assert_eq!(primary_language("pt-BR"), "pt");
        assert_eq!(primary_language("eng"), "en");
        assert_eq!(primary_language("ger"), "de");
        assert_eq!(language_name("pt-br"), "Portuguese (BR)");
        assert_eq!(parse_languages(" en, pt-BR;Tamil "), vec!["en", "pt-br", "tamil"]);
        let tracks = [track("English", "en", true), track("Español", "es-419", false), track("Português", "pt-BR", false), track("தமிழ்", "ta", false)];
        let pick = |w: &[&str]| choose_audio(&tracks, &w.iter().map(|s| s.to_string()).collect::<Vec<_>>()).map(|t| t.lang.clone());
        assert_eq!(pick(&[]), Some("en".into()), "the default without wishes");
        assert_eq!(pick(&["es"]), Some("es-419".into()), "the main language");
        assert_eq!(pick(&["pt-br"]), Some("pt-BR".into()));
        assert_eq!(pick(&["pt-pt", "ta"]), Some("ta".into()), "a region that the stream does not have");
        assert_eq!(pick(&["tamil"]), Some("ta".into()), "by the language name");
        assert_eq!(pick(&["spa"]), Some("es-419".into()), "a three-letter code");
        assert_eq!(pick(&["fr"]), Some("en".into()), "no French: the default");
    }

    #[test]
    fn subtitles_for_the_wanted_languages() {
        let mut auto = track("English (auto-generated)", "en", false);
        auto.auto = true;
        let mut auto_de = track("German (auto-generated)", "de", false);
        auto_de.auto = true;
        let tracks = [track("English", "en", false), track("French", "fr", false), auto, auto_de];
        let langs = |l: &[&str]| choose_subtitles(&tracks, &l.iter().map(|s| s.to_string()).collect::<Vec<_>>()).into_iter().map(|t| t.name).collect::<Vec<_>>();
        assert_eq!(langs(&["en"]), vec!["English"], "the written track, not the speech one");
        assert_eq!(langs(&["de", "fr"]), vec!["French", "German (auto-generated)"]);
        assert_eq!(langs(&[]), vec!["English", "French", "German (auto-generated)"]);
    }

    #[test]
    fn webvtt_becomes_srt_on_the_video_time_line() {
        let vtt = "WEBVTT\nX-TIMESTAMP-MAP=MPEGTS:900000,LOCAL:00:00:00.000\n\nNOTE a note\n\n1\n00:00:01.000 --> 00:00:03.500 align:start position:10%\n<v Bob>Hello &amp; <i>welcome</i></v>\n\n00:04.000 --> 00:05.000\n<c.yellow>Second</c> line\nand more\n";
        // The video starts at 10 s on the MPEG-TS clock (900000 ticks): no shift.
        let cues = cues_of(vtt, 10.0).unwrap();
        assert_eq!(cues[0], Cue { start: 1.0, end: 3.5, text: "Hello & <i>welcome</i>".into() });
        assert_eq!(cues[1].text, "Second line\nand more");
        assert_eq!(to_srt(&cues), "1\r\n00:00:01,000 --> 00:00:03,500\r\nHello & <i>welcome</i>\r\n\r\n2\r\n00:00:04,000 --> 00:00:05,000\r\nSecond line\r\nand more\r\n\r\n");
        // The video starts at 9 s: the subtitles come 1 s later.
        assert_eq!(cues_of(vtt, 9.0).unwrap()[0].start, 2.0);
        // Without the map, time 0 is the MPEG-TS time 0 (RFC 8216, as hls.js).
        let plain = "WEBVTT\n\n00:00:11.000 --> 00:00:12.000\nAt eleven\n";
        assert_eq!(cues_of(plain, 10.0).unwrap()[0].start, 1.0);
        // A map just after the 33-bit wrap and a video just before it.
        let wrapped = "WEBVTT\nX-TIMESTAMP-MAP=LOCAL:00:00:00.000,MPEGTS:90000\n\n00:00:00.500 --> 00:00:01.000\nWrapped\n";
        let start = ((1u64 << 33) - 90_000) as f64 / 90_000.0;
        let c = &cues_of(wrapped, start).unwrap()[0];
        assert!((c.start - 2.5).abs() < 1e-6, "{}", c.start);
    }

    #[test]
    fn speech_captions_lose_their_repeated_lines() {
        let vtt = "WEBVTT\nKind: captions\nLanguage: en\n\n00:00:00.000 --> 00:00:02.000 align:start position:0%\n \nhello<00:00:00.480><c> world</c>\n\n00:00:02.000 --> 00:00:02.010 align:start position:0%\nhello world\n \n\n00:00:02.010 --> 00:00:04.000 align:start position:0%\nhello world\nhow<00:00:02.500><c> are</c><00:00:03.000><c> you</c>\n";
        let cues = parse_vtt(vtt).cues;
        let texts: Vec<&str> = cues.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, vec!["hello world", "how are you"]);
    }

    #[test]
    fn ttml_becomes_cues() {
        let ttml = r#"<?xml version="1.0" encoding="utf-8"?>
<tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttp="http://www.w3.org/ns/ttml#parameter" ttp:tickRate="10000000" ttp:frameRate="25">
  <body><div>
    <p begin="00:00:01.000" end="00:00:02.500">First<br/>second   line</p>
    <p begin="35000000t" dur="15000000t"><span tts:fontStyle="italic">Ticks</span> &amp; more</p>
    <tt:p begin="00:00:10:05" end="12s">Frames</tt:p>
  </div></body>
</tt>"#;
        let cues = parse_ttml(ttml);
        assert_eq!(cues.len(), 3);
        assert_eq!(cues[0], Cue { start: 1.0, end: 2.5, text: "First\nsecond line".into() });
        assert_eq!(cues[1], Cue { start: 3.5, end: 5.0, text: "Ticks & more".into() });
        assert_eq!((cues[2].start, cues[2].end), (10.2, 12.0));
    }

    #[test]
    fn sidecar_names_follow_the_video() {
        let mut used = HashSet::new();
        let video = Path::new(r"C:\Videos\Talk.mp4");
        let mut forced = track("English forced", "en", false);
        forced.forced = true;
        assert_eq!(sidecar_path(video, &track("English", "en", false), &mut used), Path::new(r"C:\Videos\Talk.en.srt"));
        assert_eq!(sidecar_path(video, &track("English SDH", "en", false), &mut used), Path::new(r"C:\Videos\Talk.en.2.srt"));
        assert_eq!(sidecar_path(video, &forced, &mut used), Path::new(r"C:\Videos\Talk.en.forced.srt"));
        assert_eq!(sidecar_path(video, &track("?", "../x", false), &mut used), Path::new(r"C:\Videos\Talk.x.srt"));
        assert_eq!(sidecar_path(video, &track("?", "", false), &mut used), Path::new(r"C:\Videos\Talk.und.srt"));
    }
}
