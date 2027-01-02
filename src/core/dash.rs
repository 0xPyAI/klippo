//! MPEG-DASH manifests (`.mpd`): picks one video and one audio
//! representation and lists their segment addresses, so the stream engine can
//! download them like HLS parts and join them into one MP4.
//!
//! Supported: `SegmentTemplate` (`$Number$`, `$Time$` with `SegmentTimeline`,
//! `$RepresentationID$`, `$Bandwidth$`), `SegmentList`, and one file per
//! representation (`BaseURL`, with or without `SegmentBase`). MP4
//! representations are preferred; WebM-only manifests give WebM video with
//! WebM (Opus or Vorbis) audio.

use std::collections::HashMap;
use std::sync::Arc;
use url::Url;

use super::hls::{HlsSegment, MediaPlaylist};
use super::tracks::{self, StreamTracks, Track};

mod locations;
mod smooth;
use locations::Bases;
pub(crate) use locations::Mirrors;
mod presentation;
pub(crate) use presentation::Window;

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// One XML element start: name and attributes (MPDs need nothing more).
#[derive(Debug, Clone, Default)]
struct Tag {
    name: String,
    attrs: Vec<(String, String)>,
    self_closing: bool,
}

impl Tag {
    fn get(&self, key: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }
}

#[derive(Debug, Clone)]
enum Token {
    Open(Tag),
    Close(String),
    Text(String),
}

