//! Media inspection is bounded and never executes page scripts. A page can
//! describe several videos, each with independent quality and audio choices.
use super::{extractor, html, web_url, Media, Quality};
use crate::core::{dash, hls, http, site_grabber::url_type, tracks, RequestOptions};
use std::collections::HashSet;
use std::time::Duration;
use url::Url;

pub const MAX_ENTRIES: usize = 200;
const MAX_INFO: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug, Default)]
pub struct Variant {
    pub url: String,
    pub language: String,
    /// Display name of the selected HLS or DASH camera.
    pub angle: String,
    pub encoding: String,
    pub ext: String,
    pub height: u32,
    pub bandwidth: u64,
    /// HLS peak bandwidth can rank variants, but cannot predict their size.
    pub peak_only: bool,
    pub bytes: Option<u64>,
    pub audio_only: bool,
    /// A manifest can multiplex audio into the video or join it internally.
    pub expects_audio: Option<bool>,
    pub audio: Option<String>,
    pub master: Option<String>,
    pub stream: bool,
    pub format_id: String,
}

#[derive(Clone, Debug, Default)]
pub struct Video {
    pub info: Media,
    /// Keep fractional seconds for size estimates. The UI shows whole seconds.
    pub duration_ms: u64,
    pub variants: Vec<Variant>,
    /// A flat playlist entry whose stream URLs should be resolved just before use.
    pub deferred: bool,
}

impl Video {
    pub(super) fn set_duration(&mut self, seconds: f64) {
        self.duration_ms = (seconds * 1000.).round() as u64;
        self.info.duration = seconds.round() as u64;
    }

    pub fn for_page(url: &Url) -> Self {
        Self { info: Media { page: url.to_string(), title: title(url), ..Default::default() }, ..Default::default() }
    }

    pub fn preferred(&self, quality: Quality) -> usize {
        self.variants.iter().enumerate().max_by_key(|(_, v)| quality.rank(v.height, v.audio_only, v.bandwidth)).map_or(0, |(i, _)| i)
    }

    pub fn metadata(&self, i: usize) -> Media {
        let mut info = self.info.clone();
        if let Some(format) = self.variants.get(i) {
            info.height = format.height;
            info.audio_only = format.audio_only;
            if !format.language.is_empty() {
                info.audio_language.clone_from(&format.language);
            }
            info.expects_audio = format.audio.as_ref().map(|_| true).or(format.expects_audio).or(info.expects_audio);
            let millis = if self.duration_ms > 0 { self.duration_ms } else { info.duration.saturating_mul(1000) };
            let projected = if format.peak_only { None } else { estimate(format.bandwidth, millis) };
            info.estimate = format.bytes.or(projected).or(info.estimate);
            info.format_id.clone_from(&format.format_id);
        }
        info.normalize();
        info
    }
}

pub(crate) fn estimate(bps: u64, millis: u64) -> Option<u64> {
    bps.checked_mul(millis)?.checked_add(4000).map(|n| n / 8000).filter(|n| *n > 0)
}

pub(crate) fn track_bandwidth(video: u64, audio: Option<u64>) -> u64 {
    if video == 0 || audio == Some(0) {
        return 0;
    }
    video.checked_add(audio.unwrap_or(0)).unwrap_or(0)
}

pub(super) fn title(url: &Url) -> String {
    http::filename_from_url(url.as_str())
        .map(|name| {
            let ext = url_type(url);
            if media_extension(&ext) || matches!(ext.as_str(), "html" | "htm" | "m3u") {
                name.rsplit_once('.').map_or(name.clone(), |(s, _)| s.to_owned())
            } else {
                name
            }
        })
        .unwrap_or_else(|| url.host_str().unwrap_or("Video").to_owned())
}

pub fn media_extension(ext: &str) -> bool {
    matches!(
        ext,
        "mp4"
            | "webm"
            | "mov"
            | "mkv"
            | "avi"
            | "ts"
            | "m4v"
            | "mpg"
            | "mpeg"
            | "flv"
            | "wmv"
            | "m2ts"
            | "3gp"
            | "ogg"
            | "ogv"
            | "mp3"
            | "m4a"
            | "opus"
            | "wav"
            | "aac"
            | "flac"
            | "m3u8"
            | "mpd"
    )
}

pub(super) fn variant(url: Url, audio: bool) -> Variant {
    let ext = url_type(&url);
    let stream = matches!(ext.as_str(), "m3u8" | "mpd" | "ismc") || smooth_path(&url);
    let audio_only = audio || matches!(ext.as_str(), "mp3" | "m4a" | "ogg" | "aac" | "wav" | "opus" | "flac");
    let ext = if stream || !media_extension(&ext) {
        if audio_only {
            "m4a".into()
        } else {
            "mp4".into()
        }
    } else {
        ext
    };
    Variant { url: url.into(), ext, stream, audio_only, ..Default::default() }
}

/// Only safe URL schemes. Without an explicit request for a local page, don't
/// load images or follow playlist references to obvious local network addresses.
pub fn related(base: &Url, address: &str) -> Option<Url> {
    if address.trim().is_empty() || address.len() > 8192 {
        return None;
    }
    let u = base.join(address.trim()).ok()?;
    web_url(u.as_str())?;
    if base.origin() != u.origin() {
        if base.scheme() == "https" && u.scheme() != "https" {
            return None;
        }
        let local = match u.host()? {
            url::Host::Domain(s) => {
                let s = s.trim_end_matches('.');
                !s.contains('.') || s.ends_with(".localhost") || s.ends_with(".local")
            }
            url::Host::Ipv4(ip) => ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() || ip.is_multicast(),
            url::Host::Ipv6(ip) => {
                ip.is_loopback()
                    || ip.is_unique_local()
                    || ip.is_unicast_link_local()
                    || ip.is_unspecified()
                    || ip.is_multicast()
                    || ip.to_ipv4_mapped().is_some()
            }
        };
        if local {
            return None;
        }
    }
    Some(u)
}

