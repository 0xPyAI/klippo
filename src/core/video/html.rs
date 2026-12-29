//! Read declarative media only. Ignore script bodies except for JSON-LD.
use std::collections::{HashMap, HashSet};

use serde_json::Value;
use url::Url;

use super::discover::{media_extension, related, title, variant, Video, MAX_ENTRIES};
use super::Media;
use crate::core::site_grabber::{attributes, decode_entities, find_ignore_case, url_type};

type Attrs = [(String, String)];

fn get<'a>(attrs: &'a Attrs, key: &str) -> &'a str {
    attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str()).unwrap_or("").trim()
}

fn protected_element(attrs: &Attrs) -> bool {
    attrs.iter().any(|(name, _)| matches!(name.as_str(), "data-drm" | "data-encrypted" | "data-license-url"))
}

fn source(v: &mut Video, base: &Url, attrs: &Attrs, audio: bool) {
    if protected_element(attrs) { return; }
    let mime = get(attrs, "type").to_ascii_lowercase();
    let fields = ["src", "data-src", "data-lazy-src", "data-original", "data-video-src", "data-video-url",
        "data-stream-url", "data-file", "data-source",
        "data-hls", "data-hls-url", "data-dash", "data-dash-url", "data-mp4"];
    for field in fields {
        if v.variants.len() >= 128 { return; }
        let value = get(attrs, field);
        if value.is_empty() || value.starts_with(['#', '{', '[', '<', '"']) || value.contains(['\n', '\r']) { continue; }
        let Some(url) = related(base, value).filter(|u| u != base) else { continue };
        let declared_stream = matches!(field, "data-hls" | "data-hls-url" | "data-dash" | "data-dash-url");
        if !audio && field != "src" {
            let before = v.variants.len();
            let kind = if declared_stream { "application/vnd.apple.mpegurl" } else if field == "data-mp4" { "video/mp4" } else { &mime };
            declared(v, base, value, kind, true);
            if before == v.variants.len() { continue; }
        } else {
            let mut choice = variant(url, audio);
            choice.stream |= super::discover::manifest_type(&mime) || declared_stream;
            choice.audio_only |= mime.starts_with("audio/");
            if mime.contains("webm") { choice.ext = "webm".into(); }
            if mime.contains("audio/mpeg") { choice.ext = "mp3".into(); }
            v.variants.push(choice);
        }
        let choice = v.variants.last_mut().unwrap();
        for key in ["height", "data-height", "res", "size", "label", "data-quality"] {
            if let Ok(height) = get(attrs, key).trim_end_matches(['p', 'P']).parse::<u32>() {
                choice.height = height;
                break;
            }
        }
        choice.bytes = get(attrs, "data-size").parse().ok();
    }
    if !audio {
        for field in ["data-setup", "data-player-config", "data-plyr-config", "data-sources", "data-config", "data-options", "data-source"] {
            let text = get(attrs, field);
            if text.is_empty() || text.len() > 256 * 1024 { continue; }
            let Ok(data) = serde_json::from_str::<Value>(text) else { continue };
            configured(v, base, &data, 0, 0);
        }
    }
}

