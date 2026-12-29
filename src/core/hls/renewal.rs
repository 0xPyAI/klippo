//! Recover a selected rendition after its temporary address or media server fails.
//! Only the original master can supply a replacement. Never substitute the
//! highest quality or another camera/language when the match is ambiguous.
use super::*;
use crate::core::video::web_url;

#[derive(Debug)]
pub(crate) struct Parent {
    address: String,
    imports: Definitions,
    choices: Vec<Choice>,
    captured: bool,
}

// The master can rotate the entire URL, including its hostname. Only a
// declared stable ID in the same kind of entry proves that two different
// paths carry the same rendition. Quality or language alone is ambiguous.
#[derive(Debug, PartialEq, Eq)]
struct Identity {
    stream: Stream,
    variant: bool,
    id: String,
    fields: Vec<String>,
}

#[derive(Debug)]
struct Choice {
    source: String,
    pathway: String,
    track: Identity,
}

fn choices(text: &str, base: &Url) -> Vec<Choice> {
    let mut out = Vec::new();
    let mut pending = None;
    for line in text.lines().map(str::trim).filter(|s| !s.is_empty()) {
        if out.len() >= 512 {
            return Vec::new();
        }
        let (attrs, stream, uri, variant) = if let Some(attrs) = line.strip_prefix("#EXT-X-MEDIA:") {
            let role = match attr_value(attrs, "TYPE").as_deref() {
                Some("AUDIO") => Stream::Audio,
                Some("VIDEO") => Stream::Video,
                _ => continue,
            };
            let Some(uri) = attr_value(attrs, "URI") else { continue };
            (attrs, role, uri, false)
        } else if let Some(attrs) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            pending = Some(attrs);
            continue;
        } else if !line.starts_with('#') {
            let Some(attrs) = pending.take() else { continue };
            (attrs, Stream::Video, line.to_string(), true)
        } else {
            continue;
        };
        let Some(source) = crate::core::video::discover::related(base, &uri) else {
            continue;
        };
        if http::single_use_link(&source) {
            continue;
        }
        let id = attr_value(attrs, if variant { "STABLE-VARIANT-ID" } else { "STABLE-RENDITION-ID" }).unwrap_or_default();
        if id.len() > 256 {
            continue;
        }
        let keys = if variant {
            ["RESOLUTION", "CODECS", "FRAME-RATE", "VIDEO-RANGE", "VIDEO", "AUDIO"]
        } else {
            ["LANGUAGE", "NAME", "CHANNELS", "CHARACTERISTICS", "ASSOC-LANGUAGE", "INSTREAM-ID"]
        };
        let fields = keys.iter().map(|k| attr_value(attrs, k).unwrap_or_default()).collect();
        out.push(Choice {
            source: source.into(),
            pathway: attr_value(attrs, "PATHWAY-ID").unwrap_or_default(),
            track: Identity {
                stream,
                variant,
                id,
                fields,
            },
        });
    }
    out
}

fn unique<'a>(list: &'a [Choice], source: &str, stream: Stream) -> Option<&'a Choice> {
    let mut matched = list.iter().filter(|c| c.track.stream == stream && c.source == source);
    let first = matched.next()?;
    matched
        .all(|c| c.track == first.track && c.pathway == first.pathway)
        .then_some(first)
}

fn alternatives(old: &[Choice], fresh: &[Choice], source: &str, stream: Stream) -> Vec<String> {
    let Some(original) = unique(old, source, stream).or_else(|| unique(fresh, source, stream)) else {
        return Vec::new();
    };
    if original.track.id.trim().is_empty() {
        return Vec::new();
    }
    let mut by_path = BTreeMap::new();
    for c in fresh.iter().filter(|c| c.track == original.track) {
        let entry = by_path.entry(&c.pathway).or_insert(Some(&c.source));
        if *entry != Some(&c.source) {
            *entry = None;
        }
    }
    let mut urls = Vec::new();
    for (_, choice) in by_path {
        if let Some(url) = choice.filter(|u| u.as_str() != source && unique(fresh, u, stream).is_some()) {
            if !urls.contains(url) {
                urls.push(url.clone());
            }
        }
        if urls.len() == 7 {
            break;
        }
    }
    urls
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
    let mut matches = segments
        .iter()
        .enumerate()
        .filter(|(_, p)| p.byte_range == last.byte_range && stable(&p.url).as_ref() == Some(&wanted));
    let (index, _) = matches.next()?;
    matches.next().is_none().then_some(index)
}

fn replacement(fresh: &[Choice], source: &str, stream: Stream) -> Option<String> {
    let wanted = stable(source)?;
    let mut candidate = None;
    for choice in fresh.iter().filter(|c| c.track.stream == stream) {
        if stable(&choice.source).as_ref() != Some(&wanted) {
            continue;
        }
        if candidate.is_some_and(|previous| previous != &choice.source) {
            return None;
        }
        candidate = Some(&choice.source);
    }
    candidate.cloned()
}

