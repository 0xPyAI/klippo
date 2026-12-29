//! Declarative video links in playlists, video feeds and ASX entries.
use super::{
    discover::{related, Video, MAX_ENTRIES},
    html, PlaylistPosition,
};
use roxmltree::{Document, Node, ParsingOptions};
use std::collections::{HashMap, HashSet};
use url::Url;

const INVALID: &str = "The link did not return a supported XML video playlist.";

pub(super) fn playlist_type(ext: &str, mime: &str) -> bool {
    matches!(ext, "smil" | "smi" | "xspf" | "rss" | "atom" | "asx")
        || matches!(
            mime,
            "application/xspf+xml"
                | "application/smil+xml"
                | "application/smil"
                | "application/rss+xml"
                | "application/atom+xml"
                | "application/x-ms-asx"
                | "video/x-ms-asx"
        )
        || mime == "video/x-ms-asf" && ext == "xml"
}

pub(super) fn playlist_root(name: &str) -> bool {
    matches!(name, "smil" | "playlist" | "rss" | "feed") || name.eq_ignore_ascii_case("asx")
}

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

fn name_is(node: Node<'_, '_>, name: &str) -> bool {
    node.tag_name().name().eq_ignore_ascii_case(name)
}

fn attr<'a>(node: Node<'a, '_>, key: &str) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.namespace().is_none() && a.name().eq_ignore_ascii_case(key))
        .map(|a| a.value())
}

fn media_tag(node: Node<'_, '_>, tag: &str) -> bool {
    name_is(node, tag)
        && matches!(
            node.tag_name().namespace().map(|s| s.trim_end_matches('/')),
            Some("http://search.yahoo.com/mrss" | "https://search.yahoo.com/mrss")
        )
}

// Resolve xml:base on the small, known hierarchy only. ASX allows a
// BASE element on either the playlist or an individual entry.
fn feed_base(node: Node<'_, '_>, base: &Url, asx: bool) -> Option<Url> {
    let mut base = match node.attribute(("http://www.w3.org/XML/1998/namespace", "base")) {
        Some(value) => related(base, value)?,
        None => base.clone(),
    };
    if asx {
        if let Some(path) = node
            .children()
            .find(|n| name_is(*n, "base"))
            .and_then(|n| attr(n, "href"))
        {
            base = related(&base, path)?;
        }
    }
    Some(base)
}

