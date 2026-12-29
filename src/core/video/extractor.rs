//! Optional site extractor. Ask for structured format information only, with
//! user configuration, plugins and remote components disabled. Klippo retains
//! control of file names, transfers, privacy and any completion actions.
use serde_json::Value;
use tokio::process::Command;
use url::Url;

use super::discover::{estimate, media_extension, related, track_bandwidth, Variant, Video, MAX_ENTRIES};
use super::tools;

fn field<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or("").trim()
}

fn protected(value: &Value) -> bool {
    value["has_drm"].as_bool() == Some(true)
        || field(value, "has_drm") == "maybe"
        || matches!(field(value, "live_status"), "is_upcoming" | "post_live")
}

fn is_live(value: &Value) -> bool {
    value["is_live"].as_bool() == Some(true) || field(value, "live_status") == "is_live"
}

fn format(f: &Value, base: &Url, duration_ms: u64) -> Option<(Variant, bool)> {
    if protected(f)
        || !matches!(field(f, "protocol"), "http" | "https" | "m3u8_native" | "m3u8" | "")
        || f["fragments"].is_array() && !field(f, "protocol").starts_with("m3u8")
    {
        return None;
    }
    let address = related(base, field(f, "url"))?;
    let ext = field(f, "ext");
    if !media_extension(ext) || matches!(ext, "mpd" | "m3u8") {
        return None;
    }
    let audio = field(f, "vcodec") == "none";
    let silent = field(f, "acodec") == "none";
    if audio && silent {
        return None;
    }
    let bandwidth = (f["tbr"].as_f64().unwrap_or(0.) * 1000.) as u64;
    let bytes = f["filesize"].as_u64().or(f["filesize_approx"].as_u64()).or_else(|| estimate(bandwidth, duration_ms));
    Some((
        Variant {
            url: address.into(),
            language: field(f, "language").to_owned(),
            angle: String::new(),
            encoding: crate::core::dash::encoding_label(field(f, "vcodec"),
                crate::core::dash::frame_milli(&f["fps"].to_string()), 0),
            ext: ext.into(),
            height: f["height"].as_u64().unwrap_or(0).min(32768) as u32,
            bandwidth,
            peak_only: false,
            bytes,
            audio_only: audio,
            expects_audio: (!field(f, "acodec").is_empty()).then_some(!silent),
            audio: None,
            stream: field(f, "protocol").starts_with("m3u8"),
            master: field(f, "protocol").starts_with("m3u8")
                .then(|| related(base, field(f, "manifest_url"))).flatten()
                .filter(|u| u.as_str() != field(f, "url")).map(Into::into),
            format_id: field(f, "format_id").to_string(),
        },
        silent,
    ))
}
// Use the live MPD itself. A single fragment from an extractor cannot
// represent a moving window, and Klippo selects audio from the same MPD.
fn live_dash(f: &Value, page: &Url) -> Option<Variant> {
    if protected(f) || field(f, "vcodec") == "none" {
        return None;
    }
    let manifest = field(f, "manifest_url");
    let mut url = related(page, if manifest.is_empty() { field(f, "url") } else { manifest })?;
    let explicit = !manifest.is_empty() && matches!(field(f, "protocol"), "http_dash_segments" | "dash");
    if !url.path().to_ascii_lowercase().ends_with(".mpd") && !explicit {
        return None;
    }
    let height = f["height"].as_u64().unwrap_or(0).min(32768) as u32;
    let webm = field(f, "ext") == "webm";
    let mut choice = if height > 0 { format!("height={height}") } else { String::new() };
    if webm {
        if !choice.is_empty() { choice.push('&'); }
        choice.push_str("format=webm");
    }
    url.set_fragment((!choice.is_empty()).then_some(&choice));
    Some(Variant {
        url: url.into(), height, stream: true,
        ext: if webm { "webm" } else { "mp4" }.into(),
        format_id: field(f, "format_id").to_string(),
        ..Default::default()
    })
}

