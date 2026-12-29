//! Declarative video links in SMIL switches and XSPF tracks.
use super::{
    discover::{related, Video, MAX_ENTRIES},
    html, PlaylistPosition,
};
use roxmltree::{Document, Node, ParsingOptions};
use std::collections::{HashMap, HashSet};
use url::Url;

const INVALID: &str = "The link did not return a valid SMIL or XSPF playlist.";

fn add(video: &mut Video, base: &Url, source: &str, mime: &str, seen: &mut HashSet<String>) -> bool {
    let before = video.variants.len();
    html::declared(video, base, source, mime, false);
    if before == video.variants.len() {
        return false;
    }
    let last = video.variants.last().unwrap();
    if !seen.insert(last.url.clone()) {
        video.variants.pop();
        return false;
    }
    true
}

fn smil(root: Node<'_, '_>, url: &Url) -> Result<Vec<Video>, String> {
    let mut base = url.clone();
    if let Some(head) = root.children().find(|n| n.has_tag_name("head")) {
        for tag in head.children().filter(|n| n.has_tag_name("meta") || n.has_tag_name("base")) {
            if let Some(path) = tag.attribute("base").or_else(|| tag.attribute("href")) {
                base = related(url, path).ok_or(INVALID)?;
                break;
            }
        }
    }
    let body = root.children().find(|n| n.has_tag_name("body")).ok_or(INVALID)?;
    let mut seen = HashSet::new();
    let mut groups = HashMap::new();
    let mut out = Vec::new();
    for tag in body.descendants().filter(|n| n.has_tag_name("video") || n.has_tag_name("ref")) {
        let Some(src) = tag.attribute("src") else { continue };
        let group = tag.parent().filter(|n| n.has_tag_name("switch")).unwrap_or(tag);
        let index = *groups.get(&group.id()).unwrap_or(&out.len());
        let mut item = Video::for_page(url);
        let target = out.get_mut(index).unwrap_or(&mut item);
        if !add(target, &base, src, tag.attribute("type").unwrap_or(""), &mut seen) {
            continue;
        }
        let choice = target.variants.last_mut().unwrap();
        choice.height = tag.attribute("height").and_then(|s| s.parse().ok()).unwrap_or(0);
        choice.bandwidth = tag
            .attribute("system-bitrate")
            .or_else(|| tag.attribute("systemBitrate"))
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        if index == out.len() {
            if let Some(name) = group.attribute("title").or_else(|| tag.attribute("title")) {
                item.info.title = name.trim().chars().take(256).collect();
            }
            groups.insert(group.id(), index);
            out.push(item);
            if out.len() == MAX_ENTRIES {
                break;
            }
        }
    }
    Ok(out)
}

fn xspf(root: Node<'_, '_>, url: &Url) -> Result<Vec<Video>, String> {
    let ns = root.tag_name().namespace().ok_or(INVALID)?;
    if !matches!(ns, "http://xspf.org/ns/0/" | "https://xspf.org/ns/0/") {
        return Err(INVALID.into());
    }
    let tracks = root.children().find(|n| n.has_tag_name((ns, "trackList"))).ok_or(INVALID)?;
    let mut items = Vec::new();
    let mut seen = HashSet::new();
    for track in tracks.children().filter(|n| n.has_tag_name((ns, "track"))) {
        let mut item = Video::for_page(url);
        for child in track.children().filter(|n| n.tag_name().namespace() == Some(ns)) {
            let Some(text) = child.text().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            match child.tag_name().name() {
                "location" => {
                    add(&mut item, url, text, "", &mut seen);
                }
                "title" => item.info.title = text.chars().take(256).collect(),
                "duration" => {
                    if let Ok(ms) = text.parse::<u64>() {
                        item.set_duration(ms as f64 / 1000.0);
                    }
                }
                _ => {}
            }
        }
        if !item.variants.is_empty() {
            items.push(item);
        }
        if items.len() >= MAX_ENTRIES {
            break;
        }
    }
    Ok(items)
}

pub(super) fn playlist(text: &str, url: &Url) -> Result<Vec<Video>, String> {
    let options = ParsingOptions {
        allow_dtd: false,
        nodes_limit: 50_000,
    };
    let doc = Document::parse_with_options(text, options).map_err(|_| INVALID)?;
    let root = doc.root_element();
    if root
        .descendants()
        .any(|n| matches!(n.tag_name().name(), "Protection" | "ProtectionHeader" | "ContentProtection" | "DRM"))
    {
        return Err("This playlist contains protected media.".into());
    }
    let mut items = match root.tag_name().name() {
        "smil" => smil(root, url)?,
        "playlist" => xspf(root, url)?,
        _ => return Err(INVALID.into()),
    };
    let count = items.len() as u32;
    if count == 0 {
        return Err("No supported video links found in this playlist.".into());
    }
    if count > 1 {
        for (i, item) in items.iter_mut().enumerate() {
            item.info.playlist_position = Some(PlaylistPosition {
                index: i as u32 + 1,
                count,
            });
        }
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smil_groups_alternate_qualities_and_respects_the_media_base() {
        let base = Url::parse("https://media.example.org/lesson.smil").unwrap();
        let input = r#"<smil xmlns="http://www.w3.org/ns/SMIL"><head><meta base="files/"/></head><body>
            <switch title="Lesson"><video src="high.mp4?i=1&amp;j=2" height="720" system-bitrate="800000"/>
            <video src="low.mp4" height="360"/><ref src="dub.mp4" type="audio/mp4"/></switch>
            <video src="/alternate.m3u8"/><video src="file:///x.mp4"/><video src="https://127.0.0.1/x.mp4"/>
            <video src="https://name:pass@example.org/movie.mp4"/><video src="part.ts"/>
        </body></smil>"#;
        let list = playlist(input, &base).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].info.title, "Lesson");
        assert_eq!(list[0].variants.len(), 2);
        let high = &list[0].variants[0];
        assert_eq!(high.url, "https://media.example.org/files/high.mp4?i=1&j=2");
        assert_eq!((high.height, high.bandwidth), (720, 800000));
        assert!(list[1].variants[0].stream);
        assert!(playlist(&input.replace("files/", "http://localhost/"), &base).is_err());
        assert!(playlist(&input.replace("<body>", "<body><Protection/>"), &base).is_err());
    }

    #[test]
    fn xspf_requires_tracks_and_namespace_and_never_resolves_external_entities() {
        let base = Url::parse("https://media.example.org/shows/list.xspf").unwrap();
        let input = r#"<playlist xmlns="http://xspf.org/ns/0/"><trackList>
            <track><location><![CDATA[video.mp4?a=1&b=2]]></location><title>Clean &amp; simple</title><duration>2550</duration></track>
            <track><location>audio.mp3</location><extension><location>wrong.mp4</location></extension></track>
            <track><location>/lesson.ism/Manifest</location></track></trackList></playlist>"#;
        let list = playlist(input, &base).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].info.title, "Clean & simple");
        assert_eq!(list[0].duration_ms, 2550);
        assert_eq!(list[0].variants[0].url, "https://media.example.org/shows/video.mp4?a=1&b=2");
        assert!(list[1].variants[0].stream);
        assert!(playlist(&input.replace("xspf.org", "another.org"), &base).is_err());
        assert!(playlist(&format!("<!DOCTYPE playlist [<!ENTITY item 'sample'>]>{input}"), &base).is_err());
        assert!(!crate::core::dash::adaptive_manifest(
            "<html><script>\"<SmoothStreamingMedia />\"</script></html>"
        ));
    }
}