fn dash_video(text: &str, url: &Url, languages: &[String]) -> Result<Video, String> {
    let mut mpd = dash::inspect(text, url).map_err(|e| e.to_string())?;
    let (_, explicit) = dash::fragment_choice(url);
    let langs: Vec<_> = explicit.iter().chain(languages).cloned().collect();
    let mut video = Video::for_page(url);
    video.info.live = mpd.live;
    video.set_duration(if mpd.live { 0. } else { mpd.duration });
    let cameras = mpd.representations.iter().any(|r| r.is_video() && !r.view.is_empty())
        || url.fragment().is_some_and(|s| s.split('&').any(|f| f.starts_with("view=")));
    loop {
        // Only offer a WebM-only camera on the WebM pass, after checking
        // for compatible audio. A named viewpoint may use a different codec.
        let mp4 = mpd.representations.iter().any(|r| r.is_video() && r.is_mp4() && mpd.fits_periods(r));
        let candidates: Vec<_> = mpd.representations.iter().filter(|rep| {
            let family = if mp4 { rep.is_mp4() } else { rep.is_webm() };
            family && rep.is_video() && mpd.fits_periods(rep)
        }).take(256).collect();
        let mut encodings = HashSet::new();
        for rep in &candidates {
            let encoding = rep.encoding();
            if !encodings.insert((encoding.clone(), &rep.view)) {
                continue;
            }
            let precise = url.fragment().is_some_and(|s| s.split('&').any(|f| f.starts_with("encoding="))) ||
                candidates.iter().any(|r| r.height == rep.height && r.view == rep.view && r.encoding() != encoding);
            let (choice, audio) = mpd.choose_encoding(Some(rep.height), &langs, Some(&rep.view), Some(&encoding)).map_err(|e| e.to_string())?;
            let webm = choice.is_webm();
            let mut address = url.clone();
            let mut fragment = format!("height={}", choice.height);
            if webm {
                fragment.push_str("&format=webm");
            }
            if cameras {
                fragment.push('&');
                fragment.push_str(&url::form_urlencoded::Serializer::new(String::new()).append_pair("view", &choice.view).finish());
            }
            if precise {
                fragment.push_str("&encoding=");
                fragment.push_str(&encoding);
            }
            if let Some(lang) = &explicit {
                fragment.push_str("&audio=");
                fragment.push_str(lang);
            }
            address.set_fragment(Some(&fragment));
            video.variants.push(Variant {
                url: address.into(),
                height: choice.height,
                angle: choice.angle.clone(),
                encoding: dash::encoding_label(&choice.codecs, choice.fps, choice.transfer),
                stream: true,
                bandwidth: mpd.presentation_bandwidth(choice, audio),
                ext: if audio.is_some_and(|a| a.is_webm() != webm) { "mkv" } else if webm { "webm" } else { "mp4" }.into(),
                language: audio.map(|a| a.lang.clone()).unwrap_or_default(),
                expects_audio: audio.map(|_| true),
                format_id: choice.id.clone(),
                ..Default::default()
            });
        }
        if !mpd.select_webm() {
            break;
        }
    }
    if video.variants.is_empty() {
        return Err("This DASH manifest has no usable video.".into());
    }
    video.variants.sort_by_key(|v| std::cmp::Reverse(v.height));
    Ok(video)
}

// Hold definitions only during one inspection, keyed by the actual
// master URL so two videos on the same page never share substitutions.
type HlsScopes = std::collections::HashMap<String, hls::variables::Definitions>;

#[cfg(test)]
fn hls_video(text: &str, url: &Url, languages: &[String]) -> Result<Video, String> {
    inspect_hls(text, url, languages, &mut HlsScopes::new(), None)
}

fn inspect_hls(text: &str, url: &Url, languages: &[String], scopes: &mut HlsScopes, master: Option<&str>) -> Result<Video, String> {
    use hls::attr_value as attr;
    let empty = Default::default();
    let parent = master.and_then(|address| scopes.get(address)).unwrap_or(&empty);
    let (expanded, defs) = hls::variables::expand(text, url, parent).map_err(|e| e.to_string())?;
    let text = expanded.as_ref();
    let mut video = Video::for_page(url);
    let mut audio = Vec::new();
    let mut angles = Vec::new();
    let mut streams = Vec::new();
    let mut pending = None;
    let mut seconds = 0.;
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if let Some(a) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            pending = Some(a);
        } else if let Some(a) = line.strip_prefix("#EXT-X-MEDIA:") {
            let kind = attr(a, "TYPE");
            if kind.as_deref() == Some("VIDEO") && angles.len() < 80 {
                let Some(group) = attr(a, "GROUP-ID") else { continue };
                let target = match attr(a, "URI") {
                    None => None, // A camera multiplexed in the associated variant.
                    Some(uri) => {
                        let Some(link) = related(url, &uri) else { continue };
                        Some(link.to_string())
                    }
                };
                let name = attr(a, "NAME").filter(|n| !n.trim().is_empty()).unwrap_or_else(|| format!("Camera {}", angles.len() + 1));
                angles.push((group, target, name.chars().filter(|c| !c.is_control()).take(64).collect::<String>()));
            } else if kind.as_deref() == Some("AUDIO") && audio.len() < 80 {
                let audio_url = match attr(a, "URI") {
                    Some(uri) => related(url, &uri).map(String::from),
                    None => Some(String::new()),
                };
                if let Some(audio_url) = audio_url {
                    audio.push((attr(a, "GROUP-ID"), tracks::Track {
                        url: audio_url,
                        lang: attr(a, "LANGUAGE").unwrap_or_default(),
                        name: attr(a, "NAME").unwrap_or_default(),
                        default: attr(a, "DEFAULT").as_deref() == Some("YES"),
                        ..Default::default()
                    }));
                }
            }
        } else if let Some(a) = line.strip_prefix("#EXTINF:") {
            seconds += a.split(',').next().unwrap_or("").parse::<f64>().unwrap_or(0.).max(0.);
        } else if let Some(a) = line.strip_prefix("#EXT-X-SESSION-KEY:").or_else(|| line.strip_prefix("#EXT-X-KEY:")) {
            if !matches!(attr(a, "METHOD").as_deref(), Some("AES-128" | "NONE"))
                || attr(a, "KEYFORMAT").is_some_and(|key| key != "identity")
            {
                return Err("Protected streams cannot be downloaded.".into());
            }
        } else if !line.starts_with('#') {
            if let Some(a) = pending.take() {
                if let Some(target) = related(url, line).filter(|_| streams.len() < 128) {
                    streams.push((a, target));
                }
            }
        }
    }
    video.set_duration(seconds);
    if streams.is_empty() {
        let mut media = hls::media_playlist(text, url).map_err(|e| e.to_string())?;
        media.finish_parts().map_err(|e| e.to_string())?;
        media.omit_gaps();
        video.set_duration(media.durations_ms.iter().map(|ms| *ms as f64 / 1000.).sum());
        if media.live {
            video.info.live = true;
            video.set_duration(0.);
        }
        if media.segments.is_empty() && !media.live {
            return Err("The playlist has no media parts.".into());
        }
        let bytes = if media.live { None } else { media.range_bytes() };
        video.variants.push(Variant { url: url.to_string(), stream: true, bytes, ext: "mp4".into(), ..Default::default() });
    } else {
        if !defs.is_empty() {
            scopes.insert(url.to_string(), defs);
        }
        let mut offered: HashSet<String> = streams.iter().map(|(_, target)| target.to_string()).collect();
        for (attrs, target) in streams {
            let group = attr(attrs, "AUDIO");
            let choices: Vec<_> = audio.iter().filter(|(g, _)| g.is_some() && *g == group).map(|(_, t)| t.clone()).collect();
            let sound = tracks::choose_audio(&choices, languages);
            let codecs = attr(attrs, "CODECS").unwrap_or_default().to_ascii_lowercase();
            let has_audio = ["mp4a", "ac-3", "ec-3", "ac-4", "opus", "vorbis", "flac", "alac", "mp3"].iter().any(|codec| codecs.contains(codec));
            let height = attr(attrs, "RESOLUTION").and_then(|res| res.split_once(['x', 'X'])?.1.parse().ok()).unwrap_or_default();
            let average = attr(attrs, "AVERAGE-BANDWIDTH").and_then(|n| n.parse().ok()).filter(|&n| n > 0);
            let bandwidth = average.or_else(|| attr(attrs, "BANDWIDTH").and_then(|n| n.parse().ok())).unwrap_or(0);
            let audio_only = hls::audio_variant(attrs);
            let mut main = Variant {
                url: target.into(),
                stream: true,
                audio_only,
                encoding: dash::encoding_label(&codecs, dash::frame_milli(&attr(attrs, "FRAME-RATE").unwrap_or_default()),
                    match attr(attrs, "VIDEO-RANGE").as_deref() { Some("PQ") => 16, Some("HLG") => 18, Some("SDR") => 1, _ => 0 }),
                ext: if audio_only { "m4a" } else { "mp4" }.into(),
                height,
                bandwidth,
                peak_only: average.is_none(),
                audio: sound.filter(|t| !audio_only && !t.url.is_empty()).map(|track| track.url.clone()),
                language: sound.map(|track| track.lang.clone()).unwrap_or_default(),
                expects_audio: (has_audio || sound.is_some()).then_some(true),
                master: Some(url.to_string()),
                ..Default::default()
            };
            if let Some(group) = attr(attrs, "VIDEO") {
                for (_, address, name) in angles.iter().filter(|(g, _, _)| g == &group) {
                    if let Some(link) = address.as_ref().filter(|link| **link != main.url) {
                        if offered.insert(link.clone()) {
                            video.variants.push(Variant { url: link.clone(), angle: name.clone(), ..main.clone() });
                        }
                    } else {
                        main.angle.clone_from(name);
                    }
                }
            }
            // With equal quality and bitrate the last entry is preferred.
            video.variants.push(main);
        }
        video.variants.sort_by_key(|v| std::cmp::Reverse((v.height, v.bandwidth)));
        let all: Vec<_> = audio.into_iter().map(|(_, track)| track).filter(|t| !t.url.is_empty()).collect();
        if let Some(best) = tracks::choose_audio(&all, languages).filter(|t| !offered.contains(&t.url)) {
            video.variants.push(Variant { url: best.url.clone(), stream: true, audio_only: true, ext: "m4a".into(), ..Default::default() });
        }
    }
    Ok(video)
}