// Only inspect sources explicitly attached to a player. Keys such as
// "poster" and "tracking" cannot turn a general object into a media list.
fn configured(v: &mut Video, base: &Url, data: &Value, height: u32, depth: u8) {
    if depth > 8 || v.variants.len() >= 128 || protected(data) { return; }
    if let Some(text) = data.as_str().map(str::trim_start).filter(|s| s.starts_with(['{', '[', '"'])) {
        if text.len() <= 256 * 1024 {
            if let Ok(decoded) = serde_json::from_str::<Value>(text) {
                configured(v, base, &decoded, height, depth + 1);
            }
        }
        return;
    }
    if let Some(list) = data.as_array() {
        for item in list.iter().take(32) { configured(v, base, item, height, depth + 1); }
        return;
    }
    let url = data.as_str().or_else(|| ["src", "file", "url", "contentUrl", "videoUrl", "video_url", "playbackUrl", "playback_url"]
        .iter().find_map(|k| data[*k].as_str()));
    if let Some(value) = url {
        if value.starts_with('#') || value.contains(['\n', '\r']) { return; }
        let kind = ["type", "mimeType", "mime"].iter().find_map(|key| data[*key].as_str()).unwrap_or_default();
        let mime = match kind {
            "mp4" => "video/mp4",
            "webm" => "video/webm",
            "hls" => "application/vnd.apple.mpegurl",
            "dash" => "application/dash+xml",
            _ => kind,
        };
        let before = v.variants.len();
        declared(v, base, value, mime, false);
        if let Some(choice) = v.variants.get_mut(before) {
            choice.height = data["height"].as_u64().and_then(|n| u32::try_from(n).ok()).unwrap_or(height);
        }
    }
    if let Some(entries) = data.as_object() {
        for (name, child) in entries.iter().take(48) {
            let key = name.to_ascii_lowercase();
            let quality = key.trim_end_matches('p').parse::<u32>().ok().filter(|h| (16..=8640).contains(h));
            if quality.is_some() || matches!(key.as_str(),
                "auto" | "sd" | "hd" | "fhd" | "uhd" | "low" | "medium" | "high" | "original" |
                "player" | "playerconfig" | "videoplayer" | "lessonplayback" | "playback" | "video" | "request" |
                "files" | "sources" | "source" | "sourcesbyquality" | "playbacksources" | "videosources" |
                "playlistitems" | "video_versions" | "formats" | "renditions" | "variants" | "progressive")
            {
                configured(v, base, child, quality.unwrap_or(height), depth + 1);
            } else if matches!(key.as_str(), "hls" | "dash" | "mp4") {
                if let Some(value) = child.as_str() {
                    let mime = match key.as_str() {
                        "hls" => "application/vnd.apple.mpegurl",
                        "dash" => "application/dash+xml",
                        _ => "video/mp4",
                    };
                    declared(v, base, value, mime, false);
                } else {
                    configured(v, base, child, height, depth + 1);
                }
            }
        }
    }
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
    value.strip_prefix("https://schema.org/").or_else(|| value.strip_prefix("http://schema.org/")).or_else(|| value.strip_prefix("schema:"))
        .unwrap_or(value).eq_ignore_ascii_case(kind)
}

fn typed(data: &Value, kind: &str) -> bool {
    values(&data["@type"]).iter().take(8).filter_map(Value::as_str).any(|s| schema_type(s, kind))
}

fn protected(data: &Value) -> bool {
    ["drm", "encrypted", "has_drm", "licenseUrl", "license_url", "keySystems", "key_systems", "contentProtection"].iter()
        .any(|key| data.get(*key).is_some_and(|v| !v.is_null() && v != false && v != ""))
}