fn unescape(s: &str) -> String {
    s.replace("&quot;", "\"").replace("&apos;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

/// Element and text tokens; comments, declarations and processing
/// instructions are skipped. Namespace prefixes are removed from names.
fn tokens(xml: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(lt) = rest.find('<') {
        let text = rest[..lt].trim();
        if !text.is_empty() {
            out.push(Token::Text(unescape(text)));
        }
        rest = &rest[lt..];
        if rest.starts_with("<!--") {
            rest = rest.find("-->").map(|e| &rest[e + 3..]).unwrap_or("");
            continue;
        }
        // Literal text, used for addresses with `&` in them: no entities, and a `>` does not end it.
        if let Some(body) = rest.strip_prefix("<![CDATA[") {
            let end = body.find("]]>").unwrap_or(body.len());
            let text = body[..end].trim();
            if !text.is_empty() {
                out.push(Token::Text(text.to_string()));
            }
            rest = body.get(end + 3..).unwrap_or("");
            continue;
        }
        let Some(gt) = rest.find('>') else { break };
        let inner = &rest[1..gt];
        rest = &rest[gt + 1..];
        if inner.starts_with('?') || inner.starts_with('!') {
            continue;
        }
        let local = |n: &str| n.rsplit(':').next().unwrap_or(n).to_string();
        if let Some(name) = inner.strip_prefix('/') {
            out.push(Token::Close(local(name.trim())));
            continue;
        }
        let self_closing = inner.ends_with('/');
        let inner = inner.trim_end_matches('/');
        let (name, mut attrs_src) = inner.split_once(char::is_whitespace).unwrap_or((inner, ""));
        let mut attrs = Vec::new();
        while let Some(eq) = attrs_src.find('=') {
            let key = attrs_src[..eq].trim().to_string();
            let after = attrs_src[eq + 1..].trim_start();
            let Some(quote) = after.chars().next().filter(|c| *c == '"' || *c == '\'') else { break };
            let Some(end) = after[1..].find(quote) else { break };
            attrs.push((local(&key), unescape(&after[1..1 + end])));
            attrs_src = &after[end + 2..];
        }
        out.push(Token::Open(Tag { name: local(name), attrs, self_closing }));
    }
    out
}

/// ISO 8601 duration such as `PT1H2M3.5S` (days included), in seconds.
fn iso_duration(s: &str) -> Option<f64> {
    let s = s.strip_prefix('P')?;
    let (days, time) = match s.split_once('T') {
        Some((d, t)) => (d, t),
        None => (s, ""),
    };
    let mut total = 0.0;
    let mut num = String::new();
    for c in days.chars() {
        if c == 'D' {
            total += num.parse::<f64>().ok()? * 86400.0;
            num.clear();
        } else {
            num.push(c);
        }
    }
    num.clear();
    for c in time.chars() {
        let unit = match c {
            'H' => 3600.0,
            'M' => 60.0,
            'S' => 1.0,
            _ => {
                num.push(c);
                continue;
            }
        };
        total += num.parse::<f64>().ok()? * unit;
        num.clear();
    }
    Some(total)
}

// A long timeline is frequently inherited by a dozen qualities.
type Timeline = Arc<Vec<(Option<u64>, u64, i64)>>;

#[derive(Debug, Clone, Default)]
struct Template {
    media: Option<String>,
    init: Option<String>,
    start_number: u64,
    end_number: Option<u64>,
    timescale: u64,
    duration: Option<u64>,
    offset: u64,
    /// (t, d, r) entries of a SegmentTimeline.
    timeline: Timeline,
}

#[derive(Debug, Clone, Default)]
struct SegList {
    start_number: Option<u64>,
    offset: u64,
    duration: Option<u64>,
    timescale: u64,
    init: Option<(String, Option<String>)>,
    media: Arc<Vec<(String, Option<String>)>>,
    timeline: Timeline,
}

/// One representation with everything inherited from its parents.
#[derive(Debug, Clone, Default)]
pub struct Representation {
    pub id: String,
    pub bandwidth: u64,
    pub width: u32,
    pub height: u32,
    pub codecs: String,
    pub(crate) fps: u32,
    pub(crate) transfer: u8,
    pub mime: String,
    /// The language (`lang` of the representation or its adaptation set).
    pub lang: String,
    /// The adaptation set's role: "main", "dub", "commentary", "description", "forced-subtitle", ...
    pub role: String,
    /// Stable selection and human-readable name shared by a camera's qualities.
    pub(crate) view: String,
    pub(crate) angle: String,
    smooth_header: Option<Arc<Vec<u8>>>,
    base: Bases,
    template: Option<Template>,
    list: Option<SegList>,
}

impl Representation {
    pub(crate) fn encoding(&self) -> String {
        format!("{}-{}-{}-{}-{}", self.width, self.height, codec_token(&self.codecs), self.fps, self.transfer)
    }

    pub fn is_video(&self) -> bool {
        self.mime.starts_with("video/") || self.height > 0 && matches!(self.mime.as_str(), "" | "application/mp4" | "application/webm")
    }

    pub fn is_audio(&self) -> bool {
        self.mime.starts_with("audio/")
    }

    /// Subtitles in one file (WebVTT or TTML); subtitles in MP4 parts are not read.
    pub fn is_text(&self) -> bool {
        (self.mime.starts_with("text/") || self.mime == "application/ttml+xml") && self.template.is_none() && self.list.is_none()
    }

    pub(crate) fn is_mp4(&self) -> bool {
        self.mime.ends_with("/mp4") || self.mime.is_empty()
    }

    pub(crate) fn is_webm(&self) -> bool {
        self.mime.ends_with("/webm")
    }

    fn audio_rank(&self) -> (u8, bool, u64) {
        // A language preference alone does not request the commentary
        // or descriptive mix. Rank roles before codec and bitrate.
        let role = match self.role.to_ascii_lowercase().as_str() {
            "main" => 3,
            "" => 2,
            "commentary" | "description" | "descriptive" | "enhanced-audio-intelligibility" => 0,
            _ => 1,
        };
        (role, self.codecs.starts_with("mp4a") || self.codecs.starts_with("opus"), self.bandwidth)
    }

    fn audio_lang(&self) -> &str {
        if self.lang.is_empty() { "und" } else { &self.lang }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Mpd {
    pub duration: f64,
    pub representations: Vec<Representation>,
    pub live: bool,
    /// ContentProtection, PSSH and license metadata of the manifest.
    pub drm: Option<super::drm::DrmInfo>,
    // Each period has a distinct set of alternatives and its own clock.
    period_duration: f64,
    period_id: String,
    period_start: f64,
    period_closed: bool,
    following: Vec<Mpd>,
    update_secs: u64,
    available_seconds: Option<f64>,
}

fn byte_range(spec: Option<&str>) -> Option<(u64, u64)> {
    let (a, b) = spec?.split_once('-')?;
    let start: u64 = a.trim().parse().ok()?;
    let end: u64 = b.trim().parse().ok()?;
    Some((start, end.checked_sub(start)?.checked_add(1)?))
}

// Same milliframes per second and bounded key as playlist_worker.js.
// Names, signed addresses and representation IDs can all change on refresh.
pub(crate) fn frame_milli(value: &str) -> u32 {
    let (rate, divisor) = value.split_once('/').unwrap_or((value, "1"));
    if rate.len() > 16 || divisor.len() > 9 || !rate.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        || !divisor.bytes().all(|b| b.is_ascii_digit()) {
        return 0;
    }
    let fps = rate.parse::<f64>().unwrap_or_default() / divisor.parse::<f64>().unwrap_or_default();
    if fps > 0. && fps <= 1000. { (fps * 1000.).round() as u32 } else { 0 }
}

fn codec_token(codecs: &str) -> String {
    let name = codecs.split(['.', ',']).next().unwrap_or("").trim();
    if name.is_empty() || name.len() > 16 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
        return "any".into();
    }
    name.to_ascii_lowercase()
}

pub(crate) fn encoding_label(codecs: &str, fps: u32, transfer: u8) -> String {
    let codec = codec_token(codecs);
    let label = match codec.as_str() {
        "avc1" | "avc3" | "dvav" | "dva1" => "H.264",
        "hvc1" | "hev1" | "dvhe" | "dvh1" => "HEVC",
        "vp09" | "vp9" => "VP9",
        "vp08" | "vp8" => "VP8",
        "av01" | "dav1" => "AV1",
        "vvc1" | "vvi1" => "VVC",
        _ => "",
    };
    let range = match (codec.as_str(), transfer) {
        ("dvhe" | "dvh1" | "dva1" | "dvav" | "dav1", _) => "Dolby Vision",
        (_, 1) => "SDR",
        (_, 16) => "HDR (PQ)",
        (_, 18) => "HDR (HLG)",
        _ => "",
    };
    let rate = if fps > 0 { format!("{} fps", fps as f64 / 1000.) } else { String::new() };
    [label, &rate, range].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
}

// Some players omit the MIME type on audio renditions, or use the
// generic MP4 container for every track. Never infer audio from a mixed
// codec list, caption codec, image, or conflicting video declaration.
fn track_mime(mime: &str, kind: &str, codecs: &str, sample_rate: &str, height: u32) -> String {
    let mime = mime.trim().to_ascii_lowercase();
    if !matches!(mime.as_str(), "" | "application/mp4" | "application/webm") {
        return mime;
    }
    let codec = codecs.trim().to_ascii_lowercase();
    let audio = !codec.contains(',') && (matches!(codec.split('.').next(),
        Some("mp4a" | "ac-3" | "ec-3" | "ac-4" | "opus" | "vorbis" | "flac" | "alac"))
        || codec.is_empty() && sample_rate.parse::<u32>().is_ok_and(|n| n > 0));
    let video = !codec.contains(',') && sample_rate.parse::<u32>().unwrap_or(0) == 0 &&
        matches!(codec.split('.').next(), Some("avc1" | "avc3" | "hvc1" | "hev1" | "dvh1" | "dvhe" | "dva1" | "dvav"
            | "dav1" | "av01" | "vp8" | "vp08" | "vp9" | "vp09" | "vvc1" | "vvi1" | "mp4v"));
    let family = if mime.ends_with("/webm") || mime.is_empty() && matches!(codec.split('.').next(), Some("opus" | "vorbis" | "vp8" | "vp08" | "vp9" | "vp09")) { "webm" } else { "mp4" };
    match kind {
        "video" => format!("video/{family}"),
        "audio" => format!("audio/{family}"),
        "text" if mime.is_empty() => "text/vtt".into(),
        "image" => "image/unknown".into(),
        "" if video => format!("video/{family}"),
        "" if audio && height == 0 => format!("audio/{family}"),
        _ => mime,
    }
}

/// Parses an MPD; `base` is the manifest address.
pub fn parse(xml: &str, base: &Url) -> Result<Mpd, BoxError> {
    let mpd = inspect(xml, base)?;
    if mpd.live {
        return Err(super::hls::LIVE_STREAM.into());
    }
    Ok(mpd)
}

/// Metadata and explicit recording can inspect dynamic presentations.
pub(crate) fn inspect(xml: &str, base: &Url) -> Result<Mpd, BoxError> {
    if smooth::looks_like(xml) { return smooth::inspect(xml, base); }
    let toks = tokens(xml);
    if !toks.iter().any(|t| matches!(t, Token::Open(tag) if tag.name == "MPD")) {
        return Err("The address is not a DASH manifest".into());
    }
    // DRM metadata stays with the manifest; content keys are resolved before download.
    let drm = super::drm::drm_from_dash(xml);
    let mut mpd = Mpd::default();
    let mut periods = Vec::new();
    // Context stack: (element name, base URL, template, list, adaptation-set attributes).
    #[derive(Default)]
    struct Level {
        first_rep: usize,
        preview: bool,
        transfer: u8,
        component: String,
        viewpoint: String,
        label: String,
        name: String,
        base: Bases,
        template: Option<Template>,
        list: Option<SegList>,
        set: Tag,
        /// The `<Role value>` of an adaptation set.
        role: String,
    }
    let mut stack: Vec<Level> = vec![Level { base: Bases::root(base), ..Default::default() }];
    let mut current: Option<Representation> = None;
    let mut preview_rep = false;
    let mut in_base_url = false;
    let mut in_label = false;
    let display = |s: &str| s.trim().chars().filter(|c| !c.is_control()).take(96).collect::<String>();
    let mut in_timeline = false;
    let mut in_list = false;

    for tok in toks {
        match tok {
            Token::Open(tag) => {
                let parent = stack.last().unwrap();
                // Only clone inherited state when opening a scope. Copying
                // the accumulated timeline at every S tag is quadratic.
                let (base_now, template_now, list_now, set_now) = match tag.name.as_str() {
                    "MPD" | "Period" | "AdaptationSet" | "Representation" | "SegmentTemplate" | "SegmentList" =>
                        (parent.base.child(), parent.template.clone(), parent.list.clone(), parent.set.clone()),
                    _ => Default::default(),
                };
                match tag.name.as_str() {
                    "MPD" => {
                        mpd.live = tag.get("type") == Some("dynamic");
                        mpd.duration = tag.get("mediaPresentationDuration").and_then(iso_duration).unwrap_or(0.0);
                        mpd.update_secs = tag.get("minimumUpdatePeriod").and_then(iso_duration).unwrap_or(2.0).ceil().clamp(1.0, 10.0) as u64;
                        mpd.available_seconds = tag.get("availabilityStartTime")
                            .and_then(|time| chrono::DateTime::parse_from_rfc3339(time).ok())
                            .map(|at| (chrono::Utc::now().timestamp_millis() - at.timestamp_millis()) as f64 / 1000.);
                    }
                    "Period" => {
                        if periods.len() >= 256 {
                            return Err("Too many DASH periods.".into());
                        }
                        periods.push(presentation::Period {
                            first: mpd.representations.len(),
                            start: tag.get("start").and_then(iso_duration),
                            duration: tag.get("duration").and_then(iso_duration),
                            id: tag.get("id").unwrap_or_default().to_owned(),
                        });
                    }
                    "BaseURL" => in_base_url = !tag.self_closing,
                    "ContentComponent" if current.is_none() && parent.name == "AdaptationSet" => {
                        if let Some(kind) = tag.get("contentType") {
                            let field = &mut stack.last_mut().unwrap().component;
                            if field.is_empty() { *field = kind.to_owned(); }
                            else if field != kind { *field = "mixed".into(); }
                        }
                    }
                    "EssentialProperty" | "SupplementalProperty" if tag.get("schemeIdUri").is_some_and(|scheme| {
                        matches!(scheme.trim_end_matches('/').to_ascii_lowercase().as_str(),
                            "http://dashif.org/guidelines/trickmode" | "https://dashif.org/guidelines/trickmode"
                            | "http://dashif.org/guidelines/thumbnail_tile" | "https://dashif.org/guidelines/thumbnail_tile")
                    }) => {
                        if current.is_some() { preview_rep = true; }
                        else if parent.name == "AdaptationSet" { stack.last_mut().unwrap().preview = true; }
                    }
                    "EssentialProperty" | "SupplementalProperty" if tag.get("schemeIdUri")
                        .is_some_and(|s| s.eq_ignore_ascii_case("urn:mpeg:mpegB:cicp:TransferCharacteristics")) => {
                        if let Some(value @ (1 | 16 | 18)) = tag.get("value").and_then(|v| v.parse().ok()) {
                            if let Some(rep) = current.as_mut() { rep.transfer = value; }
                            else if parent.name == "AdaptationSet" { stack.last_mut().unwrap().transfer = value; }
                        }
                    }
                    "Viewpoint" if current.is_none() && parent.name == "AdaptationSet" && parent.viewpoint.is_empty() => {
                        stack.last_mut().unwrap().viewpoint = display(tag.get("value").unwrap_or(""));
                    }
                    "Label" if current.is_none() && parent.name == "AdaptationSet" && parent.label.is_empty() => {
                        in_label = !tag.self_closing;
                    }
                    "Role" if current.is_none() => {
                        stack.last_mut().unwrap().role = tag.get("value").unwrap_or("").to_string();
                    }
                    "SegmentTimeline" | "S" if tag.name == "SegmentTimeline" || in_timeline => {
                        let level = stack.last_mut().unwrap();
                        let target = if in_list {
                            current.as_mut().and_then(|c| c.list.as_mut()).or(level.list.as_mut()).map(|l| &mut l.timeline)
                        } else {
                            current.as_mut().and_then(|c| c.template.as_mut()).or(level.template.as_mut()).map(|t| &mut t.timeline)
                        };
                        let Some(timeline) = target else { continue };
                        if tag.name == "SegmentTimeline" {
                            in_timeline = !tag.self_closing;
                            *timeline = Timeline::default();
                        } else {
                            let invalid = |_| "Invalid DASH segment timing.";
                            let t = tag.get("t").map(str::parse).transpose().map_err(invalid)?;
                            let d = tag.get("d").ok_or("Missing DASH segment duration.")?.parse().map_err(invalid)?;
                            let r = tag.get("r").map(str::parse).transpose().map_err(invalid)?.unwrap_or(0);
                            if timeline.len() >= 200_000 { return Err("Too many DASH timeline entries.".into()); }
                            Arc::make_mut(timeline).push((t, d, r));
                        }
                    }
                    "SegmentTemplate" => {
                        let inherited = current.as_ref().and_then(|c| c.template.clone()).or_else(|| template_now.clone())
                            .unwrap_or_else(|| Template { start_number: 1, ..Default::default() });
                        let number = |key| tag.get(key).map(str::parse::<u64>).transpose().map_err(|_| "Invalid DASH segment number.");
                        let tpl = Template {
                            media: tag.get("media").map(str::to_string).or(inherited.media),
                            init: tag.get("initialization").map(str::to_string).or(inherited.init),
                            start_number: number("startNumber")?.unwrap_or(inherited.start_number),
                            end_number: number("endNumber")?.or(inherited.end_number),
                            timescale: tag.get("timescale").and_then(|v| v.parse().ok()).unwrap_or(if inherited.timescale == 0 { 1 } else { inherited.timescale }),
                            duration: tag.get("duration").and_then(|v| v.parse().ok()).or(inherited.duration),
                            offset: tag.get("presentationTimeOffset").and_then(|n| n.parse().ok()).unwrap_or(inherited.offset),
                            timeline: inherited.timeline,
                        };
                        match current.as_mut() {
                            Some(rep) => { rep.template = Some(tpl); rep.list = None; }
                            None => {
                                let level = stack.last_mut().unwrap();
                                level.template = Some(tpl);
                                level.list = None;
                            }
                        }
                    }
                    "SegmentList" => {
                        in_list = !tag.self_closing;
                        let mut list = current.as_ref().and_then(|r| r.list.clone()).or(list_now).unwrap_or_default();
                        list.start_number = tag.get("startNumber").and_then(|n| n.parse().ok()).or(list.start_number);
                        list.offset = tag.get("presentationTimeOffset").and_then(|n| n.parse().ok()).unwrap_or(list.offset);
                        list.duration = tag.get("duration").and_then(|n| n.parse().ok()).or(list.duration);
                        list.timescale = tag.get("timescale").and_then(|n| n.parse().ok()).unwrap_or(list.timescale.max(1));
                        if !tag.self_closing { list.media = Arc::default(); }
                        match current.as_mut() {
                            Some(rep) => { rep.list = Some(list); rep.template = None; }
                            None => {
                                let level = stack.last_mut().unwrap();
                                level.list = Some(list);
                                level.template = None;
                            }
                        }
                        continue;
                    }
                    "Initialization" => {
                        let entry = Some((tag.get("sourceURL").unwrap_or("").to_string(), tag.get("range").map(str::to_string)));
                        let list = current.as_mut().and_then(|c| c.list.as_mut()).or(stack.last_mut().unwrap().list.as_mut());
                        if let (Some(list), Some(entry)) = (list, entry) {
                            list.init = Some(entry);
                        }
                    }
                    "SegmentURL" => {
                        let entry = (tag.get("media").unwrap_or("").to_string(), tag.get("mediaRange").map(str::to_string));
                        if let Some(list) = current.as_mut().and_then(|c| c.list.as_mut()).or(stack.last_mut().unwrap().list.as_mut()) {
                            if list.media.len() >= 200_000 { return Err("Too many DASH media segments.".into()); }
                            Arc::make_mut(&mut list.media).push(entry);
                        }
                    }
                    "AdaptationSet" => {
                        if !tag.self_closing {
                            stack.push(Level { name: tag.name.clone(), base: base_now, template: template_now, list: list_now, set: tag.clone(), first_rep: mpd.representations.len(), ..Default::default() });
                        }
                        continue;
                    }
                    "Representation" => {
                        if mpd.representations.len() >= 4096 { return Err("Too many DASH tracks.".into()); }
                        let attr = |k: &str| tag.get(k).or(set_now.get(k)).unwrap_or("").to_string();
                        let height = attr("height").parse().unwrap_or(0);
                        let codecs = attr("codecs");
                        let kind = tag.get("contentType").or(set_now.get("contentType")).unwrap_or(&parent.component);
                        let mime = track_mime(&attr("mimeType"), kind, &codecs, &attr("audioSamplingRate"), height);
                        preview_rep = false;
                        current = Some(Representation {
                            id: attr("id"),
                            bandwidth: attr("bandwidth").parse().unwrap_or(0),
                            width: attr("width").parse().unwrap_or(0),
                            height,
                            codecs,
                            fps: frame_milli(&attr("frameRate")),
                            transfer: 0,
                            mime,
                            lang: attr("lang"),
                            role: stack.last().map(|l| l.role.clone()).unwrap_or_default(),
                            view: String::new(),
                            angle: String::new(),
                            smooth_header: None,
                            base: base_now,
                            template: template_now,
                            list: list_now,
                        });
                        if tag.self_closing {
                            mpd.representations.extend(current.take());
                        }
                        continue;
                    }
                    _ => {}
                }
                if !tag.self_closing && matches!(tag.name.as_str(), "MPD" | "Period") {
                    stack.push(Level { name: tag.name.clone(), base: base_now, template: template_now, list: list_now, set: set_now, ..Default::default() });
                }
            }
            Token::Text(text) if in_base_url => {
                match current.as_mut() {
                    Some(rep) => rep.base.add(&text),
                    None => stack.last_mut().unwrap().base.add(&text),
                }
            }
            Token::Text(text) if in_label => {
                stack.last_mut().unwrap().label = display(&text);
                in_label = false;
            }
            Token::Text(_) => {}
            Token::Close(name) => match name.as_str() {
                "BaseURL" => in_base_url = false,
                "Label" => in_label = false,
                "SegmentTimeline" => in_timeline = false,
                "SegmentList" => in_list = false,
                "Representation" => mpd.representations.extend(current.take().filter(|_| !preview_rep)),
                "AdaptationSet" | "Period" | "MPD" if stack.len() > 1 && stack.last().is_some_and(|l| l.name == name) => {
                    let scope = stack.pop().unwrap();
                    if scope.preview {
                        mpd.representations.truncate(scope.first_rep);
                        continue;
                    }
                    if name == "AdaptationSet" && scope.transfer != 0 {
                        for rep in &mut mpd.representations[scope.first_rep..] {
                            if rep.transfer == 0 && rep.is_video() { rep.transfer = scope.transfer; }
                        }
                    }
                    if name == "AdaptationSet" && !scope.component.is_empty() {
                        // The content declaration may follow the representations.
                        for rep in &mut mpd.representations[scope.first_rep..] {
                            if matches!(rep.mime.as_str(), "" | "application/mp4" | "application/webm") {
                                rep.mime = track_mime(&rep.mime, &scope.component, &rep.codecs, "", rep.height);
                            }
                        }
                    }
                    if name == "AdaptationSet" && (!scope.viewpoint.is_empty() || !scope.label.is_empty()) {
                        let view = if scope.viewpoint.is_empty() { format!("l:{}", scope.label) } else { format!("v:{}", scope.viewpoint) };
                        let label = if scope.label.is_empty() { format!("Camera {}", scope.viewpoint) } else { scope.label };
                        for rep in mpd.representations[scope.first_rep..].iter_mut().filter(|r| r.is_video()) {
                            rep.view.clone_from(&view);
                            rep.angle.clone_from(&label);
                        }
                    }
                }
                _ => {}
            },
        }
    }
    mpd = mpd.split_periods(periods)?;
    mpd.drm = drm;
    for period in &mut mpd.following {
        period.drm = mpd.drm.clone();
    }
    // The fragment describes a local selection. It never changes the HTTP request.
    if base.fragment().is_some_and(|s| s.split('&').any(|pair| pair == "format=webm")) {
        mpd.select_webm();
    }
    let fragment = base.fragment().unwrap_or_default();
    if let Some((_, encoding)) = url::form_urlencoded::parse(fragment.as_bytes()).find(|(k, _)| k == "encoding") {
        let webm = fragment.split('&').any(|s| s == "format=webm");
        mpd.representations.retain(|r| !r.is_video() || r.is_webm() == webm && r.encoding() == encoding);
        if !mpd.representations.iter().any(|r| r.is_video()) {
            return Err("The selected DASH encoding is no longer available.".into());
        }
    }
    let mut fields = url::form_urlencoded::parse(fragment.as_bytes());
    if let Some((_, view)) = fields.find(|(key, _)| key == "view") {
        mpd.representations.retain(|r| !r.is_video() || r.view == view);
        if !mpd.representations.iter().any(|r| r.is_video()) {
            return Err("The selected DASH camera is no longer available.".into());
        }
    }
    Ok(mpd)
}

/// Fills `$Identifier$` and `$Identifier%0Nd$` placeholders.
fn fill(template: &str, rep: &Representation, number: u64, time: u64) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find('$') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('$') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let token = &after[..end];
        let (name, format) = token.split_once('%').unwrap_or((token, ""));
        let value = match name {
            "" => Some("$".to_string()),
            "RepresentationID" => Some(rep.id.clone()),
            "Bandwidth" => Some(rep.bandwidth.to_string()),
            "Number" => Some(number.to_string()),
            "Time" => Some(time.to_string()),
            _ => None,
        };
        match value {
            Some(v) => {
                let width = format.trim_start_matches('0').trim_end_matches('d').parse::<usize>().unwrap_or(0).min(32);
                out.push_str(&format!("{:0>width$}", v, width = width));
            }
            None => out.push_str(&format!("${}$", token)),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

impl Mpd {
    /// Switch a mixed manifest to its WebM alternatives. Do not turn a video
    /// with sound into a silent file when only MP4 audio is available.
    pub(crate) fn select_webm(&mut self) -> bool {
        let reps = &self.representations;
        if !reps.iter().any(|r| r.is_video() && r.is_mp4())
            || !reps.iter().any(|r| r.is_video() && r.is_webm() && self.fits_periods(r))
            || (reps.iter().any(|r| r.is_audio() && r.is_mp4()) && !reps.iter().any(|r| r.is_audio() && r.is_webm() && self.fits_periods(r)))
        {
            return false;
        }
        self.representations.retain(|r| !r.is_video() || r.is_webm());
        true
    }

    /// Segment addresses of one representation.
    pub fn playlist(&self, rep: &Representation) -> Result<MediaPlaylist, BoxError> {
        self.presentation_playlist(rep)
    }

    /// One playable representation per language and role, in manifest order.
    /// Both the downloader and the dialog use these same bitrates.
    fn audio_choices(&self, webm: bool) -> Vec<&Representation> {
        // Prefer the native pair. If only the other container carries
        // sound, use the FFmpeg Matroska path instead of saving silently.
        let compatible = |r: &&Representation| r.is_audio() && self.fits_periods(r);
        let use_webm = if self.representations.iter().filter(compatible).any(|r| if webm { r.is_webm() } else { r.is_mp4() }) {
            webm
        } else {
            !webm
        };
        let mut indices = HashMap::new();
        let mut choices: Vec<&Representation> = Vec::new();
        for r in self.representations.iter().filter(compatible).filter(|r| if use_webm { r.is_webm() } else { r.is_mp4() }) {
            let i = *indices.entry((r.audio_lang(), &r.role)).or_insert(choices.len());
            if i == choices.len() {
                choices.push(r);
            } else if r.audio_rank() > choices[i].audio_rank() {
                choices[i] = r;
            }
        }
        choices
    }

    /// Best MP4 video (closest to `height` when given) and best MP4 audio;
    /// WebM video and audio when the manifest has no MP4 video. The audio is
    /// in the first of `langs` ("es" or "es:commentary") that the manifest
    /// has, else in its main language.
    pub fn choose(&self, height: Option<u32>, langs: &[String]) -> Result<(&Representation, Option<&Representation>), BoxError> {
        self.choose_view(height, langs, None)
    }

    pub(crate) fn choose_view(&self, height: Option<u32>, langs: &[String], view: Option<&str>)
        -> Result<(&Representation, Option<&Representation>), BoxError> {
        self.choose_encoding(height, langs, view, None)
    }

    pub(crate) fn choose_encoding(&self, height: Option<u32>, langs: &[String], view: Option<&str>, encoding: Option<&str>)
        -> Result<(&Representation, Option<&Representation>), BoxError> {
        let camera = |r: &Representation| r.is_video() && view.is_none_or(|v| v == r.view)
            && encoding.is_none_or(|key| key == r.encoding());
        let mut webm = false;
        let mut videos: Vec<&Representation> = self.representations.iter().filter(|r| camera(r) && r.is_mp4()).collect();
        if videos.is_empty() {
            webm = true;
            videos = self.representations.iter().filter(|r| camera(r) && r.is_webm()).collect();
        }
        if videos.is_empty() {
            return Err(if self.representations.iter().any(|r| r.is_video()) {
                "The DASH video is neither MP4 nor WebM".into()
            } else {
                "The DASH manifest has no video".into()
            });
        }
        videos.retain(|r| self.fits_periods(r));
        if videos.is_empty() && !webm {
            webm = true;
            videos = self.representations.iter().filter(|r| camera(r) && r.is_webm() && self.fits_periods(r)).collect();
        }
        if videos.is_empty() {
            return Err("No compatible video track spans every DASH period.".into());
        }
        // The closest height (the best bitrate among equals), or the largest.
        let video = match height {
            Some(h) => videos.iter().min_by_key(|r| (r.height.abs_diff(h), std::cmp::Reverse(r.bandwidth))),
            None => videos.iter().max_by_key(|r| (r.height, r.bandwidth)),
        }
        .copied()
        .ok_or("The DASH manifest has no video")?;
        let audios = self.audio_choices(webm);
        if self.multi_period() && audios.is_empty() &&
            self.following.iter().chain(std::iter::once(self)).any(|p| p.representations.iter().any(|r| r.is_audio())) {
            return Err("No compatible audio track spans every DASH period.".into());
        }
        let wanted = langs.iter().find_map(|w| {
            let (lang, role) = w.split_once(':').map_or((w.as_str(), None), |(l, r)| (l, Some(r)));
            audios.iter().copied()
                .filter(|r| role.is_none_or(|ro| r.role.eq_ignore_ascii_case(ro)))
                .filter_map(|r| {
                    let score = tracks::score(&Track { lang: r.audio_lang().into(), ..Default::default() }, lang);
                    (score > 0).then_some((score, r))
                })
                .max_by_key(|(score, r)| {
                    let (role, codec, bandwidth) = r.audio_rank();
                    (role, *score, codec, bandwidth)
                })
                .map(|(_, r)| r)
        });
        let audio = wanted.or_else(|| audios.into_iter().max_by_key(|r| r.audio_rank()));
        Ok((video, audio))
    }

    /// The audio languages and the subtitle files of the manifest (for the
    /// video that `choose` takes). An audio track's address is "lang" or
    /// "lang:role", for the `#audio=` choice.
    pub fn tracks(&self, height: Option<u32>) -> StreamTracks {
        self.tracks_for(height, &[])
    }

    pub(crate) fn tracks_for(&self, height: Option<u32>, langs: &[String]) -> StreamTracks {
        use crate::core::video::discover::estimate;
        let Ok((video, selected)) = self.choose(height, langs) else { return StreamTracks::default() };
        let mut out = StreamTracks { live: self.live, ..Default::default() };
        let duration_ms = (self.duration * 1000.).round() as u64;
        let audios = self.audio_choices(video.is_webm());
        // Several roles of one language need the role in the choice.
        let mut roles = HashMap::new();
        for r in &audios {
            *roles.entry(r.audio_lang()).or_insert(0) += 1;
        }
        for r in audios {
            let lang = r.audio_lang();
            let id = if roles[lang] > 1 { format!("{}:{}", lang, r.role) } else { lang.to_owned() };
            let mut name = if r.lang.is_empty() { "Unknown language".to_owned() } else { tracks::language_name(lang) };
            if !r.role.is_empty() && !r.role.eq_ignore_ascii_case("main") {
                name = format!("{} ({})", name, r.role);
            }
            let download_estimate = estimate(self.presentation_bandwidth(video, Some(r)), duration_ms);
            if selected.is_some_and(|a| std::ptr::eq(a, r)) {
                out.selected_audio = Some(out.audio.len());
            }
            out.audio.push(Track {
                name, lang: r.lang.clone(), url: id, default: r.role.eq_ignore_ascii_case("main"),
                download_estimate, ..Default::default()
            });
        }
        if out.audio.len() < 2 {
            out.audio.clear(); // nothing to choose
            out.selected_audio = None;
        }
        // An isolated caption file in one period is not a complete subtitle.
        if self.live || !self.following.is_empty() {
            return out;
        }
        for r in self.representations.iter().filter(|r| r.is_text()) {
            let Some(url) = r.base.first() else { continue };
            if out.subtitles.iter().any(|t| t.url == url.as_str()) {
                continue;
            }
            let forced = r.role.to_ascii_lowercase().contains("forced");
            out.subtitles.push(Track { name: tracks::language_name(&r.lang), lang: r.lang.clone(), url: url.to_string(), forced, ..Default::default() });
        }
        out
    }
}

/// The choices in a manifest address' fragment: `#height=720&audio=es`.
pub fn fragment_choice(url: &Url) -> (Option<u32>, Option<String>) {
    let (mut height, mut audio) = (None, None);
    for pair in url.fragment().unwrap_or("").split('&') {
        match pair.split_once('=') {
            Some(("height", h)) => height = h.parse().ok(),
            Some(("audio", a)) if !a.is_empty() => audio = Some(a.to_string()),
            _ => {}
        }
    }
    (height, audio)
}

/// Look only at the document element. A page can contain an unrelated
/// XML sample, script or comment even before the player is mounted.
pub(crate) fn document_element(text: &str) -> Option<&str> {
    let mut rest = text.trim_start_matches('\u{feff}').trim_start();
    for _ in 0..32 {
        if let Some(body) = rest.strip_prefix("<?") {
            rest = body.split_once("?>")?.1.trim_start();
        } else if let Some(body) = rest.strip_prefix("<!--") {
            rest = body.split_once("-->")?.1.trim_start();
        } else if let Some(body) = rest.strip_prefix("<!DOCTYPE") {
            rest = body.split_once('>')?.1.trim_start();
        } else {
            let name = rest.strip_prefix('<')?.split([' ', '\t', '\r', '\n', '>', '/']).next()?;
            return name.rsplit(':').next();
        }
    }
    None
}

pub(crate) fn adaptive_manifest(text: &str) -> bool {
    matches!(document_element(text), Some("MPD" | "SmoothStreamingMedia"))
}

/// True when the text is a DASH manifest.
pub fn looks_like_mpd(text: &str) -> bool {
    document_element(text) == Some("MPD")
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEMPLATE_MPD: &str = r#"<?xml version="1.0"?>
<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" mediaPresentationDuration="PT10S" type="static">
  <!-- comment -->
  <Period>
    <BaseURL>media/</BaseURL>
    <AdaptationSet mimeType="video/mp4" contentType="video">
      <SegmentTemplate timescale="1000" duration="4000" startNumber="1"
        initialization="$RepresentationID$/init.mp4" media="$RepresentationID$/seg-$Number%05d$.m4s"/>
      <Representation id="v720" bandwidth="2000000" width="1280" height="720" codecs="avc1.64001f"/>
      <Representation id="v360" bandwidth="600000" width="640" height="360" codecs="avc1.4d401e"/>
    </AdaptationSet>
    <AdaptationSet contentType="audio" mimeType="audio/mp4" lang="en">
      <Representation id="a128" bandwidth="128000" codecs="mp4a.40.2">
        <SegmentTemplate timescale="48000" initialization="a/init.mp4" media="a/$Time$.m4s">
          <SegmentTimeline><S t="0" d="192000" r="1"/><S d="96000"/></SegmentTimeline>
        </SegmentTemplate>
      </Representation>
    </AdaptationSet>
  </Period>
</MPD>"#;

    #[test]
    fn template_numbers_and_timeline() {
        let base = Url::parse("https://cdn.example.com/vod/manifest.mpd").unwrap();
        let mpd = parse(TEMPLATE_MPD, &base).unwrap();
        assert_eq!(mpd.duration, 10.0);
        assert_eq!(mpd.representations.len(), 3);
        let (video, audio) = mpd.choose(None, &[]).unwrap();
        assert_eq!(video.id, "v720");
        let v = mpd.playlist(video).unwrap();
        assert_eq!(v.init.unwrap().url, "https://cdn.example.com/vod/media/v720/init.mp4");
        assert_eq!(v.segments.len(), 3, "10 s in 4 s segments");
        assert_eq!(v.segments[2].url, "https://cdn.example.com/vod/media/v720/seg-00003.m4s");
        let a = mpd.playlist(audio.unwrap()).unwrap();
        let urls: Vec<&str> = a.segments.iter().map(|s| s.url.rsplit('/').next().unwrap()).collect();
        assert_eq!(urls, vec!["0.m4s", "192000.m4s", "384000.m4s"]);
        assert_eq!(mpd.choose(Some(360), &[]).unwrap().0.id, "v360");
    }

    #[test]
    fn single_file_and_segment_list() {
        let xml = r#"<MPD mediaPresentationDuration="PT1M0.5S"><Period>
          <AdaptationSet mimeType="video/mp4"><Representation id="1" bandwidth="1" height="480">
            <BaseURL>https://x.example/v480.mp4</BaseURL><SegmentBase indexRange="800-1500"><Initialization range="0-799"/></SegmentBase>
          </Representation></AdaptationSet>
          <AdaptationSet mimeType="audio/mp4"><Representation id="2" bandwidth="1">
            <BaseURL>audio.mp4</BaseURL>
            <SegmentList><Initialization sourceURL="audio.mp4" range="0-99"/>
              <SegmentURL mediaRange="100-199"/><SegmentURL mediaRange="200-299"/></SegmentList>
          </Representation></AdaptationSet></Period></MPD>"#;
        let mpd = parse(xml, &Url::parse("https://x.example/m/a.mpd").unwrap()).unwrap();
        assert_eq!(mpd.duration, 60.5);
        let (video, audio) = mpd.choose(None, &[]).unwrap();
        let v = mpd.playlist(video).unwrap();
        assert!(v.init.is_none());
        assert_eq!(v.segments[0].url, "https://x.example/v480.mp4");
        let a = mpd.playlist(audio.unwrap()).unwrap();
        assert_eq!(a.init.as_ref().unwrap().byte_range, Some((0, 100)));
        assert_eq!(a.segments.len(), 2);
        assert_eq!(a.segments[1].url, "https://x.example/m/audio.mp4");
        assert_eq!(a.segments[1].byte_range, Some((200, 100)));
    }

    #[test]
    fn cdata_addresses_and_live_manifests() {
        // The address has `&` and `>` in it, so the manifest gives it as literal text.
        let xml = r#"<MPD mediaPresentationDuration="PT8S"><Period><AdaptationSet mimeType="video/mp4">
          <Representation id="1" bandwidth="1" height="720">
            <BaseURL><![CDATA[https://cdn.example/v.mp4?sig=a>b&exp=9]]></BaseURL>
          </Representation></AdaptationSet></Period></MPD>"#;
        let base = Url::parse("https://x.example/a.mpd").unwrap();
        let mpd = parse(xml, &base).unwrap();
        let (video, _) = mpd.choose(None, &[]).unwrap();
        assert_eq!(mpd.playlist(video).unwrap().segments[0].url, "https://cdn.example/v.mp4?sig=a%3Eb&exp=9");

        let live = r#"<MPD type="dynamic" minimumUpdatePeriod="PT2S"><Period><AdaptationSet mimeType="video/mp4">
          <SegmentTemplate timescale="1" duration="2" media="s-$Number$.m4s" initialization="i.mp4"/>
          <Representation id="1" bandwidth="1" height="720"/></AdaptationSet></Period></MPD>"#;
        assert_eq!(parse(live, &base).unwrap_err().to_string(), crate::core::hls::LIVE_STREAM);
    }

    #[test]
    fn drm_metadata_is_kept_and_webm_pairs_with_webm_audio() {
        let base = Url::parse("https://x/a.mpd").unwrap();
        let protected = parse(
            r#"<MPD mediaPresentationDuration="PT10S"><Period><AdaptationSet mimeType="video/mp4"><ContentProtection schemeIdUri="urn:mpeg:dash:mp4protection:2011" value="cenc"/><ContentProtection schemeIdUri="urn:uuid:EDEF8BA9-79D6-4ACE-A3C8-27DCD51D21ED"><cenc:pssh>AAAA</cenc:pssh></ContentProtection><ContentProtection schemeIdUri="urn:test"><dashif:Laurl>https://lic.example/wv</dashif:Laurl></ContentProtection><Representation id="v" height="720" bandwidth="1"/></AdaptationSet></Period></MPD>"#,
            &base,
        )
        .unwrap();
        let drm = protected.drm.as_ref().unwrap();
        assert_eq!(drm.system, "widevine");
        assert_eq!(drm.scheme, "cenc");
        assert_eq!(drm.pssh, vec!["AAAA"]);
        assert_eq!(drm.license_url, "https://lic.example/wv");
        assert!(protected.playlist(&protected.representations[0]).unwrap().drm.is_some());
        assert!(parse(r#"<MPD><Period><AdaptationSet><ContentProtection schemeIdUri="urn:x"/></AdaptationSet></Period></MPD>"#, &base).is_ok());
        let webm = parse(
            r#"<MPD><Period><AdaptationSet mimeType="video/webm"><Representation id="1" height="720"/></AdaptationSet><AdaptationSet mimeType="audio/mp4"><Representation id="a" codecs="mp4a.40.2"/></AdaptationSet><AdaptationSet mimeType="audio/webm"><Representation id="o" codecs="opus" bandwidth="1"/><Representation id="v" codecs="vorbis" bandwidth="9"/></AdaptationSet></Period></MPD>"#,
            &base,
        )
        .unwrap();
        let (video, audio) = webm.choose(None, &[]).unwrap();
        assert_eq!((video.id.as_str(), audio.unwrap().id.as_str()), ("1", "o"));
    }
    #[test]
    fn each_audio_option_keeps_its_own_representation_and_size() {
        let xml = r#"<MPD mediaPresentationDuration="PT8S"><Period>
          <AdaptationSet mimeType="video/mp4"><Representation height="720" bandwidth="800000"/></AdaptationSet>
          <AdaptationSet mimeType="audio/mp4" lang="en-US"><Representation bandwidth="256000"/></AdaptationSet>
          <AdaptationSet mimeType="audio/mp4" lang="en">
            <Representation codecs="ac-3" bandwidth="512000"/>
            <Representation codecs="mp4a.40.2" bandwidth="64000"/>
            <Representation codecs="mp4a.40.2" bandwidth="128000"/>
          </AdaptationSet>
          <AdaptationSet mimeType="audio/mp4" lang="en"><Role value="description"/><Representation bandwidth="96000"/></AdaptationSet>
          <AdaptationSet mimeType="audio/mp4"><Role value="main"/><Representation bandwidth="112000"/></AdaptationSet>
        </Period></MPD>"#;
        let mpd = parse(xml, &Url::parse("https://example.org/index.mpd").unwrap()).unwrap();
        let found = mpd.tracks(None);
        assert_eq!(found.selected_audio, Some(3));
        assert_eq!(mpd.tracks_for(None, &["en".into()]).selected_audio, Some(1));
        assert_eq!(found.audio.len(), 4);
        for (track, rate) in found.audio.iter().zip([256000, 128000, 96000, 112000]) {
            let (_, audio) = mpd.choose(None, std::slice::from_ref(&track.url)).unwrap();
            assert_eq!(audio.unwrap().bandwidth, rate);
            assert_eq!(track.download_estimate, Some(800000 + rate));
        }
    }

    #[test]
    fn language_alone_keeps_the_main_dash_mix_before_codec_or_rate() {
        let base = Url::parse("https://media.example/title.mpd").unwrap();
        let xml = r#"<MPD mediaPresentationDuration="PT10S"><Period>
          <AdaptationSet mimeType="video/mp4"><Representation id="v" bandwidth="800000" height="720"/></AdaptationSet>
          <AdaptationSet mimeType="audio/mp4" lang="en"><Role value="commentary"/>
            <Representation id="director" codecs="mp4a.40.2" bandwidth="192000"/></AdaptationSet>
          <AdaptationSet mimeType="audio/mp4" lang="en"><Role value="main"/>
            <Representation id="film" codecs="ac-3" bandwidth="128000"/></AdaptationSet>
          <AdaptationSet mimeType="audio/mp4" lang="en"><Role value="description"/>
            <Representation id="ad" codecs="mp4a.40.2" bandwidth="256000"/></AdaptationSet>
        </Period></MPD>"#;
        for text in [xml.to_string(), xml.replace(r#"<Role value="main"/>"#, ""),
            xml.replace(r#"lang="en"><Role value="main""#, r#"lang="en-GB"><Role value="main""#)] {
            let mpd = parse(&text, &base).unwrap();
            for (wish, id) in [("en", "film"), ("it", "film"), ("en:commentary", "director"), ("en:description", "ad")] {
                assert_eq!(mpd.choose(None, &[wish.to_string()]).unwrap().1.unwrap().id, id);
            }
            let tracks = mpd.tracks_for(None, &["en".into()]);
            assert_eq!(tracks.selected_audio, Some(1));
            assert_eq!(tracks.audio[1].download_estimate, Some(1_160_000));
        }
    }

    #[test]
    fn audio_languages_roles_and_subtitle_files() {
        let xml = r#"<MPD mediaPresentationDuration="PT60S"><Period>
          <AdaptationSet mimeType="video/mp4"><Representation id="v" bandwidth="900" height="720"/></AdaptationSet>
          <AdaptationSet mimeType="audio/mp4" lang="en"><Role schemeIdUri="urn:mpeg:dash:role:2011" value="main"/>
            <Representation id="en" codecs="mp4a.40.2" bandwidth="128"/></AdaptationSet>
          <AdaptationSet mimeType="audio/mp4" lang="en"><Role schemeIdUri="urn:mpeg:dash:role:2011" value="description"/>
            <Representation id="en-ad" codecs="mp4a.40.2" bandwidth="96"/></AdaptationSet>
          <AdaptationSet mimeType="audio/mp4" lang="deu"><Role schemeIdUri="urn:mpeg:dash:role:2011" value="dub"/>
            <Representation id="de" codecs="mp4a.40.2" bandwidth="256"/></AdaptationSet>
          <AdaptationSet mimeType="text/vtt" lang="en"><Representation id="s1"><BaseURL>subs/en.vtt</BaseURL></Representation></AdaptationSet>
          <AdaptationSet contentType="text" mimeType="application/ttml+xml" lang="fr"><Role schemeIdUri="urn:mpeg:dash:role:2011" value="forced-subtitle"/>
            <Representation id="s2"><BaseURL>subs/fr.ttml</BaseURL></Representation></AdaptationSet>
          <AdaptationSet mimeType="application/mp4" codecs="stpp" lang="es"><SegmentTemplate media="s3-$Number$.m4s" duration="2" startNumber="1"/>
            <Representation id="s3" bandwidth="1"/></AdaptationSet>
        </Period></MPD>"#;
        let mpd = parse(xml, &Url::parse("https://x/m/a.mpd").unwrap()).unwrap();
        let ids = |langs: &[&str]| mpd.choose(None, &langs.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap().1.unwrap().id.clone();
        assert_eq!(ids(&[]), "en", "the main role, not the larger dub");
        assert_eq!(ids(&["de"]), "de", "a two-letter wish finds the three-letter code");
        assert_eq!(ids(&["german"]), "de", "a language name");
        assert_eq!(ids(&["en:description"]), "en-ad");
        assert_eq!(ids(&["it", "en"]), "en");
        let tracks = mpd.tracks(None);
        assert_eq!(tracks.selected_audio, Some(0));
        assert_eq!(mpd.tracks_for(None, &["en:description".into()]).selected_audio, Some(1));
        assert_eq!(mpd.tracks_for(None, &["de".into()]).selected_audio, Some(2));
        assert_eq!(tracks.audio.iter().map(|t| t.download_estimate).collect::<Vec<_>>(), [Some(7710), Some(7470), Some(8670)]);
        let audio: Vec<(&str, &str)> = tracks.audio.iter().map(|t| (t.name.as_str(), t.url.as_str())).collect();
        assert_eq!(audio, vec![("English", "en:main"), ("English (description)", "en:description"), ("German (dub)", "deu")]);
        let subs: Vec<(&str, bool)> = tracks.subtitles.iter().map(|t| (t.url.as_str(), t.forced)).collect();
        assert_eq!(subs, vec![("https://x/m/subs/en.vtt", false), ("https://x/m/subs/fr.ttml", true)], "MP4 subtitle parts are left out");
        assert_eq!(fragment_choice(&Url::parse("https://x/a.mpd#height=720&audio=en:description").unwrap()), (Some(720), Some("en:description".into())));
        assert_eq!(fragment_choice(&Url::parse("https://x/a.mpd#height=480").unwrap()), (Some(480), None));
    }
}
