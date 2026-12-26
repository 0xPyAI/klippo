//! Re-inspect only known video pages. Automatic recovery has no authority to
//! choose a different quality, forward a saved login or discard partial data.
use super::{choices_for, file_verdict, stream_verdict, DownloadItem, DownloadKind, NewAddress, RefreshVerdict};
use crate::core::{
    http::{self, RequestOptions},
    video,
};
use crate::gui::manager;
use url::Url;

const EXPIRY_MARGIN: i64 = 90;

fn deadline(url: &Url) -> Option<i64> {
    let mut signed_at = None;
    let mut lifetime = None;
    let mut expires = None;
    for (key, value) in url.query_pairs() {
        match key.to_ascii_lowercase().as_str() {
            "expires" | "expire" | "expiry" | "exp" => {
                if let Ok(mut timestamp) = value.parse::<i64>() {
                    if timestamp >= 1_000_000_000_000 {
                        timestamp /= 1000;
                    }
                    if timestamp >= 1_000_000_000 {
                        expires = Some(timestamp);
                    }
                }
            }
            "x-amz-date" | "x-goog-date" => {
                signed_at = chrono::NaiveDateTime::parse_from_str(&value, "%Y%m%dT%H%M%SZ").ok().map(|v| v.and_utc().timestamp());
            }
            "x-amz-expires" | "x-goog-expires" => lifetime = value.parse::<u32>().ok(),
            _ => {}
        }
    }
    expires.or_else(|| signed_at?.checked_add(lifetime? as i64))
}

fn links(item: &DownloadItem) -> impl Iterator<Item = Url> + '_ {
    [Some(item.url.as_str()), item.audio_url.as_deref(), item.master_url.as_deref()].into_iter().flatten().filter_map(video::web_url)
}

pub(in crate::gui) fn expiry(item: &DownloadItem) -> Option<i64> {
    links(item).filter_map(|url| deadline(&url)).min()
}

pub(in crate::gui) fn expiring(item: &DownloadItem, now: i64) -> bool {
    expiry(item).is_some_and(|t| t <= now.saturating_add(EXPIRY_MARGIN))
}

pub(in crate::gui) fn expired_error(item: &DownloadItem, error: &str) -> bool {
    let e = error.to_ascii_lowercase();
    if e.contains("http 401") || e.contains("http 407") || e.contains("certificate") || e.contains("saved parts") {
        return false;
    }
    e.contains("expired")
        || e.contains("http 410")
        || (e.contains("http 403") || e.contains("http 404") || error.contains(http::WEBPAGE_HELP))
            && links(item).any(|url| {
                deadline(&url).is_some()
                    || url.query_pairs().any(|(key, _)| {
                        matches!(
                            key.to_ascii_lowercase().as_str(),
                            "sig" | "signature" | "token" | "policy" | "hdnea" | "x-amz-signature" | "x-goog-signature"
                        )
                    })
            })
}

pub(in crate::gui) fn auto_page(item: &DownloadItem) -> Option<String> {
    if item.private
        || item.media.live
        || item.youtube.is_some()
        || !matches!(item.kind, DownloadKind::Http | DownloadKind::Hls)
        || !item.replayable_request()
        || item.cookies.is_some()
        || item.username.is_some()
        || item.password.is_some()
        || item.via_browser_proxy
        || item.media.is_empty() && item.kind != DownloadKind::Hls && item.category != crate::gui::state::Category::Video
    {
        return None;
    }
    let source = video::web_url(&item.url)?;
    let page = super::page_for(item)?;
    let mut page = video::discover::related(&source, &page)?;
    if page == source || http::browser_download_help(page.as_str()).is_some() || http::browser_download_help(&item.url).is_some() {
        return None;
    }
    page.set_fragment(None);
    Some(page.into())
}

// Compare stable URLs without time limits. Leave track selectors and other
// identifiers intact, including DASH representation fragments.
fn asset(link: &str) -> Option<String> {
    let mut url = video::web_url(link)?;
    let params: Vec<_> = url
        .query_pairs()
        .filter(|(k, _)| !matches!(k.to_ascii_lowercase().as_str(), "exp" | "expire"))
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    url.set_query(None);
    if !params.is_empty() {
        url.query_pairs_mut().extend_pairs(params);
    }
    video::identity(url.as_str())
}

fn matches_selection(item: &DownloadItem, address: &NewAddress) -> bool {
    let old = &item.media;
    let next = &address.media;
    if !address.compatible_kind(item)
        || next.live
        || old.audio_only != next.audio_only
        || old.height != 0 && old.height != next.height
        || !old.format_id.is_empty() && old.format_id != next.format_id
        || !old.source_id.is_empty() && old.source_id != next.source_id
        || !old.audio_language.is_empty() && !old.audio_language.eq_ignore_ascii_case(&next.audio_language)
        || old.expects_audio == Some(true) && next.expects_audio == Some(false)
        || item.audio_url.is_some() != address.audio_url.is_some()
        || old.duration > 0 && next.duration > 0 && old.duration.abs_diff(next.duration) > 2
        || item.subtitles.as_ref().is_some_and(|chosen| {
            chosen.iter().any(|c| !next.captions.iter().any(|n| n.lang == c.lang && n.auto == c.auto && n.forced == c.forced))
        })
    {
        return false;
    }
    let Some(base) = video::web_url(&item.url) else { return false };
    if [Some(address.url.as_str()), address.audio_url.as_deref(), address.master_url.as_deref()]
        .into_iter()
        .flatten()
        .any(|s| video::discover::related(&base, s).is_none())
    {
        return false;
    }
    let known_format = !old.source_id.is_empty() && !old.format_id.is_empty();
    let same_path = asset(&item.url).is_some_and(|a| asset(&address.url) == Some(a))
        && item.audio_url.as_deref().and_then(asset) == address.audio_url.as_deref().and_then(asset);
    known_format || same_path
}

