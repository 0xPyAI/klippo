//! Read declarative media only. Ignore script bodies except for JSON-LD.
use std::collections::HashSet;

use serde_json::Value;
use url::Url;

use super::discover::{media_extension, related, title, variant, Video, MAX_ENTRIES};
use super::Media;
use crate::core::site_grabber::{attributes, decode_entities, find_ignore_case, url_type};

type Attrs = [(String, String)];

fn get<'a>(attrs: &'a Attrs, key: &str) -> &'a str {
    attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str()).unwrap_or("").trim()
}

fn source(v: &mut Video, base: &Url, attrs: &Attrs, audio: bool) {
    if v.variants.len() >= 128 {
        return;
    }
    let Some(url) = related(base, get(attrs, "src")).or_else(|| related(base, get(attrs, "data-src"))) else {
        return;
    };
    let mut choice = variant(url, audio);
    let mime = get(attrs, "type").to_ascii_lowercase();
    if super::discover::manifest_type(&mime) {
        choice.stream = true;
    }
    if mime.starts_with("audio/") {
        choice.audio_only = true;
    }
    if mime.contains("webm") {
        choice.ext = "webm".into();
    }
    if mime.contains("audio/mpeg") {
        choice.ext = "mp3".into();
    }
    for key in ["height", "data-height", "res", "size", "label", "data-quality"] {
        if let Ok(height) = get(attrs, key).trim_end_matches(['p', 'P']).parse::<u32>() {
            choice.height = height;
            break;
        }
    }
    choice.bytes = get(attrs, "data-size").parse().ok();
    v.variants.push(choice);
}

fn iso_time(s: &str) -> u64 {
    let Some(time) = s.strip_prefix("PT") else {
        return 0;
    };
    let mut start = 0;
    let mut total = 0.;
    for (i, c) in time.char_indices() {
        let scale = match c {
            'H' => 3600.,
            'M' => 60.,
            'S' => 1.,
            _ => continue,
        };
        let Ok(n) = time[start..i].parse::<f64>() else {
            return 0;
        };
        total += n * scale;
        start = i + 1;
    }
    total.round() as u64
}

fn values(value: &Value) -> &[Value] {
    value.as_array().map_or_else(|| std::slice::from_ref(value), |items| items.as_slice())
}

fn schema_type(value: &str, kind: &str) -> bool {
    value.strip_prefix("https://schema.org/").or_else(|| value.strip_prefix("http://schema.org/"))
        .unwrap_or(value).eq_ignore_ascii_case(kind)
}

fn typed(data: &Value, kind: &str) -> bool {
    values(&data["@type"]).iter().take(8).filter_map(Value::as_str).any(|s| schema_type(s, kind))
}

fn protected(data: &Value) -> bool {
    ["drm", "encrypted", "has_drm", "licenseUrl", "keySystems"].iter()
        .any(|key| data.get(*key).is_some_and(|v| !v.is_null() && v != false && v != ""))
}

// Only declarations pointing at actual media are considered. A .php URL
// needs an explicit video type and still goes through the normal URL checks.
fn declared(v: &mut Video, base: &Url, address: &str, mime: &str, direct: bool) {
    if v.variants.len() >= 128 {
        return;
    }
    let Some(url) = related(base, address).filter(|u| u != base) else { return };
    let ext = url_type(&url);
    let mime = mime.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    let stream = super::discover::manifest_type(&mime);
    let video = matches!(mime.as_str(), "video/mp4" | "video/webm" | "video/ogg" | "video/quicktime" | "video/x-matroska");
    let opaque = matches!(ext.as_str(), "" | "php" | "asp" | "aspx" | "ashx" | "cgi" | "jsp" | "do" | "svc" | "bin" | "dat");
    // Preserve direct extensionless VideoObject sources even when
    // the page omits the optional encodingFormat.
    let explicit = direct && mime.is_empty() && ext.is_empty();
    if !(explicit || media_extension(&ext) || opaque && (stream || video)) || ext == "ts"
        || mime.starts_with("audio/") || mime.starts_with("image/") || matches!(mime.as_str(), "text/html" | "application/json")
    {
        return;
    }
    let mut choice = variant(url, false);
    if choice.audio_only {
        return;
    }
    choice.stream |= stream;
    if opaque && video {
        choice.ext = match mime.as_str() {
            "video/webm" => "webm",
            "video/quicktime" => "mov",
            "video/x-matroska" => "mkv",
            "video/ogg" => "ogv",
            _ => "mp4",
        }.into();
    }
    v.variants.push(choice);
}