impl Parent {
    pub(super) fn new(address: String, imports: Definitions) -> Arc<Self> {
        Arc::new(Self {
            address,
            imports,
            choices: Vec::new(),
            captured: false,
        })
    }

    pub(super) fn capture(address: String, imports: Definitions, text: &str, base: &Url) -> Arc<Self> {
        Arc::new(Self {
            address,
            imports,
            choices: choices(text, base),
            captured: true,
        })
    }

    pub(super) async fn read(&self, request: &RequestOptions, client: &Client) -> Result<(Arc<Self>, Definitions), BoxError> {
        let invalid = "The original master playlist is no longer available.";
        let address = web_url(&self.address).filter(|u| !http::single_use_link(u)).ok_or(invalid)?;
        let (text, base) = fetch_if_playlist(request, client, address.as_str()).await?.ok_or(invalid)?;
        let (expanded, defs) = variables::expand(&text, &base, &self.imports)?;
        if !matches!(parse_expanded(&expanded, &base, &[], None)?, Playlist::Master { .. }) {
            return Err(invalid.into());
        }
        Ok((Self::capture(self.address.clone(), self.imports.clone(), &expanded, &base), defs))
    }

    pub(super) fn known(&self) -> bool {
        self.captured
    }

    pub(super) fn backups(&self, source: &str, stream: Stream) -> Vec<String> {
        alternatives(&self.choices, &self.choices, source, stream)
    }

    pub(super) async fn refresh(
        self: &Arc<Self>,
        grabber: &HLSGrabber,
        client: &Client,
        current: &MediaPlaylist,
        stream: Stream,
    ) -> Result<MediaPlaylist, BoxError> {
        let invalid = "The master no longer offers the selected live track.";
        // A failed server may also serve the master. Keep the last
        // confirmed backup list if the master is temporarily unavailable.
        let (fresh, defs, renewed) = match tokio::time::timeout(Duration::from_secs(7), self.read(&grabber.request, client)).await {
            Ok(Ok((fresh, defs))) => (fresh, defs, true),
            _ if self.known() => (self.clone(), current.imports.clone(), false),
            _ => return Err(invalid.into()),
        };
        let mut candidates = alternatives(&self.choices, &fresh.choices, &current.source, stream);
        if renewed {
            let original = unique(&self.choices, &current.source, stream);
            if let Some(url) = replacement(&fresh.choices, &current.source, stream) {
                let matches = unique(&fresh.choices, &url, stream).is_some_and(|new| original.is_none_or(|old| new.track == old.track));
                if matches && !candidates.contains(&url) {
                    if url == current.source {
                        candidates.push(url);
                    } else {
                        candidates.insert(0, url);
                    }
                }
            }
        }
        for source in candidates {
            let request = fetch_if_playlist(&grabber.request, client, &source);
            let Ok(Ok(Some((text, base)))) = tokio::time::timeout(Duration::from_secs(5), request).await else {
                continue;
            };
            let Ok((expanded, _)) = variables::expand(&text, &base, &defs) else {
                continue;
            };
            let Ok(mut next) = media_playlist(&expanded, &base) else { continue };
            if next.parts().any(|p| crate::core::video::discover::related(&base, &p.url).is_none()) {
                continue;
            }
            next.source = source;
            next.imports = defs;
            next.parent = Some(fresh);
            return Ok(next);
        }
        Err(invalid.into())
    }
}

// Do not contact another CDN until a part actually fails. A single lookup
// serves all concurrent part workers. Never splice different timelines.
pub(super) struct VodBackup {
    parent: Arc<Parent>,
    source: String,
    stream: Stream,
    imports: Definitions,
    sequence: Option<u64>,
    init: bool,
    durations: Vec<u64>,
    ranges: Vec<Option<(u64, u64)>>,
    sources: tokio::sync::OnceCell<Option<(Vec<String>, Definitions)>>,
    // Keep at most one alternative playlist, shared across all workers.
    parts: tokio::sync::Mutex<Option<(usize, Vec<HlsSegment>)>>,
}

impl VodBackup {
    pub(super) fn new(list: &MediaPlaylist, stream: Stream) -> Option<Arc<Self>> {
        let parent = list.parent.as_ref()?;
        if list.live
            || list.has_sections()
            || !list.gaps.is_empty()
            || list.durations_ms.len() != list.segments.len()
            || list.durations_ms.contains(&0)
            || list.parts().any(|p| p.key.is_some())
            || parent.known() && parent.backups(&list.source, stream).is_empty()
        {
            return None;
        }
        Some(Arc::new(Self {
            parent: parent.clone(),
            source: list.source.clone(),
            stream,
            imports: list.imports.clone(),
            sequence: list.sequence,
            init: list.init.is_some(),
            durations: list.durations_ms.clone(),
            ranges: list.parts().map(|p| p.byte_range).collect(),
            sources: tokio::sync::OnceCell::new(),
            parts: tokio::sync::Mutex::new(None),
        }))
    }