// Only declarations pointing at actual media are considered. A .php URL
// needs an explicit video type and still goes through the normal URL checks.
pub(super) fn declared(v: &mut Video, base: &Url, address: &str, mime: &str, direct: bool) {
    let address = address.trim();
    if v.variants.len() >= 128 || address.starts_with(['{', '[', '"', '\'', '<', '#']) || address.contains(['\r', '\n', '"'])
        || address.get(..3).is_some_and(|s| matches!(s.to_ascii_lowercase().as_str(), "%7b" | "%5b" | "%22")) {
        return;
    }
    let Some(url) = related(base, address).filter(|u| u != base) else { return };
    let ext = url_type(&url);
    let mime = mime.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    let stream = super::discover::manifest_type(&mime) || super::discover::smooth_path(&url) || ext == "ismc";
    let video = matches!(mime.as_str(), "video/mp4" | "video/webm" | "video/ogg" | "video/quicktime" | "video/x-matroska");
    let opaque = matches!(ext.as_str(), "" | "php" | "asp" | "aspx" | "ashx" | "cgi" | "jsp" | "do" | "svc" | "bin" | "dat"
        | "raw" | "blob" | "file" | "asset" | "media" | "data" | "srv");
    // Preserve direct extensionless VideoObject sources even when
    // the page omits the optional encodingFormat.
    let explicit = direct && mime.is_empty() && ext.is_empty();
    if !(explicit || media_extension(&ext) || ext == "ismc" || opaque && (stream || video)) || ext == "ts"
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

type Graph<'a> = HashMap<&'a str, Option<&'a Value>>;

fn json_ld(data: &Value, base: &Url, videos: &mut Vec<Video>, graph: &Graph<'_>, depth: u8) {
    if depth > 8 || videos.len() >= MAX_ENTRIES || (!data.is_array() && (!data.is_object() || protected(data))) {
        return;
    }
    if let Some(items) = data.as_array() {
        for item in items.iter().take(MAX_ENTRIES) {
            json_ld(item, base, videos, graph, depth + 1);
        }
    } else if typed(data, "VideoObject") {
        let mut v = Video::for_page(base);
        let encodings = ["encoding", "associatedMedia"].into_iter()
            .flat_map(|key| values(&data[key]).iter().take(32))
            .filter_map(|item| {
                if item.as_object().is_some_and(|obj| obj.len() == 1) && item["@id"].is_string() {
                    graph.get(item["@id"].as_str()?).copied().flatten()
                } else { Some(item) }
            })
            .filter(|item| item.is_object() && !protected(item) &&
                (item["@type"].is_null() || typed(item, "MediaObject") || typed(item, "VideoObject")));
        for (index, item) in std::iter::once(data).chain(encodings).enumerate() {
            let mime = item["encodingFormat"].as_str().unwrap_or_default();
            for link in values(&item["contentUrl"]).iter().take(8).filter_map(|v| v.as_str().or_else(|| v["@id"].as_str())) {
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
                json_ld(item, base, videos, graph, depth + 1);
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
            if matches!(tag.as_str(), "video" | "audio" | "video-js" | "hls-video" | "dash-video" | "media-player" | "video-player") {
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
        let rel = |name: &str| get(&attrs, "rel").split_whitespace().any(|s| s.eq_ignore_ascii_case(name));
        let preload = tag == "link" && get(&attrs, "as").eq_ignore_ascii_case("video") && rel("preload");
        let mime = get(&attrs, "type").to_ascii_lowercase();
        let embedded = (mime.starts_with("video/") || super::discover::manifest_type(&mime)) &&
            (matches!(tag.as_str(), "object" | "embed") ||
                tag == "a" && attrs.iter().any(|(k, _)| k == "download") ||
                tag == "link" && (rel("alternate") || rel("preload") && get(&attrs, "as").eq_ignore_ascii_case("fetch")));
        let content = video_scope && get(&attrs, "itemprop").split_whitespace().any(|s| s.eq_ignore_ascii_case("contentUrl"));
        if (preload || content || embedded) && !protected_element(&attrs) && hints.len() < MAX_ENTRIES {
            let link = match tag.as_str() {
                "link" | "a" => get(&attrs, "href"),
                "video" | "source" | "embed" => get(&attrs, "src"),
                "object" => get(&attrs, "data"),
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
                    if let Ok(json) = serde_json::from_str::<Value>(body) {
                        let mut graph = Graph::new();
                        let entries = json.as_array().or_else(|| json["@graph"].as_array());
                        for entry in entries.into_iter().flatten().take(64) {
                            if let Some(id) = entry["@id"].as_str().filter(|s| s.len() <= 1024) {
                                graph.entry(id).and_modify(|item| *item = None).or_insert(Some(entry));
                            }
                        }
                        json_ld(&json, base, &mut videos, &graph, 0);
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
            "video" | "audio" | "video-js" | "hls-video" | "dash-video" | "media-player" | "video-player" if videos.len() < MAX_ENTRIES => {
                if protected_element(&attrs) {
                    active = None;
                    continue;
                }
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
            "a" if videos.len() < MAX_ENTRIES && !protected_element(&attrs) => {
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