fn captions(data: &Value, page: &Url) -> Vec<crate::core::tracks::Track> {
    use crate::core::tracks::Track;
    let mut output = Vec::new();
    for (key, auto) in [("subtitles", false), ("automatic_captions", true)] {
        let Some(languages) = data[key].as_object() else { continue };
        for (lang, versions) in languages.iter().take(256) {
            let Some(versions) = versions.as_array() else { continue };
            let choice = versions.iter().take(32).filter_map(|v| {
                if protected(v) || v["fragments"].is_array() {
                    return None;
                }
                let rank = match field(v, "ext") {
                    "vtt" => 0,
                    "srt" => 1,
                    "ttml" => 2,
                    _ => return None,
                };
                let url = related(page, field(v, "url"))?;
                // Skip generated translations when "all" is selected.
                if auto && url.query_pairs().any(|(key, _)| key == "tlang") {
                    return None;
                }
                Some((rank, url, field(v, "name")))
            }).min_by_key(|(rank, _, _)| *rank);
            let Some((_, url, name)) = choice else { continue };
            if output.iter().any(|t: &Track| t.url == url.as_str()) {
                continue;
            }
            output.push(Track {
                lang: super::clean_text(lang.trim_end_matches("-orig"), 32),
                name: super::clean_text(name, 80),
                url: url.into(),
                auto,
                external: true,
                ..Default::default()
            });
            if output.len() == 128 {
                return output;
            }
        }
    }
    output
}

fn parse_entry(data: &Value, original: &Url, flat: bool, languages: &[String]) -> Option<Video> {
    if !data.is_object() || protected(data) {
        return None;
    }
    let page = related(original, field(data, "webpage_url")).or_else(|| {
        if flat {
            related(original, field(data, "url"))
        } else {
            Some(original.clone())
        }
    })?;
    let mut video = Video::for_page(&page);
    video.info.live = is_live(data);
    video.set_duration(data["duration"].as_f64().unwrap_or(0.));
    if let Some(entries) = data["chapters"].as_array() {
        video.info.chapters = super::chapters::from_extractor(entries, video.duration_ms);
    }
    let info = &mut video.info;
    if !info.live {
        info.captions = captions(data, &page);
    }
    if !field(data, "title").is_empty() {
        info.title = field(data, "title").into();
    }
    info.channel = field(data, "channel").to_string();
    if info.channel.is_empty() {
        info.channel = field(data, "uploader").into();
    }
    info.playlist = ["playlist_title", "playlist"].into_iter().map(|k| field(data, k)).find(|s| !s.is_empty()).unwrap_or_default().into();
    info.poster = related(&page, field(data, "thumbnail"))
        .or_else(|| data["thumbnails"].as_array()?.iter().rev().find_map(|v| related(&page, field(v, "url"))))
        .map(Into::into)
        .unwrap_or_default();
    let provider = ["extractor_key", "ie_key", "extractor"].iter().map(|k| field(data, k)).find(|s| !s.is_empty());
    // Generic players often report just a basename ("index" or "watch-1"),
    // which is unrelated across different pages. Match their media URLs.
    if let Some(provider) = provider.filter(|_| !field(data, "id").is_empty()) {
        let provider = provider.to_ascii_lowercase();
        if !matches!(provider.as_str(), "generic" | "html5" | "html5mediaembed") {
            info.source_id = format!("{}:{}", provider, field(data, "id"));
        }
    }
    info.normalize();
    if flat && !data["formats"].is_array() {
        video.deferred = true;
        return Some(video);
    }
    let candidates = data["formats"]
        .as_array()
        .map_or_else(|| vec![data], |items| items.iter().take(512).collect());
    if video.info.live {
        let mut seen = std::collections::HashSet::new();
        video.variants.extend(candidates.iter().filter_map(|f| live_dash(f, &page)).filter(|v| seen.insert(v.url.clone())));
    }
    let formats: Vec<_> = candidates.into_iter()
        .filter(|f| (!video.info.live && !is_live(f)) || (video.info.live && field(f, "protocol").starts_with("m3u8")))
        .filter_map(|f| format(f, &page, video.duration_ms))
        .collect();
    let has_audio = formats.iter().any(|(v, silent)| v.audio_only || !silent);
    for (mut choice, silent) in formats.iter().cloned() {
        if video.info.live {
            choice.bytes = None;
        }
        if silent && has_audio {
            let sound = formats
                .iter()
                .map(|(f, _)| f)
                .filter(|f| {
                    f.audio_only
                        && f.stream == choice.stream
                        && match choice.ext.as_str() {
                            "webm" => f.ext == "webm",
                            "mp4" | "m4v" => matches!(f.ext.as_str(), "m4a" | "mp4"),
                            _ => false,
                        }
                })
                .max_by_key(|f| (super::presets::language_rank(&f.language, languages), f.bandwidth));
            let Some(sound) = sound else {
                continue;
            };
            choice.stream = true;
            choice.audio = Some(sound.url.clone());
            choice.language.clone_from(&sound.language);
            choice.bytes = choice.bytes.zip(sound.bytes).and_then(|(a, b)| a.checked_add(b));
            choice.bandwidth = track_bandwidth(choice.bandwidth, Some(sound.bandwidth));
            choice.format_id = format!("{}+{}", choice.format_id, sound.format_id);
        }
        video.variants.push(choice);
    }
    video.variants.sort_by_key(|v| (v.audio_only, std::cmp::Reverse((v.height, v.bandwidth))));
    video.variants.dedup_by(|a, b| a.url == b.url && a.audio == b.audio);
    (!video.variants.is_empty()).then_some(video)
}