fn select(item: &DownloadItem, choices: Vec<NewAddress>, now: i64) -> Result<NewAddress, String> {
    let mut matches = choices.into_iter().filter(|c| matches_selection(item, c));
    let mut address = matches.next().ok_or("The original video and format could not be confirmed.")?;
    if matches.any(|other| other != address) {
        return Err("More than one video matches the original.".into());
    }
    if address.url == item.url && address.audio_url == item.audio_url && address.master_url == item.master_url {
        return Err("The source page still offers the old link.".into());
    }
    if [Some(address.url.as_str()), address.audio_url.as_deref(), address.master_url.as_deref()]
        .into_iter()
        .flatten()
        .filter_map(video::web_url)
        .any(|u| deadline(&u).is_some_and(|t| t <= now))
    {
        return Err("The source page returned another expired link.".into());
    }
    if address.stream && stream_verdict(item, &mut address) != RefreshVerdict::Continue {
        return Err("The stream selection has changed.".into());
    }
    Ok(address)
}

pub(in crate::gui) async fn renew(
    item: DownloadItem,
    page: String,
    mut options: RequestOptions,
    prefs: video::Preferences,
) -> Result<NewAddress, String> {
    let videos = video::discover::inspect(&page, &options, &prefs, false).await?;
    let choices = choices_for(videos, &item.media, &item.url, item.kind == DownloadKind::Hls);
    let mut address = select(&item, choices, chrono::Utc::now().timestamp())?;
    if item.kind == DownloadKind::Http {
        if let Some(value) = address.referer.as_deref().and_then(|r| reqwest::header::HeaderValue::from_str(r).ok()) {
            options.headers.insert(reqwest::header::REFERER, value);
        }
        let dir = item.save_path.parent().unwrap_or_else(|| std::path::Path::new("."));
        let probe = manager::probe(&address.url, dir, options).await?;
        if probe.content_type.as_deref().is_some_and(|mime| http::html_mime(mime) || video::discover::manifest_type(mime)) {
            return Err("The replacement is a web page or a playlist.".into());
        }
        // Before any bytes arrive the displayed size may be only an estimate.
        if item.downloaded_bytes > 0 && file_verdict(&item, &address, &probe) != RefreshVerdict::Continue {
            return Err("The server could not confirm the saved file version.".into());
        }
        address.media.estimate = probe.total_size;
    }
    Ok(address)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item() -> DownloadItem {
        serde_json::from_value(serde_json::json!({
            "id":1,"url":"https://cdn.example.com/v.mp4?expire=1900000000&sig=old","filename":"movie.mp4","save_path":"movie.mp4",
            "category":"Video","downloaded_bytes":0,"status":"Queued","speed_bps":0., "date_added":"","resumable":true,
            "connections":4, "segments":[], "media":{"page":"https://example.com/watch?v=1","height":720,"audio_language":"en"}
        }))
        .unwrap()
    }

    #[test]
    fn recognizes_signed_deadlines_but_not_unrelated_parameters_or_logins() {
        let mut d = item();
        assert!(!expiring(&d, 1_899_999_909));
        assert!(expiring(&d, 1_899_999_910));
        assert!(expired_error(&d, "HTTP 403 Forbidden"));
        assert!(!expired_error(&d, "HTTP 401 expired login"));
        d.url = "https://cdn.example.com/v.mp4?expiry=50".into();
        assert!(!expired_error(&d, "HTTP 403 Forbidden"));
        assert!(!expiring(&d, 1_900_000_000));
        d.audio_url = Some("https://cdn.example.com/sound?EXPIRES=1800000000000".into());
        assert!(expiring(&d, 1_900_000_000));
        let signed = Url::parse("https://cdn.example.com/v?X-Amz-Expires=3600&X-Amz-Date=20260101T000000Z").unwrap();
        assert_eq!(deadline(&signed), Some(1_767_229_200));
    }

    #[test]
    fn requires_one_unambiguous_unchanged_selection_and_a_new_link() {
        let d = item();
        let mut link = NewAddress::typed("https://cdn.example.com/v.mp4?expire=2000000000&sig=new");
        link.media = d.media.clone();
        assert!(select(&d, vec![link.clone()], 1_900_000_000).is_ok());
        assert!(select(&d, vec![link.clone()], 2_000_000_000).is_err());
        let mut other = link.clone();
        other.url.push('2');
        assert!(select(&d, vec![other, link.clone()], 1_900_000_000).is_err());
        link.media.height = 1080;
        assert!(!matches_selection(&d, &link));
        link.media.height = 720;
        link.media.audio_language = "fr".into();
        assert!(!matches_selection(&d, &link));
        link.media = d.media.clone();
        link.url = "https://cdn.example.com/other.mp4".into();
        assert!(!matches_selection(&d, &link));
        link.url = d.url.clone();
        assert!(select(&d, vec![link], 1_800_000_000).is_err());
    }

    #[test]
    fn only_public_video_pages_can_be_rediscovered_automatically() {
        let mut d = item();
        assert_eq!(auto_page(&d).as_deref(), Some(d.media.page.as_str()));
        d.private = true;
        assert!(auto_page(&d).is_none());
        d.private = false;
        d.cookies = Some("session".into());
        assert!(auto_page(&d).is_none());
        d.cookies = None;
        d.post_data = Some("one time".into());
        assert!(auto_page(&d).is_none());
        d.post_data = None;
        d.media.page = "http://127.0.0.1/local".into();
        assert!(auto_page(&d).is_none());
        d.media.page = d.url.clone();
        assert!(auto_page(&d).is_none());
    }
}