fn feed(root: Node<'_, '_>, url: &Url) -> Result<Vec<Video>, String> {
    let rss = name_is(root, "rss");
    let asx = name_is(root, "asx");
    let atom = !rss && !asx;
    if atom
        && !matches!(
            root.tag_name().namespace(),
            None | Some("http://www.w3.org/2005/Atom" | "https://www.w3.org/2005/Atom")
        )
    {
        return Err(INVALID.into());
    }
    let base = feed_base(root, url, asx).ok_or(INVALID)?;
    let (container, base) = if rss {
        let channel = root
            .children()
            .find(|n| n.has_tag_name("channel"))
            .ok_or(INVALID)?;
        (channel, feed_base(channel, &base, false).ok_or(INVALID)?)
    } else {
        (root, base)
    };
    let entry = if rss { "item" } else { "entry" };
    let mut items = Vec::new();
    let mut seen = HashSet::new();
    for node in container.children().filter(|n| {
        name_is(*n, entry) && n.tag_name().namespace() == container.tag_name().namespace()
    }) {
        let Some(entry_base) = feed_base(node, &base, asx) else {
            continue;
        };
        let mut item = Video::for_page(url);
        if let Some(name) = node
            .children()
            .find(|n| name_is(*n, "title"))
            .and_then(|n| n.text())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            item.info.title = name.chars().take(256).collect();
        }
        // Media RSS may group alternative encodings of the same movie.
        // Do not walk descriptions, HTML, images or arbitrary link lists.
        for link in node.descendants().filter(Node::is_element) {
            let Some(parent) = link.parent_element() else {
                continue;
            };
            let direct = parent == node;
            let mrss = !asx
                && media_tag(link, "content")
                && attr(link, "medium").is_none_or(|m| m.eq_ignore_ascii_case("video"));
            let grouped = mrss && parent.parent_element() == Some(node) && media_tag(parent, "group");
            if !direct && !grouped {
                continue;
            }
            let mime = attr(link, "type").unwrap_or_default();
            let plain = link.tag_name().namespace() == node.tag_name().namespace();
            let src = if mrss || rss && plain && name_is(link, "enclosure") {
                attr(link, "url")
            } else if plain
                && (atom && name_is(link, "link") && attr(link, "rel") == Some("enclosure")
                    || asx && name_is(link, "ref"))
            {
                attr(link, "href")
            } else if atom && plain && name_is(link, "content") && mime.starts_with("video/") {
                attr(link, "src")
            } else {
                None
            };
            let Some(src) = src else { continue };
            let base = if direct {
                Some(entry_base.clone())
            } else {
                feed_base(parent, &entry_base, false)
            };
            let Some(target) = base.and_then(|b| feed_base(link, &b, false)) else {
                continue;
            };
            if !add(&mut item, &target, src, mime, &mut seen) {
                continue;
            }
            let choice = item.variants.last_mut().unwrap();
            choice.height = attr(link, "height")
                .and_then(|h| h.parse().ok())
                .unwrap_or(0);
            if !choice.stream {
                choice.bytes = attr(link, "length")
                    .or_else(|| attr(link, "fileSize"))
                    .and_then(|v| v.parse().ok())
                    .filter(|n| *n > 0);
            }
            if let Some(seconds) = attr(link, "duration")
                .and_then(|v| v.parse::<f64>().ok())
                .filter(|v| v.is_finite() && *v > 0.0)
            {
                item.set_duration(seconds);
            }
        }
        if !item.variants.is_empty() {
            items.push(item);
            if items.len() >= MAX_ENTRIES {
                break;
            }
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
    if root.descendants().any(|n| {
        [
            "Protection",
            "ProtectionHeader",
            "ContentProtection",
            "DRM",
            "pssh",
            "Laurl",
        ]
        .iter()
        .any(|name| name_is(n, name))
    }) {
        return Err("This playlist contains protected media.".into());
    }
    let mut items = match root.tag_name().name() {
        "smil" => smil(root, url)?,
        "playlist" => xspf(root, url)?,
        "rss" | "feed" => feed(root, url)?,
        name if name.eq_ignore_ascii_case("asx") => feed(root, url)?,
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
    fn video_feeds_preserve_titles_sizes_alternatives_and_positions() {
        let base = Url::parse("https://media.example.org/shows/list.rss").unwrap();
        let text = r#"<rss xmlns:m="http://search.yahoo.com/mrss/" xml:base="../movies/"><channel>
          <item><title>Part &amp; one</title><enclosure length="8300000" type="video/mp4" url="one.mp4?x=2&amp;y=3"/>
            <m:group><m:content medium="video" type="video/mp4" height="720" duration="15.5" fileSize="46000" url="one.php?size=720"/>
              <m:content medium="audio" url="dub.mp4"/><m:thumbnail url="cover.mp4"/></m:group></item>
          <item><enclosure type="audio/mp4" url="ignore.mp4"/><description><![CDATA[<enclosure url="ignored.mp4"/>]]></description></item>
          <item><enclosure url="one.mp4?x=2&amp;y=3"/></item>
          <item><m:content medium="video" url="two.m3u8" fileSize="256"/></item>
        </channel></rss>"#;
        let list = playlist(text, &base).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].info.title, "Part & one");
        assert_eq!(list[0].variants.len(), 2);
        assert_eq!(
            list[0].variants[0].url,
            "https://media.example.org/movies/one.mp4?x=2&y=3"
        );
        assert_eq!(list[0].variants[0].bytes, Some(8300000));
        assert_eq!(list[0].variants[1].height, 720);
        assert_eq!(list[0].variants[1].bytes, Some(46000));
        assert_eq!(list[0].duration_ms, 15500);
        assert!(list[1].variants[0].stream);
        assert_eq!(list[1].variants[0].bytes, None);
        assert_eq!(list[1].info.playlist_position.as_ref().unwrap().index, 2);
        assert!(playlist(&text.replace("../movies/", "https://127.0.0.1/"), &base).is_err());
        assert!(playlist(
            &text.replace("<channel>", "<channel><ContentProtection/>"),
            &base
        )
        .is_err());
    }

    #[test]
    fn atom_and_asx_only_follow_video_enclosures_and_http_references() {
        let base = Url::parse("https://media.example.org/list.xml").unwrap();
        let atom = r#"<a:feed xmlns:a="http://www.w3.org/2005/Atom"><a:entry>
            <a:title>Sample</a:title><a:link rel="alternate" href="page.mp4"/>
            <a:link rel="enclosure" type="video/webm" href="film.asset"/>
            <a:content type="video/mp4" src="film.mp4"/>
            <a:link rel="enclosure" type="image/png" href="image.mp4"/></a:entry></a:feed>"#;
        let list = playlist(atom, &base).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].variants.len(), 2);
        assert_eq!(list[0].variants[0].ext, "webm");
        assert!(playlist(&atom.replace("www.w3.org", "other.example"), &base).is_err());
        let asx = r#"<ASX version="3.0"><BASE HREF="movies/"/><ENTRY><TITLE>Preview</TITLE>
          <REF HREF="first.wmv"/><REF HREF="invalid.mp3"/><REF HREF="mms://host/file.wmv"/>
          <REF HREF="https://user:pass@host.example/file.mp4"/><REF HREF="http://cdn.example/film.mp4"/>
          <REF HREF="https://localhost/f.mp4"/></ENTRY><ENTRYREF HREF="another.mp4"/></ASX>"#;
        let list = playlist(asx, &base).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].info.title, "Preview");
        assert_eq!(list[0].variants.len(), 1);
        assert_eq!(
            list[0].variants[0].url,
            "https://media.example.org/movies/first.wmv"
        );
        for ext in ["asx", "rss", "atom", "xspf"] {
            assert!(playlist_type(ext, ""));
            assert!(super::super::discover::page_or_manifest(&format!(
                "https://cdn.example/video.{ext}"
            )));
        }
        assert!(playlist_type("xml", "video/x-ms-asf"));
        assert!(!playlist_type("wmv", "video/x-ms-asf"));
    }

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