fn json_ld(data: &Value, base: &Url, videos: &mut Vec<Video>, depth: u8) {
    if depth > 8 || videos.len() >= MAX_ENTRIES || (!data.is_array() && (!data.is_object() || protected(data))) {
        return;
    }
    if let Some(items) = data.as_array() {
        for item in items.iter().take(MAX_ENTRIES) {
            json_ld(item, base, videos, depth + 1);
        }
    } else if typed(data, "VideoObject") {
        let mut v = Video::for_page(base);
        let encodings = ["encoding", "associatedMedia"].into_iter()
            .flat_map(|key| values(&data[key]).iter().take(32))
            .filter(|item| item.is_object() && !protected(item) &&
                (item["@type"].is_null() || typed(item, "MediaObject") || typed(item, "VideoObject")));
        for (index, item) in std::iter::once(data).chain(encodings).enumerate() {
            let mime = item["encodingFormat"].as_str().unwrap_or_default();
            for link in values(&item["contentUrl"]).iter().take(8).filter_map(Value::as_str) {
                declared(&mut v, base, link, mime, index == 0);
            }
        }
        if v.variants.is_empty() {
            let Some(url) = data["url"].as_str().and_then(|s| related(base, s)).filter(|u| u != base) else { return };
            v.info.page = url.to_string();
            v.deferred = true;
        }
        v.info.title = data["name"].as_str().unwrap_or("").to_string();
        v.info.channel = data["author"]["name"].as_str().or_else(|| data["author"].as_str()).unwrap_or("").to_string();
        v.info.poster = data["thumbnailUrl"]
            .as_str()
            .or_else(|| data["thumbnailUrl"][0].as_str())
            .and_then(|s| related(base, s))
            .map(String::from)
            .unwrap_or_default();
        v.info.duration = iso_time(data["duration"].as_str().unwrap_or_default());
        videos.push(v);
    } else {
        for child in ["@graph", "video", "itemListElement", "item", "mainEntity", "hasPart", "subjectOf", "encoding"] {
            if let Some(item) = data.get(child) {
                json_ld(item, base, videos, depth + 1);
            }
        }
    }
}