    async fn load(&self, client: &Client, request: &RequestOptions) -> Option<(Vec<String>, Definitions)> {
        let (master, defs) = if self.parent.known() {
            (self.parent.clone(), self.imports.clone())
        } else {
            self.parent.read(request, client).await.ok()?
        };
        Some((master.backups(&self.source, self.stream), defs))
    }

    pub(super) async fn part(
        &self,
        client: &Client,
        request: &RequestOptions,
        index: usize,
        original: &HlsSegment,
        start: usize,
    ) -> Option<(usize, HlsSegment)> {
        let (sources, defs) = self.sources.get_or_init(|| self.load(client, request)).await.as_ref()?;
        let mut cached = self.parts.lock().await;
        let mut begin = start;
        if let Some((slot, parts)) = cached.as_ref() {
            if *slot >= start {
                if let Some(part) = parts.get(index).filter(|p| p.url != original.url) {
                    return Some((*slot, part.clone()));
                }
                begin = *slot + 1;
            }
        }
        for (slot, target) in sources.iter().enumerate().skip(begin) {
            let fetch = fetch_if_playlist(request, client, target);
            let Ok(Ok(Some((text, base)))) = tokio::time::timeout(Duration::from_secs(7), fetch).await else {
                continue;
            };
            let Ok((body, _)) = variables::expand(&text, &base, defs) else {
                continue;
            };
            let Ok(other) = media_playlist(&body, &base) else { continue };
            if other.live
                || other.sequence != self.sequence
                || other.init.is_some() != self.init
                || !other.gaps.is_empty()
                || other.has_sections()
                || other.partial.skipped
                || other.durations_ms != self.durations
                || other.parts().map(|p| p.byte_range).ne(self.ranges.iter().copied())
                || other.parts().any(|p| {
                    p.key.is_some() || crate::core::video::discover::related(&base, &p.url).is_none_or(|u| http::single_use_link(&u))
                })
            {
                continue;
            }
            let parts: Vec<_> = other.init.into_iter().chain(other.segments).collect();
            let Some(part) = parts.get(index).filter(|p| p.url != original.url).cloned() else {
                continue;
            };
            *cached = Some((slot, parts));
            return Some((slot, part));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_ids_also_require_consistent_tracks_and_unambiguous_paths() {
        let base = Url::parse("https://media.example/master").unwrap();
        let master = "#EXT-X-STREAM-INF:BANDWIDTH=123,VIDEO=\"front\",AUDIO=\"en\",PATHWAY-ID=\"a\",STABLE-VARIANT-ID=\"s\"\nfirst\n";
        let old = choices(master, &base);
        let next = master.replace("first", "next");
        let backups = |s: &str| alternatives(&old, &choices(s, &base), "https://media.example/first", Stream::Video);
        assert_eq!(backups(&next), ["https://media.example/next"]);
        for invalid in [
            next.replace("front", "rear"),
            next.replace("\"en\"", "\"es\""),
            next.replace("next", "https://localhost/v"),
            next.replace("next", "https://user:pass@media.example/v"),
            format!("{next}{master}"),
            format!("{next}{}", next.replace("front", "else")),
        ] {
            assert!(backups(&invalid).is_empty());
        }
    }

    #[test]
    fn only_a_unique_rendition_in_the_same_stream_can_replace_an_address() {
        let base = Url::parse("https://media.example/master").unwrap();
        let text = "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,URI=\"cam?sig=audio\"\n#EXT-X-STREAM-INF:BANDWIDTH=100\ncam?sig=one\n";
        let old = "https://media.example/cam?sig=old";
        assert_eq!(
            replacement(&choices(text, &base), old, Stream::Video).unwrap(),
            "https://media.example/cam?sig=one"
        );
        assert_eq!(
            replacement(&choices(text, &base), old, Stream::Audio).unwrap(),
            "https://media.example/cam?sig=audio"
        );
        let ambiguous = format!("{text}#EXT-X-STREAM-INF:BANDWIDTH=200\ncam?sig=two\n");
        assert_eq!(replacement(&choices(&ambiguous, &base), old, Stream::Video), None);
        for link in [
            "https://other.example/cam?sig=one",
            "https://media.example/cam?id=42",
            "https://media.example/other",
        ] {
            assert_eq!(replacement(&choices(text, &base), link, Stream::Video), None);
        }
    }
}
