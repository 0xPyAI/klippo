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

fn json_ld(data: &Value, base: &Url, videos: &mut Vec<Video>, depth: u8) {
    if depth > 8 || videos.len() >= MAX_ENTRIES {
        return;
    }
    if let Some(items) = data.as_array() {
        for item in items.iter().take(MAX_ENTRIES) {
            json_ld(item, base, videos, depth + 1);
        }
    } else if data["@type"] == "VideoObject" {
        let mut v = Video::for_page(base);
        if let Some(url) = data["contentUrl"].as_str().and_then(|s| related(base, s)) {
            v.variants.push(variant(url, false));
        } else if let Some(url) = data["url"].as_str().and_then(|s| related(base, s)).filter(|u| u != base) {
            v.info.page = url.to_string();
            v.deferred = true;
        } else {
            return;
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
    } else if data.is_object() {
        for child in ["@graph", "video", "itemListElement", "item", "mainEntity"] {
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
            if matches!(tag.as_str(), "video" | "audio") {
                active = None;
            }
            continue;
        }
        if videos.len() >= MAX_ENTRIES && active.is_none() {
            break;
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