fn positive(value: &Value) -> Option<u32> {
    value.as_u64().and_then(|n| u32::try_from(n).ok()).or_else(|| value.as_str()?.parse().ok()).filter(|n| *n > 0)
}

fn parse_with_languages(data: &[u8], base: &Url, languages: &[String]) -> Result<Vec<Video>, String> {
    let result: Value = serde_json::from_slice(data).map_err(|_| "The video helper returned an invalid response.")?;
    if protected(&result) {
        return Err("Upcoming and protected media are not supported. Try again when the broadcast is available.".into());
    }
    let videos: Vec<_> = if let Some(entries) = result["entries"].as_array() {
        let title = super::clean_text(field(&result, "title"), 160);
        let channel = super::clean_text(field(&result, "channel"), 120);
        let count = positive(&result["playlist_count"]).or_else(|| positive(&result["n_entries"]))
            .unwrap_or(0).max(entries.len() as u32);
        let count = entries.iter().take(MAX_ENTRIES).filter_map(|entry| positive(&entry["playlist_index"])).fold(count, u32::max);
        entries.iter().take(MAX_ENTRIES).enumerate().filter_map(|(i, item)| {
            let mut video = parse_entry(item, base, true, languages)?;
            video.info.playlist_position = Some(super::PlaylistPosition {
                index: positive(&item["playlist_index"]).unwrap_or(i as u32 + 1),
                count,
            });
            if video.info.playlist.is_empty() {
                video.info.playlist.clone_from(&title);
            }
            if video.info.channel.is_empty() {
                video.info.channel.clone_from(&channel);
            }
            Some(video)
        }).collect()
    } else {
        parse_entry(&result, base, false, languages).into_iter().collect()
    };
    if videos.is_empty() {
        if is_live(&result) {
            return Err("Recording requires an unprotected live HLS playlist or DASH manifest. Try the browser extension while the broadcast plays.".into());
        }
        return Err("No supported, unprotected formats found. Try capturing the video in your browser.".into());
    }
    Ok(videos)
}