pub(super) fn smooth_path(url: &Url) -> bool {
    let path = url.path().to_ascii_lowercase();
    path.ends_with(".ism/manifest") || path.ends_with(".isml/manifest")
}

pub fn page_or_manifest(address: &str) -> bool {
    web_url(address).is_some_and(|u| {
        let ext = url_type(&u);
        matches!(ext.as_str(), "" | "html" | "htm" | "shtml" | "php" | "aspx" | "jsp" | "asp" |
            "m3u8" | "mpd" | "m3u" | "ism" | "ismc" | "xml") || super::xml::playlist_type(&ext, "")
    })
}

pub fn manifest_type(t: &str) -> bool {
    let t = t.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    t.contains("mpegurl") || matches!(t.as_str(), "application/dash+xml" | "application/vnd.ms-sstr+xml")
}

pub(super) fn client(options: &RequestOptions) -> Result<reqwest::Client, String> {
    options
        .client_with_redirects(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() < 7
                && attempt.previous().first().is_some_and(|base| related(base, attempt.url().as_str()).is_some())
            {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .map_err(|_| "Could not create a connection to the site.".to_string())
}

pub(super) async fn read_limited(mut response: reqwest::Response, limit: usize) -> Result<Vec<u8>, String> {
    if response.content_length().is_some_and(|n| n > limit as u64) {
        return Err("The media description is too large.".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "The site stopped sending data.")? {
        if chunk.len() > limit - bytes.len() {
            return Err("The media description is too large.".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn fetch(client: &reqwest::Client, url: &Url, options: &RequestOptions) -> Result<reqwest::Response, String> {
    let resp = client
        .get(hls::playlist_url(url.as_str()).as_ref())
        .header(reqwest::header::USER_AGENT, &options.user_agent)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|_| "Couldn't reach the site. Check your connection or try capturing the video in your browser.".to_string())?;
    if !resp.status().is_success() {
        return Err(format!("The site returned HTTP {}. Try capturing the video in your browser.", resp.status().as_u16()));
    }
    Ok(resp)
}

async fn manifest(
    client: &reqwest::Client, url: &Url, options: &RequestOptions, languages: &[String], scopes: &mut HlsScopes, master: Option<&str>,
) -> Result<Video, String> {
    let resp = fetch(client, url, options).await?;
    let base = resp.url().clone();
    let data = read_limited(resp, MAX_INFO).await?;
    let text = String::from_utf8_lossy(&data);
    let text = text.trim_start_matches('\u{feff}').trim_start();
    if dash::adaptive_manifest(text) {
        dash_video(text, &base, languages)
    } else if text.starts_with("#EXTM3U") {
        inspect_hls(text, &base, languages, scopes, master)
    } else {
        Err("The site did not return a video playlist.".into())
    }
}

fn m3u(text: &str, url: &Url) -> Vec<Video> {
    let count = text.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#')).count() as u32;
    let mut index = 0;
    let mut out = vec![];
    let mut pending = None;
    let mut seen = HashSet::new();
    for line in text.lines().map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(ext) = line.strip_prefix("#EXTINF:") {
            pending = ext.split_once(',');
        } else if !line.starts_with('#') {
            index += 1;
            let tag = pending.take();
            let Some(link) = related(url, line) else {
                continue;
            };
            if !seen.insert(link.clone()) {
                continue;
            }
            let mut item = Video::for_page(&link);
            item.info.playlist_position = Some(super::PlaylistPosition { index, count });
            if let Some((duration, name)) = tag {
                if !name.trim().is_empty() {
                    item.info.title = name.trim().to_string();
                }
                item.info.duration = duration.parse().unwrap_or(0);
            }
            if page_or_manifest(link.as_str()) {
                // A nested manifest can have multiple qualities. Resolve it
                // only after the user has selected this entry.
                item.deferred = true;
            } else {
                item.variants.push(variant(link, false));
            }
            out.push(item);
            if out.len() >= MAX_ENTRIES {
                break;
            }
        }
    }
    out
}

/// Best effort enrichment on small result sets. Avoid opening a request per
/// playlist entry, and do not download any of the media bodies for file sizes.
async fn enrich(
    videos: &mut Vec<Video>, client: &reqwest::Client, options: &RequestOptions, prefs: &super::Preferences, scopes: &mut HlsScopes,
) -> Result<(), String> {
    if videos.len() > 4 {
        for item in videos {
            if let [v] = item.variants.as_slice() {
                if v.stream && v.master.is_none() && item.info.page != v.url {
                    item.info.page.clone_from(&v.url);
                    item.variants.clear();
                    item.deferred = true;
                }
            }
        }
        return Ok(());
    }
    let mut budget = 6;
    let mut failed = None;
    for item in videos.iter_mut() {
        if item.deferred {
            continue;
        }
        let mut variants = vec![];
        let mut failure = None;
        for mut v in std::mem::take(&mut item.variants) {
            let Some(url) = web_url(&v.url) else { continue };
            if budget > 0 && v.stream && item.info.page != v.url && v.master.is_none() && url.fragment().is_none() {
                budget -= 1;
                match manifest(client, &url, options, &prefs.audio_languages, scopes, None).await {
                    Ok(child) => {
                        item.info.live |= child.info.live;
                        if item.info.duration == 0 {
                            item.info.duration = child.info.duration;
                            item.duration_ms = child.duration_ms;
                        }
                        for mut child_v in child.variants {
                            if child_v.height == 0 && !child_v.audio_only {
                                child_v.height = v.height;
                            }
                            variants.push(child_v);
                        }
                        continue;
                    }
                    Err(error) => {
                        failure = Some(error);
                        continue;
                    }
                }
            }
            if !v.stream && v.bytes.is_none() && budget > 0 {
                budget -= 1;
                if let Ok(head) =
                    client.head(url).header(reqwest::header::USER_AGENT, &options.user_agent).timeout(Duration::from_secs(4)).send().await
                {
                    if head.status().is_success() {
                        v.bytes = http::response_file_size(&head);
                    }
                }
            }
            variants.push(v);
        }
        if variants.is_empty() {
            failed = Some(failure.unwrap_or_else(|| "No downloadable video found.".into()));
            continue;
        }
        item.variants = variants;
        let index = item.preferred(prefs.quality);
        let choice = &item.variants[index];
        if budget > 0 && !item.info.live && item.info.duration == 0 && choice.master.is_some() {
            budget -= 1;
            if let Some(url) = web_url(&choice.url) {
                match manifest(client, &url, options, &prefs.audio_languages, scopes, choice.master.as_deref()).await {
                    Ok(child) => {
                        item.info.live |= child.info.live;
                        item.info.duration = child.info.duration;
                        item.duration_ms = child.duration_ms;
                        if choice.audio.is_none() {
                            item.variants[index].bytes = child.variants.first().and_then(|v| v.bytes);
                        }
                    }
                    Err(error) if error == hls::LIVE_STREAM || error.contains("Protected") => {
                        failed = Some(error);
                        item.variants.clear();
                    }
                    Err(_) => {}
                }
            }
        }
    }
    // A page can include an unavailable trailer beside a valid episode.
    videos.retain(|item| item.deferred || !item.variants.is_empty());
    if videos.is_empty() {
        if let Some(reason) = failed {
            return Err(reason);
        }
    }
    Ok(())
}

async fn inspect_inner(address: &str, options: &RequestOptions, prefs: &super::Preferences, flat: bool) -> Result<Vec<Video>, String> {
    let url = web_url(address).ok_or("Enter an HTTP or HTTPS link without a password.")?;
    if let Some(message) = http::browser_download_help(address) {
        return Err(message.into());
    }
    let client = client(options)?;
    // Only look up the helper when needed. Pass the resolved command through to
    // the extractor so a second search cannot pick a different installation.
    let helper = || super::tools::command(&prefs.extractor, "yt-dlp");
    let youtube = super::youtube_id(&url).is_some()
        || url.host_str().is_some_and(|s| matches!(s, "www.youtube.com" | "youtube.com" | "m.youtube.com" | "music.youtube.com"));
    if youtube {
        if let Ok(cmd) = helper() {
            return extractor::inspect(&url, cmd, flat, &prefs.audio_languages).await;
        }
    }
    let resp = match fetch(&client, &url, options).await {
        Ok(r) => r,
        Err(e) if !youtube && page_or_manifest(address) => {
            let cmd = helper().map_err(|_| e)?;
            return extractor::inspect(&url, cmd, flat, &prefs.audio_languages).await;
        }
        Err(e) => return Err(e),
    };
    let base = resp.url().clone();
    let ext = url_type(&base);
    let mime = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|s| s.to_str().ok())
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let html = mime.contains("html");
    let xml_playlist = super::xml::playlist_type(&ext, &mime);
    let manifest = manifest_type(&mime) || matches!(ext.as_str(), "m3u" | "m3u8" | "mpd" | "ism" | "ismc") || xml_playlist ||
        smooth_path(&base);
    if !manifest && !html {
        if mime.starts_with("video/") || mime.starts_with("audio/") || media_extension(&ext) {
            let mut video = Video::for_page(&url);
            let mut choice = variant(url.clone(), mime.starts_with("audio/"));
            if !media_extension(&ext) {
                choice.ext = match mime.as_str() {
                    "video/webm" | "audio/webm" => "webm",
                    "video/quicktime" => "mov",
                    "audio/mpeg" => "mp3",
                    "audio/ogg" => "ogg",
                    "audio/flac" => "flac",
                    "video/x-matroska" => "mkv",
                    "audio/wav" => "wav",
                    _ => &choice.ext,
                }
                .to_string();
            }
            choice.bytes = http::response_file_size(&resp);
            video.variants.push(choice);
            return Ok(vec![video]);
        }
        if !mime.is_empty() && !mime.starts_with("text/") && mime != "application/xml" {
            return Ok(vec![]);
        }
    }
    let data = read_limited(resp, MAX_INFO).await?;
    let text = String::from_utf8_lossy(&data);
    let text = text.trim_start_matches('\u{feff}').trim_start();
    let mut page_info = None;
    let mut scopes = HlsScopes::new();
    let mut videos = if dash::adaptive_manifest(text) {
        vec![dash_video(text, &base, &prefs.audio_languages)?]
    } else if (text.starts_with("#EXTM3U") || ext == "m3u") && !text.contains("#EXT-X-") {
        m3u(text, &base)
    } else if text.starts_with("#EXTM3U") {
        vec![inspect_hls(text, &base, &prefs.audio_languages, &mut scopes, None)?]
    } else if dash::document_element(text).is_some_and(super::xml::playlist_root) || !html && xml_playlist {
        super::xml::playlist(text, &base)?
    } else if mime == "application/xml" {
        return Ok(vec![]);
    } else if html || text.starts_with('<') {
        let (videos, page) = html::parse(text, &base);
        page_info = Some(page);
        if videos.is_empty() {
            if !youtube {
                if let Ok(cmd) = helper() {
                    return extractor::inspect(&url, cmd, flat, &prefs.audio_languages).await;
                }
            }
            return Err("No direct media found. Use the browser extension while the video plays, or select yt-dlp in Settings > Downloads > Video streams for supported sites.".into());
        }
        videos
    } else if manifest {
        return Err("The link did not return a supported playlist.".into());
    } else {
        return Ok(vec![]);
    };
    enrich(&mut videos, &client, options, prefs, &mut scopes).await?;
    if let Some(page) = page_info {
        html::apply_page(&mut videos, &page, &base);
    }
    for v in &mut videos {
        if v.info.page == base.as_str() {
            v.info.page = url.to_string();
        }
        v.info.normalize();
    }
    Ok(videos)
}

pub async fn inspect(address: &str, options: &RequestOptions, prefs: &super::Preferences, flat: bool) -> Result<Vec<Video>, String> {
    tokio::time::timeout(Duration::from_secs(70), inspect_inner(address, options, prefs, flat))
        .await
        .map_err(|_| "Video inspection timed out.".to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn flaticon_icon_pages_skip_video_discovery() {
        let options = RequestOptions::default();
        let prefs = super::super::Preferences::default();
        for link in ["https://www.flaticon.com/download/icon/12345678", "https://www.flaticon.com/free-icon/camera_654321"] {
            assert_eq!(inspect(link, &options, &prefs, true).await.unwrap_err(), http::FLATICON_HELP);
        }
    }

    #[test]
    fn plain_pages_keep_quality_choices_grouped_and_scripts_inert() {
        let url = Url::parse("https://media.example.org/clip").unwrap();
        let (mut videos, page) = html::parse(
            r#"
            <script>let decoy='<video src="bad.mp4">';</script>
            <!-- <video src="bad.mp4"> -->
            <meta name="author" content="Studio"><title>First &amp; second</title>
            <video poster="/cover.png"><source data-src="hd.mp4?one=1&amp;two=2" label="1080p"><source src="/sd.mp4" height=720></video>
            <picture><source src="image.png"></picture><a href="/sd.mp4">Duplicate</a>
            <a href="file:///D:/secret.mp4">Local</a>"#,
            &url,
        );
        html::apply_page(&mut videos, &page, &url);
        assert_eq!(videos.len(), 1);
        assert_eq!(videos[0].info.channel, "Studio");
        assert_eq!(videos[0].info.title, "First & second");
        assert_eq!(videos[0].info.poster, "https://media.example.org/cover.png");
        assert_eq!(videos[0].variants.len(), 2);
        assert!(videos[0].variants[0].url.ends_with("?one=1&two=2"));
        assert_eq!(videos[0].preferred(Quality::Hd), 1);
        let (list, _) = html::parse(
            r#"<script type="application/ld+json">{"@type":"ItemList","itemListElement":[
        {"item":{"@type":"VideoObject","contentUrl":"/one.mp4","name":"First","duration":"PT1M2S","author":{"name":"Pat"}}},
        {"@type":"VideoObject","url":"/second","name":"Second"}]}</script>"#,
            &url,
        );
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].info.duration, 62);
        assert_eq!(list[0].info.channel, "Pat");
        assert!(list[1].deferred);
    }

    #[test]
    fn players_keep_lazy_alternatives_and_scoped_quality_maps_before_playback() {
        let base = Url::parse("https://media.example.org/show").unwrap();
        let (items, _) = html::parse(r##"
            <video data-src="sd.mp4" data-hls-url="api/playlist" data-dash="/lesson.mpd" data-original="cover.png"></video>
            <video data-sources='{"720p":{"file":"hd.mp4"},"360p":"small.mp4","poster":"wrong.mp4","480p":{"src":"locked.mp4","drm":true}}'></video>
            <video-js data-setup='{"sources":[{"src":"stream.php?id=5","type":"video/webm"}]}'></video-js>
            <video data-drm="true"><source src="locked.mp4"></video>
            <script type="application/ld+json">{"@graph":[
              {"@type":"schema:VideoObject","encoding":{"@id":"#target"}},
              {"@type":"MediaObject","@id":"#target","contentUrl":{"@id":"graph.mp4"}},
              {"@type":"MediaObject","@id":"#unlinked","contentUrl":"wrong.mp4"}]}</script>
            <script type="application/ld+json">{"@type":"VideoObject","encoding":{"@id":"#target"}}</script>
            "##, &base);
        assert_eq!(items.len(), 4);
        assert_eq!(items[0].variants.len(), 3);
        assert_eq!(items[0].variants.iter().filter(|v| v.stream).count(), 2);
        assert_eq!(items[1].variants.len(), 2);
        assert!(items[1].variants.iter().any(|v| v.height == 720 && v.url.ends_with("/hd.mp4")));
        assert_eq!(items[2].variants[0].ext, "webm");
        assert!(items[3].variants[0].url.ends_with("/graph.mp4"));
    }

    #[test]
    fn embedded_and_encoded_player_sources_are_scoped_to_video_fields() {
        let base = Url::parse("https://media.example.org/show").unwrap();
        let (items, _) = html::parse(r#"
          <video data-stream-url="stream.m3u8" data-file="saved.mp4" data-source="lazy.webm"></video>
          <video-js data-config='{"request":{"files":{"progressive":[{"url":"hi.mp4?sig=a%2Bb"}]}}}'></video-js>
          <video data-options='{"playerConfig":"{\"sources\":[{\"src\":\"signed.mp4?key=x%2By\"}],\"poster\":\"bad.mp4\"}"}'></video>
          <video data-sources='{"sourcesByQuality":{"720p":{"file":"lesson.mp4"}}}'></video>
          <object type="video/mp4" data="first.blob"></object>
          <embed type="video/webm" src="second.php">
          <a download type="video/mp4" href="dl.raw">Save</a>
          <link rel="alternate" type="video/mp4" href="alternate">
          <link rel="preload" as="fetch" type="application/vnd.apple.mpegurl" href="adaptive">
          <link rel="alternate" type="image/png" href="wrong.mp4">
          <object type="text/html" data="bad.mp4"></object>
          <video data-file="bad.mp4" data-drm></video>
          <video data-source='{"url":"bad.mp4?x=1"}junk'></video>
          <video data-options='{"drm":true,"sources":["locked.mp4"]}'></video>
          <div data-config='{"sources":["bad.mp4"]}'></div>"#, &base);
        let mut names: Vec<_> = items.iter().flat_map(|i| &i.variants)
            .map(|c| c.url.strip_prefix("https://media.example.org/").unwrap()).collect();
        names.sort();
        assert_eq!(names, ["adaptive", "alternate", "dl.raw", "first.blob", "hi.mp4?sig=a%2Bb",
            "lazy.webm", "lesson.mp4", "saved.mp4", "second.php", "signed.mp4?key=x%2By", "stream.m3u8"]);
        assert_eq!(items[3].variants[0].height, 720);
    }

    #[test]
    fn nested_encodings_scoped_microdata_and_video_preloads_remain_declarative() {
        let base = Url::parse("https://media.example.org/lesson").unwrap();
        let (items, _) = html::parse(r#"
          <script type="application/ld+json">{"@type":"Course","subjectOf":{"@type":["Thing","https://schema.org/VideoObject"],
          "encoding":[{"@type":"MediaObject","contentUrl":"/media.php?id=1","encodingFormat":"video/webm"},
          {"@type":"ImageObject","contentUrl":"cover.mp4"},{"contentUrl":"audio.mp4","encodingFormat":"audio/mp4"},
          {"contentUrl":"locked.mp4","drm":true},{"contentUrl":"bad.php"},{"contentUrl":"http://localhost/video.mp4"}]}}</script>
          <div itemscope itemtype="https://schema.org/VideoObject">
            <div itemscope itemtype="https://schema.org/Person"><meta itemprop="contentUrl" content="private.mp4"></div>
            <meta itemprop="contentUrl" content="recording.mp4">
          </div><meta itemprop="contentUrl" content="unrelated.mp4">
          <link rel="preload" as="video" href="session.php" type="application/dash+xml">
          <link rel="preload" as="image" href="poster.mp4">"#, &base);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].variants.len(), 1);
        assert_eq!(items[0].variants[0].ext, "webm");
        assert!(items[0].variants[0].url.ends_with("media.php?id=1"));
        assert!(items[1].variants[0].url.ends_with("recording.mp4"));
        assert!(items[2].variants[0].stream);
    }

    #[test]
    fn playlist_estimates_keep_fractional_time_and_ignore_peak_only_rates() {
        let url = Url::parse("https://media.example.org/index.m3u8").unwrap();
        let mut video = hls_video(
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=3145728,AVERAGE-BANDWIDTH=2097152,RESOLUTION=1280x720\nvideo.m3u8\n\
             #EXT-X-STREAM-INF:BANDWIDTH=1572864,RESOLUTION=854x480\nlow.m3u8\n", &url, &[],
        ).unwrap();
        video.set_duration(10.25);
        assert_eq!(video.metadata(0).estimate, Some(2_686_976));
        assert_eq!(video.metadata(1).estimate, None);
        assert_eq!(video.variants[1].bandwidth, 1_572_864);
        let ranged = hls_video("#EXTM3U\n#EXTINF:4,\n#EXT-X-BYTERANGE:1024@0\nv.ts\n#EXT-X-ENDLIST", &url, &[]).unwrap();
        assert_eq!(ranged.metadata(0).estimate, Some(1024));
        assert_eq!(track_bandwidth(800_000, Some(128_000)), 928_000);
        assert_eq!(track_bandwidth(800_000, Some(0)), 0);
    }

    #[test]
    fn mixed_dash_formats_keep_matching_audio_from_inspection_through_download() {
        use crate::core::video::presets::{Container, SitePreset};
        let base = Url::parse("https://media.example.org/video.mpd").unwrap();
        let xml = r#"<MPD mediaPresentationDuration="PT8S"><Period>
          <AdaptationSet mimeType="video/mp4"><Representation id="m" height="720" bandwidth="800000"/></AdaptationSet>
          <AdaptationSet mimeType="audio/mp4" lang="en"><Representation id="a" bandwidth="64000"/></AdaptationSet>
          <AdaptationSet mimeType="video/webm"><Representation id="v" height="720" bandwidth="650000"/></AdaptationSet>
          <AdaptationSet mimeType="audio/webm" lang="en"><Representation id="o" codecs="opus" bandwidth="96000"/></AdaptationSet>
        </Period></MPD>"#;
        let webm = SitePreset { format: Container::Webm, ..Default::default() };
        let mp4 = SitePreset { format: Container::Mp4, ..Default::default() };
        let video = dash_video(xml, &base, &[]).unwrap();
        assert_eq!(video.variants.len(), 2);
        let index = webm.choice(&video);
        assert_eq!(video.metadata(index).estimate, Some(746000));
        assert_eq!(video.metadata(index).expects_audio, Some(true));
        assert_eq!(video.metadata(mp4.choice(&video)).estimate, Some(864000));
        let selected = Url::parse(&video.variants[index].url).unwrap();
        assert_eq!(selected.fragment(), Some("height=720&format=webm"));
        let parsed = dash::parse(xml, &selected).unwrap();
        let (picture, sound) = parsed.choose(Some(720), &[]).unwrap();
        assert_eq!((picture.id.as_str(), sound.unwrap().id.as_str()), ("v", "o"));
        let no_audio = xml.replace("audio/webm", "text/plain");
        let fallback = dash_video(&no_audio, &base, &[]).unwrap();
        assert_eq!(fallback.variants.len(), 1);
        assert_eq!(fallback.variants[webm.choice(&fallback)].ext, "mp4");
        let cameras = xml.replace("<Representation id=\"m\"", "<Viewpoint value=\"front\"/><Representation id=\"m\"")
            .replace("<Representation id=\"v\"", "<Viewpoint value=\"rear\"/><Representation id=\"v\"");
        let views = dash_video(&cameras, &base, &[]).unwrap().variants;
        assert_eq!(views.len(), 2);
        assert!(views.iter().any(|v| v.ext == "webm" && v.angle == "Camera rear" && v.expects_audio == Some(true)));
        let muted = cameras.replace("audio/webm", "text/plain");
        assert_eq!(dash_video(&muted, &base, &[]).unwrap().variants.len(), 1);
    }

    #[test]
    fn inspector_uses_audio_preferences_and_preserves_explicit_audio_choices() {
        let mut url = Url::parse("https://media.example.org/index.mpd").unwrap();
        let xml = r#"<MPD mediaPresentationDuration="PT60S"><Period>
          <AdaptationSet mimeType="video/mp4"><Representation height="720" bandwidth="800000"/></AdaptationSet>
          <AdaptationSet mimeType="audio/mp4" lang="fr"><Representation bandwidth="256000"/></AdaptationSet>
          <AdaptationSet mimeType="audio/mp4" lang="en"><Role value="main"/><Representation bandwidth="64000"/></AdaptationSet>
        </Period></MPD>"#;
        let prefs = ["fr".to_string()];
        assert_eq!(dash_video(xml, &url, &[]).unwrap().metadata(0).estimate, Some(6_480_000));
        assert_eq!(dash_video(xml, &url, &prefs).unwrap().metadata(0).estimate, Some(7_920_000));
        url.set_fragment(Some("audio=en"));
        let picked = dash_video(xml, &url, &prefs).unwrap();
        assert_eq!(picked.metadata(0).estimate, Some(6_480_000));
        assert!(picked.variants[0].url.ends_with("#height=720&audio=en"));

        let master = "#EXTM3U\n\
            #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",LANGUAGE=\"en\",DEFAULT=YES,URI=\"en.m3u8\"\n\
            #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",LANGUAGE=\"fr\",URI=\"fr.m3u8\"\n\
            #EXT-X-STREAM-INF:BANDWIDTH=1000000,RESOLUTION=1280x720,AUDIO=\"a\"\nvideo.m3u8";
        let hls = hls_video(master, &url, &prefs).unwrap();
        assert_eq!(hls.variants[0].audio.as_deref(), Some("https://media.example.org/fr.m3u8"));
        assert_eq!(hls.variants[1].url, "https://media.example.org/fr.m3u8");
    }

    #[test]
    fn dash_encoding_survives_reordering_and_rejects_changed_tracks() {
        let base = Url::parse("https://example.org/movie.mpd?a=1#audio=en").unwrap();
        let section = r#"<Period duration="PT3S"><AdaptationSet mimeType="video/mp4" height="1080" width="1920">
          <Representation codecs="avc1.4d" frameRate="30000/1001" bandwidth="100"><BaseURL>film.mp4</BaseURL></Representation>
          <Representation codecs="avc1.4d" frameRate="60" bandwidth="200"><BaseURL>sports.mp4</BaseURL></Representation>
          <Representation codecs="hvc1.1" frameRate="60" bandwidth="500">
            <SupplementalProperty schemeIdUri="urn:mpeg:mpegB:cicp:TransferCharacteristics" value="16"/>
            <BaseURL>hdr.mp4</BaseURL></Representation>
          <Representation codecs="hvc1.1" frameRate="60" bandwidth="400"><BaseURL>hevc.mp4</BaseURL></Representation>
        </AdaptationSet><AdaptationSet mimeType="audio/mp4" lang="en"><Representation bandwidth="20"><BaseURL>en.m4a</BaseURL></Representation></AdaptationSet></Period>"#;
        let xml = format!("<MPD>{section}{section}</MPD>");
        let choices = dash_video(&xml, &base, &[]).unwrap().variants;
        assert_eq!(choices.len(), 4);
        for (encoding, name, token) in [
            ("H.264 · 29.97 fps", "film.mp4", "avc1-29970-0"),
            ("H.264 · 60 fps", "sports.mp4", "avc1-60000-0"),
            ("HEVC · 60 fps · HDR (PQ)", "hdr.mp4", "hvc1-60000-16"),
            ("HEVC · 60 fps", "hevc.mp4", "hvc1-60000-0"),
        ] {
            let choice = choices.iter().find(|v| v.encoding == encoding).unwrap();
            assert!(choice.url.ends_with(&format!("#height=1080&encoding=1920-1080-{token}&audio=en")));
            let selected = Url::parse(&choice.url).unwrap();
            let parsed = dash::parse(&xml.replace("bandwidth=\"100\"", "bandwidth=\"800\""), &selected).unwrap();
            let (rep, sound) = parsed.choose(Some(1080), &[]).unwrap();
            assert_eq!(sound.unwrap().lang, "en");
            let files = parsed.playlist(rep).unwrap().segments;
            assert_eq!(files.len(), 2);
            assert!(files.iter().all(|s| s.url.ends_with(name)));
            assert!(dash::parse(&xml.replace("1080", "720"), &selected).is_err());
            let later = format!("<MPD>{section}{}</MPD>", section.replace("1080", "720"));
            assert!(dash::parse(&later, &selected).unwrap().choose(Some(1080), &[]).is_err());
        }
        let playlist = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000,RESOLUTION=1920x1080,CODECS=\"hvc1.1,mp4a.40.2\",FRAME-RATE=60,VIDEO-RANGE=HLG\nv.m3u8\n";
        assert_eq!(hls_video(playlist, &base, &[]).unwrap().variants[0].encoding, "HEVC · 60 fps · HDR (HLG)");
    }

    #[test]
    fn dash_sparse_video_uses_known_codecs_and_respects_conflicts() {
        let url = Url::parse("https://media.example/show.mpd").unwrap();
        let read = |attrs: &str| dash::parse(&format!("<MPD><Period><AdaptationSet><Representation {attrs}/></AdaptationSet></Period></MPD>"), &url).unwrap();
        assert!(read(r#"codecs="avc1.4d" width="1024""#).representations[0].is_video());
        assert!(read(r#"codecs="vp09.00" frameRate="30""#).representations[0].is_webm());
        for attrs in [r#"codecs="avc1.4d" contentType="image""#, r#"codecs="vp9" mimeType="audio/webm""#,
            r#"codecs="av01" audioSamplingRate="44000""#, r#"codecs="mp4a.40.2""#, r#"codecs="wvtt""#, r#"width="900""#] {
            assert!(!read(attrs).representations[0].is_video(), "{attrs}");
        }
    }

    #[test]
    fn dash_camera_choice_round_trips_across_quality_audio_and_period_changes() {
        let url = Url::parse("https://media.example/class.mpd#audio=en").unwrap();
        let period = r#"<Period duration="PT4S">
            <AdaptationSet mimeType="video/mp4"><Viewpoint value="left &amp; wide"/><Label>Board</Label>
              <Representation id="board" height="720" bandwidth="100"><BaseURL>board.mp4</BaseURL></Representation>
            </AdaptationSet>
            <AdaptationSet mimeType="video/mp4"><Viewpoint value="right"/><Label>Presenter</Label>
              <Representation id="speaker" height="720" bandwidth="200"><BaseURL>speaker.mp4</BaseURL></Representation>
            </AdaptationSet>
            <AdaptationSet mimeType="audio/mp4" lang="en"><Representation id="en"><BaseURL>en.m4a</BaseURL></Representation></AdaptationSet>
        </Period>"#;
        let xml = format!("<MPD>{period}{period}</MPD>");
        let video = dash_video(&xml, &url, &[]).unwrap();
        assert_eq!(video.variants.len(), 2);
        let board = video.variants.iter().find(|v| v.angle == "Board").unwrap();
        assert!(board.url.ends_with("#height=720&view=v%3Aleft+%26+wide&audio=en"));
        let selected = Url::parse(&board.url).unwrap();
        let mpd = dash::parse(&xml, &selected).unwrap();
        let (picture, audio) = mpd.choose(Some(720), &[]).unwrap();
        assert_eq!(audio.unwrap().lang, "en");
        let files = mpd.playlist(picture).unwrap().segments;
        assert_eq!(files.len(), 2);
        assert!(files.iter().all(|s| s.url.ends_with("/board.mp4")));
        assert!(dash::parse(&xml.replace("left", "rear"), &selected).is_err());
        let changed = format!("<MPD>{period}{}</MPD>", period.replace("left", "rear"));
        let later = dash::parse(&changed, &selected).unwrap();
        assert!(later.choose(Some(720), &[]).is_err());
    }

    #[test]
    fn hls_angles_keep_their_group_and_the_main_camera_remains_preferred() {
        let url = Url::parse("https://media.example.org/main.m3u8").unwrap();
        let master = r#"#EXTM3U
#EXT-X-MEDIA:TYPE=VIDEO,GROUP-ID="g",NAME="Front"
#EXT-X-MEDIA:TYPE=VIDEO,GROUP-ID="g",NAME="Side",URI="side.m3u8"
#EXT-X-MEDIA:TYPE=VIDEO,GROUP-ID="g",NAME="Duplicate",URI="side.m3u8"
#EXT-X-MEDIA:TYPE=VIDEO,GROUP-ID="g",NAME="Invalid",URI="file:///tmp/x"
#EXT-X-MEDIA:TYPE=VIDEO,GROUP-ID="unused",NAME="Rear",URI="rear.m3u8"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="a",LANGUAGE="en",URI="sound.m3u8"
#EXT-X-STREAM-INF:VIDEO="g",AUDIO="a",RESOLUTION=1280x720,BANDWIDTH=500000
main-camera.m3u8"#;
        let item = hls_video(master, &url, &[]).unwrap();
        assert_eq!(item.variants.len(), 3);
        let side = &item.variants[0];
        assert_eq!(side.angle, "Side");
        assert_eq!(side.height, 720);
        assert_eq!(side.language, "en");
        assert_eq!(side.master.as_deref(), Some(url.as_str()));
        assert_eq!(side.audio.as_deref(), Some("https://media.example.org/sound.m3u8"));
        assert!(side.url.ends_with("/side.m3u8"));
        assert_eq!(item.variants[item.preferred(Quality::Hd)].angle, "Front");
    }

    #[test]
    fn discovery_blocks_private_destinations_and_bad_playlist_references() {
        let url = Url::parse("https://media.example.org/m.m3u").unwrap();
        for entry in [
            "file:///bad",
            "javascript:void(0)",
            "//localhost/x",
            "//127.0.0.1/x",
            "//[::1]/x",
            "//192.168.1.2/test",
            "//user:password@files.org/a.mp4",
            "http://files.org",
        ] {
            assert!(related(&url, entry).is_none(), "{entry}");
        }
        let items = m3u("#EXTM3U\n#EXTINF:96,A track\ntrack.mp3\ntrack.mp3\nhttps://media.example.org/movie.mp4\nfile:///bad", &url);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].info.title, "A track");
        assert_eq!(items[0].info.playlist_name("A track.mp3", Default::default()), "01 - A track.mp3");
        assert_eq!(items[1].info.playlist_name("Movie.mp4", Default::default()), "03 - Movie.mp4");
        assert!(items[0].variants[0].audio_only);
        let nested = m3u("#EXTM3U\nshow.m3u8\nshow.mpd\nshow.mp4", &url);
        assert!(nested[0].deferred && nested[1].deferred && !nested[2].deferred);
        let protected = "#EXTM3U\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"secret\"\n#EXTINF:5,\nclip.ts\n#EXT-X-ENDLIST";
        assert!(hls_video(protected, &url, &[]).is_err());
        let live = "#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXTINF:5,\nvideo.ts\n";
        let live = hls_video(live, &url, &[]).unwrap().metadata(0);
        assert!(live.live);
        assert!(live.playlist_position.is_none());
        assert_eq!((live.duration, live.estimate), (0, None));
    }

    #[tokio::test]
    async fn find_videos_lists_feed_entries_instead_of_the_xml_response() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            for _ in 0..6 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = [0; 4096];
                let n = socket.read(&mut buf).await.unwrap();
                let request = String::from_utf8_lossy(&buf[..n]);
                let target = request.lines().next().unwrap();
                let (mime, body) = match target {
                    "GET /feed HTTP/1.1" => ("application/rss+xml", r#"<rss><channel><item><title>First</title>
                        <enclosure length="600000" type="video/mp4" url="clip.mp4?sig=a%2Bb"/></item></channel></rss>"#),
                    "GET /show.atom HTTP/1.1" => ("application/octet-stream", r#"<feed xmlns="http://www.w3.org/2005/Atom">
                        <entry><link rel="enclosure" type="video/mp4" href="clip.mp4?sig=a%2Bb"/></entry></feed>"#),
                    "GET /mrss.xml HTTP/1.1" => ("application/xml", r#"<rss xmlns:media="http://search.yahoo.com/mrss/">
                        <channel><item><media:content medium="video" fileSize="600000" url="clip.mp4?sig=a%2Bb"/></item></channel></rss>"#),
                    "GET /index.asx HTTP/1.1" => ("video/x-ms-asf", r#"<ASX><ENTRY><REF HREF="clip.mp4?sig=a%2Bb"/></ENTRY></ASX>"#),
                    "HEAD /clip.mp4?sig=a%2Bb HTTP/1.1" => {
                        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 600000\r\nContent-Type: video/mp4\r\nConnection: close\r\n\r\n").await.unwrap();
                        continue;
                    }
                    other => panic!("unexpected request {other}"),
                };
                let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                socket.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        for path in ["feed", "show.atom", "mrss.xml", "index.asx"] {
            let items = inspect(&format!("{base}/{path}"), &RequestOptions::default(), &super::super::Preferences::default(), true).await.unwrap();
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].variants[0].url, format!("{base}/clip.mp4?sig=a%2Bb"));
            assert_eq!(items[0].metadata(0).estimate, Some(600000));
        }
        tokio::time::timeout(Duration::from_secs(5), server).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn media_inspection_uses_whole_lengths_for_direct_get_and_page_head() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            for _ in 0..8 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = [0; 4096];
                let n = socket.read(&mut buf).await.unwrap();
                let request = String::from_utf8_lossy(&buf[..n]);
                let mut words = request.split_whitespace();
                let method = words.next().unwrap();
                let path = words.next().unwrap();
                if path == "/watch" {
                    let body = "<video src='clip.mp4'></video>";
                    let page = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    socket.write_all(page.as_bytes()).await.unwrap();
                    continue;
                }
                let range = match path {
                    "/clip.mp4" => "Content-Range: bytes 0-1023/10485760\r\n",
                    "/unknown" => "Content-Range: bytes 0-1023/*\r\n",
                    "/invalid" => "Content-Range: bytes 0-1023/512\r\n",
                    "/short" => "Content-Range: bytes 0-511/10485760\r\n",
                    "/missing" => "",
                    "/compressed" => "Content-Encoding: gzip\r\nContent-Range: bytes 0-1023/10485760\r\n",
                    other => panic!("unexpected request {other}"),
                };
                let headers = format!("HTTP/1.1 206 Partial Content\r\nContent-Type: video/mp4\r\nContent-Length: 1024\r\n{range}Connection: close\r\n\r\n");
                socket.write_all(headers.as_bytes()).await.unwrap();
                if method == "GET" {
                    let _ = socket.write_all(&[0; 1024]).await;
                }
            }
        });
        let mut sizes = Vec::new();
        for path in ["clip.mp4", "watch", "unknown", "invalid", "short", "missing", "compressed"] {
            let videos = inspect(&format!("{base}/{path}"), &RequestOptions::default(), &super::super::Preferences::default(), true).await.unwrap();
            sizes.push(videos[0].metadata(0).estimate);
        }
        tokio::time::timeout(Duration::from_secs(5), server).await.unwrap().unwrap();
        assert_eq!(sizes, [Some(10_485_760), Some(10_485_760), None, None, None, None, None]);
    }

    #[tokio::test]
    async fn page_inspection_follows_a_master_and_estimates_bytes_without_downloading_video() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            for _ in 0..9 {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut b = [0; 4096];
                let n = s.read(&mut b).await.unwrap();
                let req = String::from_utf8_lossy(&b[..n]);
                let (mime,body)=match req.split_whitespace().nth(1).unwrap(){
                    "/watch"=>("text/html","<title>Demo</title><video src='master.m3u8'></video>"),
                    "/both"=>("text/html","<title>Demo</title><video src='live.m3u8'></video><video src='master.m3u8'></video>"),
                    "/live.m3u8"=>("application/vnd.apple.mpegurl","#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXTINF:5,\nvideo.ts\n"),
                    "/master.m3u8"=>("application/vnd.apple.mpegurl","#EXTM3U\n#EXT-X-DEFINE:NAME=\"prefix\",VALUE=\"part\"\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio\",DEFAULT=YES,URI=\"sound.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=1280x720,AUDIO=\"audio\"\nsmall.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=1800000,AVERAGE-BANDWIDTH=1200000,RESOLUTION=1920x1080,AUDIO=\"audio\"\nlarge.m3u8\n"),
                    "/large.m3u8"=>("application/vnd.apple.mpegurl","#EXTM3U\n#EXT-X-DEFINE:IMPORT=\"prefix\"\n#EXT-X-TARGETDURATION:6\n#EXTINF:5,\n{$prefix}.ts\n#EXT-X-ENDLIST\n"),
                    "/direct"=>("video/mp4","mp4"),
                    other=>panic!("Unexpected request {other}")
                };
                s.write_all(
                    format!("HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                        .as_bytes(),
                )
                .await
                .unwrap();
            }
        });
        let videos =
            inspect(&format!("{base}/watch"), &RequestOptions::default(), &super::super::Preferences::default(), true).await.unwrap();
        assert_eq!(videos.len(), 1);
        let v = &videos[0];
        assert!(!v.info.live);
        assert_eq!(v.info.title, "Demo");
        assert_eq!(v.info.duration, 5);
        assert_eq!(v.metadata(0).estimate, Some(750000));
        assert_eq!(v.variants.len(), 3);
        assert_eq!(v.preferred(Quality::Audio), 2);
        assert!(v.variants[0].audio.as_ref().unwrap().ends_with("/sound.m3u8"));
        let live =
            inspect(&format!("{base}/live.m3u8"), &RequestOptions::default(), &super::super::Preferences::default(), true).await.unwrap();
        assert!(live[0].info.live && live[0].metadata(0).estimate.is_none());
        let both =
            inspect(&format!("{base}/both"), &RequestOptions::default(), &super::super::Preferences::default(), true).await.unwrap();
        assert_eq!(both.len(), 2);
        assert!(both.iter().any(|v| v.info.live && v.metadata(0).estimate.is_none()));
        assert!(both.iter().any(|v| !v.info.live && v.metadata(0).estimate == Some(750000)));
        let direct =
            inspect(&format!("{base}/direct"), &RequestOptions::default(), &super::super::Preferences::default(), true).await.unwrap();
        assert_eq!(direct[0].metadata(0).estimate, Some(3));
        server.await.unwrap();
    }
}