pub(super) fn parse(text: &str, base: &Url) -> (Vec<Video>, Media) {
    let mut page = Media { page: base.to_string(), ..Default::default() };
    let mut videos = Vec::new();
    let mut active = None;
    let mut open_graph = Video::for_page(base);
    let mut hints = Vec::new();
    let mut scopes: Vec<(String, bool)> = Vec::new();
    let mut pos = 0;
    let mut origin = base.clone();
    while let Some(index) = text[pos..].find('<') {
        pos += index + 1;
        if text[pos..].starts_with("!--") {
            pos += text[pos..].find("-->").map_or(text.len() - pos, |i| i + 3);
            continue;
        }
        let closing = text[pos..].starts_with('/');
        if closing {
            pos += 1;
        }
        let n = text[pos..].bytes().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, b':' | b'-')).count();
        if n == 0 {
            continue;
        }
        let tag = text[pos..pos + n].to_ascii_lowercase();
        let (attrs, next) = attributes(text, pos + n);
        pos = next;
        if closing {
            if let Some(i) = scopes.iter().rposition(|(name, _)| name == &tag) {
                scopes.truncate(i);
            }
            if matches!(tag.as_str(), "video" | "audio") {
                active = None;
            }
            continue;
        }
        if videos.len() >= MAX_ENTRIES && active.is_none() {
            break;
        }
        // Follow only the nearest itemscope. Ignore a nested image,
        // author or other object's contentUrl, even inside a VideoObject.
        let video_scope = if attrs.iter().any(|(name, _)| name == "itemscope") {
            get(&attrs, "itemtype").split_whitespace().any(|s| schema_type(s, "VideoObject"))
        } else {
            scopes.last().is_some_and(|(_, video)| *video)
        };
        if (video_scope || !scopes.is_empty()) && !matches!(tag.as_str(),
            "area" | "base" | "br" | "col" | "embed" | "hr" | "img" | "input" | "link" | "meta" | "param" | "source" | "track" | "wbr")
        {
            if scopes.len() < 64 {
                scopes.push((tag.clone(), video_scope));
            } else {
                scopes.clear();
            }
        }
        let preload = tag == "link" && get(&attrs, "as").eq_ignore_ascii_case("video")
            && get(&attrs, "rel").split_whitespace().any(|s| s.eq_ignore_ascii_case("preload"));
        let content = video_scope && get(&attrs, "itemprop").split_whitespace().any(|s| s.eq_ignore_ascii_case("contentUrl"));
        if (preload || content) && hints.len() < MAX_ENTRIES {
            let link = match tag.as_str() {
                "link" | "a" => get(&attrs, "href"),
                "video" | "source" => get(&attrs, "src"),
                "meta" => get(&attrs, "content"),
                _ => "",
            };
            let mut v = Video::for_page(base);
            declared(&mut v, &origin, link, get(&attrs, "type"), false);
            if !v.variants.is_empty() {
                hints.push(v);
            }
        }
        match tag.as_str() {
            "script" | "style" | "title" | "textarea" => {
                let close = format!("</{tag}");
                let Some(end) = find_ignore_case(&text[pos..], &close) else { break };
                let body = &text[pos..pos + end];
                if tag == "title" && page.title.is_empty() {
                    page.title = decode_entities(body.trim());
                }
                if tag == "script" && get(&attrs, "type").eq_ignore_ascii_case("application/ld+json") && body.len() <= 1024 * 1024 {
                    if let Ok(json) = serde_json::from_str(body) {
                        json_ld(&json, base, &mut videos, 0);
                    }
                }
                pos += end;
            }
            "base" => {
                if let Some(u) = related(base, get(&attrs, "href")) {
                    origin = u;
                }
            }
            "meta" => {
                let name = get(&attrs, "property");
                let name = if name.is_empty() { get(&attrs, "name") } else { name };
                let value = get(&attrs, "content");
                if value.is_empty() {
                    continue;
                }
                match name.to_ascii_lowercase().as_str() {
                    "og:title" | "twitter:title" => page.title = value.into(),
                    "og:image" | "og:image:secure_url" | "twitter:image" => {
                        page.poster = related(&origin, value).map(Into::into).unwrap_or_default()
                    }
                    "author" | "video:director" => page.channel = value.into(),
                    "video:duration" | "og:video:duration" => page.duration = value.parse().unwrap_or(0),
                    "og:video" | "og:video:url" | "og:video:secure_url" | "twitter:player:stream" => {
                        if let Some(url) =
                            related(&origin, value).filter(|u| media_extension(&url_type(u)) && open_graph.variants.len() < 128)
                        {
                            open_graph.variants.push(variant(url, false));
                        }
                    }
                    "og:video:height" => {
                        if let Some(c) = open_graph.variants.last_mut() {
                            c.height = value.parse().unwrap_or(0);
                        }
                    }
                    _ => {}
                }
            }
            "video" | "audio" if videos.len() < MAX_ENTRIES => {
                let mut v = Video::for_page(base);
                v.info.title = get(&attrs, "title").into();
                v.info.poster = related(&origin, get(&attrs, "poster")).map(Into::into).unwrap_or_default();
                let audio = tag == "audio";
                source(&mut v, &origin, &attrs, audio);
                active = Some((videos.len(), audio));
                videos.push(v);
            }
            "source" => {
                if let Some((i, audio)) = active {
                    source(&mut videos[i], &origin, &attrs, audio);
                }
            }
            "a" if videos.len() < MAX_ENTRIES => {
                if let Some(url) = related(&origin, get(&attrs, "href")).filter(|u| media_extension(&url_type(u))) {
                    let mut v = Video::for_page(base);
                    v.info.title = title(&url);
                    if !get(&attrs, "title").is_empty() {
                        v.info.title = get(&attrs, "title").into();
                    }
                    v.variants.push(variant(url, false));
                    videos.push(v);
                }
            }
            _ => {}
        }
    }
    open_graph.info.title.clear();
    videos.push(open_graph);
    videos.extend(hints);
    let mut seen = HashSet::new();
    videos.retain_mut(|v| {
        v.variants.retain(|c| seen.insert(c.url.clone()));
        if v.deferred {
            seen.insert(v.info.page.clone())
        } else {
            !v.variants.is_empty()
        }
    });
    videos.truncate(MAX_ENTRIES);
    page.normalize();
    (videos, page)
}

/// Apply page-wide defaults only after unavailable streams have been removed.
pub(super) fn apply_page(videos: &mut [Video], page: &Media, base: &Url) {
    let single = videos.len() == 1;
    for v in videos {
        if v.info.title.is_empty() {
            v.info.title = if single && !page.title.is_empty() {
                page.title.clone()
            } else {
                v.variants.first().and_then(|c| super::web_url(&c.url)).map_or_else(|| title(base), |u| title(&u))
            };
        }
        if v.info.channel.is_empty() {
            v.info.channel.clone_from(&page.channel);
        }
        if v.info.poster.is_empty() {
            v.info.poster.clone_from(&page.poster);
        }
        if v.info.duration == 0 && single {
            v.info.duration = page.duration;
        }
        v.info.normalize();
    }
}