pub(super) async fn inspect(url: &Url, mut cmd: Command, flat: bool, languages: &[String]) -> Result<Vec<Video>, String> {
    cmd.args([
        "--ignore-config",
        "--no-plugin-dirs",
        "--no-remote-components",
        "--no-cache-dir",
        "--simulate",
        "--no-warnings",
        "--dump-single-json",
        "--socket-timeout",
        "15",
        "--retries",
        "1",
    ]);
    if flat {
        cmd.args(["--flat-playlist", "--playlist-end", &MAX_ENTRIES.to_string()]);
    } else {
        cmd.arg("--no-playlist");
    }
    cmd.arg("--").arg(url.as_str());
    let out = tools::capture(&mut cmd, 16 * 1024 * 1024, 60, "yt-dlp").await?;
    parse_with_languages(&out, url, languages)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(data: &[u8], base: &Url) -> Result<Vec<Video>, String> {
        parse_with_languages(data, base, &[])
    }

    #[test]
    fn preferred_language_wins_over_bitrate_for_compatible_audio() {
        let page = Url::parse("https://site.example/video").unwrap();
        let data = br#"{"formats":[
            {"url":"https://files.example/v","height":1080,"ext":"mp4","acodec":"none"},
            {"url":"https://files.example/en","ext":"m4a","language":"en","vcodec":"none","tbr":140},
            {"url":"https://files.example/ta","ext":"m4a","language":"ta","vcodec":"none","tbr":100}
        ]}"#;
        let video = parse_with_languages(data, &page, &["ta".into()]).unwrap().remove(0);
        assert_eq!(video.variants[0].audio.as_deref(), Some("https://files.example/ta"));
        assert_eq!(video.metadata(0).expects_audio, Some(true));
    }
    #[test]
    fn a_missing_audio_length_does_not_leave_a_video_only_estimate() {
        let url = Url::parse("https://video.example.org/watch").unwrap();
        let data = br#"{"duration":10.25,"formats":[
            {"url":"https://files.example.org/v","height":1080,"ext":"mp4","acodec":"none","tbr":800},
            {"url":"https://files.example.org/a","ext":"m4a","vcodec":"none"}
        ]}"#;
        let videos = parse(data, &url).unwrap();
        assert_eq!(videos[0].metadata(0).estimate, None);
    }

    #[test]
    fn extractor_pairs_only_compatible_audio_and_rejects_unsupported_live_and_drm() {
        let url = Url::parse("https://video.example.org/abc").unwrap();
        let data = br#"{"title":"Concert","id":"item","extractor_key":"Site","formats":[
            {"url":"https://files.example.org/1080","format_id":"v","height":1080,"ext":"mp4","acodec":"none","filesize":5000},
            {"url":"https://files.example.org/s","format_id":"s","ext":"m4a","vcodec":"none","filesize":10},
            {"url":"https://files.example.org/w","format_id":"w","ext":"webm","vcodec":"none","tbr":400},
            {"url":"https://files.example.org/protected","ext":"mp4","height":2160,"has_drm":true},
            {"url":"file:///C:/bad","ext":"mp4","height":2160}
        ]}"#;
        let videos = parse(data, &url).unwrap();
        assert_eq!(videos[0].info.source_id, "site:item");
        assert_eq!(videos[0].variants.len(), 3);
        let v = &videos[0].variants[0];
        assert_eq!(v.bytes, Some(5010));
        assert_eq!(v.format_id, "v+s");
        assert_eq!(v.audio.as_deref(), Some("https://files.example.org/s"));
        assert!(v.stream);
        assert!(parse(br#"{"is_live":true}"#, &url).is_err());
        assert!(parse(br#"{"has_drm":true}"#, &url).is_err());
    }
    #[test]
    fn extractor_offers_live_dash_manifests_once_and_never_enqueues_individual_fragments() {
        let page = Url::parse("https://site.test/watch").unwrap();
        let body = br#"{"is_live":true,"formats":[
            {"protocol":"http_dash_segments","url":"chunk.m4s","manifest_url":"/manifest.mpd","height":720,"ext":"mp4","fragments":[{}]},
            {"protocol":"http_dash_segments","url":"other.m4s","manifest_url":"/manifest.mpd","height":720,"ext":"mp4"},
            {"protocol":"http_dash_segments","url":"sound.m4s","manifest_url":"/manifest.mpd","vcodec":"none"},
            {"protocol":"http_dash_segments","url":"fragment.m4s","fragments":[{}]},
            {"protocol":"dash","url":"private.mpd","has_drm":true},
            {"protocol":"dash","manifest_url":"http://127.0.0.1/file.mpd"},
            {"protocol":"https","url":"https://site.test/live.mpd","ext":"webm","height":360}
        ]}"#;
        let live = parse(body, &page).unwrap();
        assert_eq!(live[0].variants.len(), 2);
        assert_eq!(live[0].variants[0].url, "https://site.test/manifest.mpd#height=720");
        assert_eq!(live[0].variants[1].url, "https://site.test/live.mpd#height=360&format=webm");
        assert!(live[0].metadata(0).live && live[0].metadata(0).estimate.is_none());
    }

    #[test]
    fn extractor_offers_live_hls_and_keeps_chapter_times_for_recorded_media() {
        let url = Url::parse("https://site.test/video").unwrap();
        let live = parse(
            br#"{"live_status":"is_live","duration":10,"formats":[
            {"protocol":"https","url":"https://site.test/stale.mp4","ext":"mp4"},
            {"protocol":"m3u8_native","url":"https://site.test/main.m3u8","ext":"mp4","filesize":3000},
            {"protocol":"m3u8","url":"https://site.test/private.m3u8","ext":"mp4","has_drm":true}
        ]}"#,
            &url,
        )
        .unwrap();
        assert_eq!(live[0].variants.len(), 1);
        assert!(live[0].variants[0].stream && live[0].metadata(0).live);
        assert_eq!(live[0].metadata(0).estimate, None);
        let clips = parse(
            br#"{"duration":7.5,"chapters":[
            {"start_time":0,"title":"First"},{"start_time":1.25,"end_time":4},{"start_time":4.75,"title":"End"}
        ],"protocol":"https","url":"https://site.test/movie.mp4","ext":"mp4"}"#,
            &url,
        )
        .unwrap();
        let media = clips[0].metadata(0);
        assert_eq!(media.chapters.len(), 3);
        assert_eq!(media.chapters[0].end_ms, 1250);
        assert_eq!(media.chapters[1].title, "Chapter 2");
        assert_eq!((media.chapters[2].start_ms, media.chapters[2].end_ms), (4750, 7500));
        assert_eq!(media.selected_chapters(), 0);
    }

    #[test]
    fn generic_filenames_do_not_identify_unrelated_videos() {
        let url = Url::parse("https://video.example.org/news").unwrap();
        let data = br#"{"id":"index","extractor":"generic","url":"/video.mp4","ext":"mp4"}"#;
        let videos = parse(data, &url).unwrap();
        assert!(videos[0].info.source_id.is_empty());
        let data = br#"{"extractor":"html5","extractor_key":"HTML5MediaEmbed","id":"watch-1","formats":[
            {"format_id":"0","ext":"mp4","protocol":"https","url":"/movie.mp4"}]}"#;
        let videos = parse(data, &url).unwrap();
        assert!(videos[0].info.source_id.is_empty());
        assert_eq!(videos[0].variants[0].url, "https://video.example.org/movie.mp4");
    }
    #[test]
    fn extractor_offers_one_usable_format_per_caption_language() {
        let page = Url::parse("https://video.example.org/watch").unwrap();
        let media = parse(br#"{
          "url":"/clip.mp4","ext":"mp4",
          "subtitles":{"ta":[{"ext":"vtt","url":"/ta.vtt"}],"en":[{"ext":"ttml","url":"/en.xml"},{"ext":"vtt","url":"/en.vtt"}],
            "xx":[{"ext":"json3","url":"/no"},{"ext":"vtt","url":"file:///bad"}]},
          "automatic_captions":{"fr":[{"ext":"vtt","url":"/fr?tlang=fr"}],"de-orig":[{"ext":"srt","url":"/de.srt"}]}
        }"#, &page).unwrap().remove(0).metadata(0);
        let captions = &media.captions;
        assert_eq!(captions.len(), 3);
        assert!(captions.iter().any(|c| c.auto && c.lang == "de"));
        assert!(captions.iter().any(|c| c.lang == "en" && c.url.ends_with("/en.vtt")));
        assert!(captions.iter().all(|t| t.external));
        assert!(!serde_json::to_string(&media).unwrap().contains(".vtt"));
    }

    #[test]
    fn playlist_items_keep_their_own_channel_and_the_collection_title() {
        let url = Url::parse("https://video.example.org/playlist").unwrap();
        let v = parse(br#"{"title":"Lessons","channel":"Studio","entries":[{"url":"/one","channel":"Guest"},{"url":"/two"}]}"#, &url).unwrap();
        assert_eq!(v[0].metadata(0).playlist, "Lessons");
        assert_eq!(v[0].info.channel, "Guest");
        assert_eq!(v[1].info.channel, "Studio");
    }

    #[test]
    fn extractor_only_resolves_selected_playlist_entries_later() {
        let url = Url::parse("https://video.example.org/playlist").unwrap();
        let v=parse(br#"{"entries":[{"url":"https://video.example.org/one","title":"One","duration":70},null,{"url":"file:///bad"},{"url":"/two","title":"Two"}]}"#,&url).unwrap();
        assert_eq!(v.len(), 2);
        assert!(v[0].deferred);
        assert_eq!(v[0].info.duration, 70);
        assert_eq!(v[1].info.page, "https://video.example.org/two");
        assert_eq!(v[1].info.playlist_name("Two.mp4", Default::default()), "04 - Two.mp4");
    }

    #[test]
    fn explicit_playlist_positions_and_width_survive_filtering_and_a_reload() {
        use crate::core::video::{Media, PlaylistNames};
        let url = Url::parse("https://video.example.org/playlist").unwrap();
        let v = parse(br#"{"playlist_count":150,"entries":[null,{"url":"/a","playlist_index":"7"},{"url":"/b","playlist_index":0}]}"#, &url).unwrap();
        let media: Media = serde_json::from_slice(&serde_json::to_vec(&v[0].metadata(0)).unwrap()).unwrap();
        assert_eq!(media.playlist_name("A.mp4", Default::default()), "007 - A.mp4");
        assert_eq!(media.playlist_name("007 - A.mp4", Default::default()), "007 - A.mp4");
        assert_eq!(media.playlist_name("A.mp4", PlaylistNames::Title), "A.mp4");
        assert_eq!(v[1].info.playlist_name("B.mp4", Default::default()), "003 - B.mp4");
    }
}
