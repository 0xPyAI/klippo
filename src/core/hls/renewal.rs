//! Recover a selected live rendition after its temporary address expires.
//! Only the original master can supply a replacement. Never substitute the
//! highest quality or another camera/language when the match is ambiguous.
use super::*;
use crate::core::video::web_url;

#[derive(Debug)]
pub(crate) struct Parent {
    address: String,
    imports: Definitions,
}

#[derive(Debug)]
pub(super) struct Expired(pub String);

impl std::fmt::Display for Expired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Expired {}

fn stable(source: &str) -> Option<Url> {
    let mut url = web_url(&playlist_url(source))?;
    if http::single_use_link(&url) {
        return None;
    }
    url.set_fragment(None);
    let pairs = url
        .query_pairs()
        .filter(|(key, _)| !http::temporary_parameter(key))
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect::<Vec<_>>();
    url.set_query(None);
    if !pairs.is_empty() {
        url.query_pairs_mut().extend_pairs(pairs);
    }
    Some(url)
}

// Without sequence numbers the previously committed segment must still
// be identifiable. A shared path with multiple opaque tokens is ambiguous.
pub(super) fn previous_segment(segments: &[HlsSegment], last: &HlsSegment) -> Option<usize> {
    let wanted = stable(&last.url)?;
    let mut matches =
        segments.iter().enumerate().filter(|(_, p)| p.byte_range == last.byte_range && stable(&p.url).as_ref() == Some(&wanted));
    let (index, _) = matches.next()?;
    matches.next().is_none().then_some(index)
}

fn replacement(text: &str, base: &Url, source: &str, stream: Stream) -> Option<String> {
    let wanted = stable(source)?;
    let mut variant = false;
    let mut candidate = None;
    for line in text.lines().map(str::trim).filter(|s| !s.is_empty()) {
        let address = if let Some(attrs) = line.strip_prefix("#EXT-X-MEDIA:") {
            let kind = if stream == Stream::Audio { "AUDIO" } else { "VIDEO" };
            if !attr_value(attrs, "TYPE").is_some_and(|s| s.eq_ignore_ascii_case(kind)) {
                continue;
            }
            let Some(uri) = attr_value(attrs, "URI") else { continue };
            base.join(&uri).ok()?
        } else if line.starts_with("#EXT-X-STREAM-INF:") {
            variant = stream == Stream::Video;
            continue;
        } else if !line.starts_with('#') && std::mem::take(&mut variant) {
            base.join(line).ok()?
        } else {
            continue;
        };
        if stable(address.as_str()).as_ref() == Some(&wanted) {
            if candidate.as_deref().is_some_and(|previous| previous != address.as_str()) {
                return None;
            }
            candidate = Some(address.to_string());
        }
    }
    candidate
}

impl Parent {
    pub(super) fn new(address: String, imports: Definitions) -> Arc<Self> {
        Arc::new(Self { address, imports })
    }

    pub(super) async fn refresh(
        &self,
        grabber: &HLSGrabber,
        client: &Client,
        current: &MediaPlaylist,
        stream: Stream,
    ) -> Result<MediaPlaylist, BoxError> {
        let invalid = "The master no longer offers the selected live track.";
        let (text, base) = fetch_if_playlist(&grabber.request, client, &self.address).await?.ok_or(invalid)?;
        let (expanded, defs) = variables::expand(&text, &base, &self.imports)?;
        if !matches!(parse_expanded(&expanded, &base, &[], None)?, Playlist::Master { .. }) {
            return Err(invalid.into());
        }
        let source = replacement(&expanded, &base, &current.source, stream).ok_or(invalid)?;
        let (text, base) = fetch_if_playlist(&grabber.request, client, &source).await?.ok_or(invalid)?;
        let (expanded, _) = variables::expand(&text, &base, &defs)?;
        let mut next = media_playlist(&expanded, &base)?;
        next.source = source;
        next.imports = defs;
        next.parent.clone_from(&current.parent);
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_unique_rendition_in_the_same_stream_can_replace_an_address() {
        let base = Url::parse("https://media.example/master").unwrap();
        let text = "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,URI=\"cam?sig=audio\"\n#EXT-X-STREAM-INF:BANDWIDTH=100\ncam?sig=one\n";
        let old = "https://media.example/cam?sig=old";
        assert_eq!(replacement(text, &base, old, Stream::Video).unwrap(), "https://media.example/cam?sig=one");
        assert_eq!(replacement(text, &base, old, Stream::Audio).unwrap(), "https://media.example/cam?sig=audio");
        let ambiguous = format!("{text}#EXT-X-STREAM-INF:BANDWIDTH=200\ncam?sig=two\n");
        assert_eq!(replacement(&ambiguous, &base, old, Stream::Video), None);
        for link in ["https://other.example/cam?sig=one", "https://media.example/cam?id=42", "https://media.example/other"] {
            assert_eq!(replacement(text, &base, link, Stream::Video), None);
        }
    }
}
