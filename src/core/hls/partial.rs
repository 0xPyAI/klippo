//! Low-latency HLS uses a common media sequence number for a parent and
//! its parts. Index them separately so durations, maps and sequence numbers
//! for ordinary HLS downloads remain unchanged.
use super::*;

/// A copied blocking-reload URL describes one update. Request a complete
/// window while preserving the byte spelling and order of signed fields.
pub(crate) fn playlist_url(url: &str) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;
    let (path, fragment) = url.split_at(url.find('#').unwrap_or(url.len()));
    let Some((base, query)) = path.split_once('?') else { return Cow::Borrowed(url) };
    if !query.contains('_') {
        return Cow::Borrowed(url);
    }
    let directive = |pair: &str| {
        let Some((key, value)) = pair.split_once('=') else { return false };
        if key.eq_ignore_ascii_case("_HLS_skip") {
            return value.eq_ignore_ascii_case("YES") || value.eq_ignore_ascii_case("v2");
        }
        (key.eq_ignore_ascii_case("_HLS_msn") || key.eq_ignore_ascii_case("_HLS_part"))
            && !value.is_empty()
            && value.bytes().all(|byte| byte.is_ascii_digit())
    };
    if !query.split('&').any(directive) {
        return Cow::Borrowed(url);
    }
    let kept = query.split('&').filter(|pair| !directive(pair)).collect::<Vec<_>>().join("&");
    let separator = if kept.is_empty() { "" } else { "?" };
    Cow::Owned(format!("{base}{separator}{kept}{fragment}"))
}

#[derive(Debug, Clone)]
pub(super) struct Part {
    pub segment: HlsSegment,
    pub ms: u64,
    pub gap: bool,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct LowLatency {
    pub(super) target_ms: u64,
    pub(super) groups: BTreeMap<usize, Vec<Part>>,
    pub(super) skipped: bool,
    count: usize,
}

pub(super) fn milliseconds(attrs: &str, field: &str) -> Result<u64, BoxError> {
    let secs = attr_value(attrs, field)
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|n| n.is_finite() && *n > 0. && *n <= 600.)
        .ok_or("Invalid low-latency HLS duration.")?;
    Ok(((secs * 1000.).round() as u64).max(1))
}

impl LowLatency {
    pub(super) fn add(&mut self, index: usize, attrs: &str, base: &Url) -> Result<(), BoxError> {
        let group = self.groups.entry(index).or_default();
        if group.len() >= 4096 || self.count >= 32768 {
            return Err("Too many low-latency HLS parts.".into());
        }
        let ms = milliseconds(attrs, "DURATION")?;
        let uri = attr_value(attrs, "URI").filter(|u| !u.is_empty()).ok_or("Missing HLS part address.")?;
        let url = base.join(&uri)?;
        if !matches!(url.scheme(), "http" | "https") || url.as_str().len() > 16384 {
            return Err("Unsupported HLS part address.".into());
        }
        let range = if let Some(spec) = attr_value(attrs, "BYTERANGE") {
            let offset = if spec.contains('@') {
                0
            } else {
                group
                    .last()
                    .filter(|p| p.segment.url == url.as_str())
                    .and_then(|p| p.segment.byte_range)
                    .and_then(|(a, b)| a.checked_add(b))
                    .ok_or("An HLS part has no previous byte range.")?
            };
            Some(parse_byte_range(&spec, offset).ok_or("Invalid HLS part range.")?)
        } else {
            None
        };
        let gap = attr_value(attrs, "GAP").is_some_and(|s| s.eq_ignore_ascii_case("YES"));
        let segment = HlsSegment { url: url.into(), mirrors: None, byte_range: range, key: None };
        group.push(Part { segment, ms, gap });
        self.count += 1;
        if self.target_ms == 0 {
            self.target_ms = ms;
        }
        Ok(())
    }
}

impl MediaPlaylist {
    /// Collapse missing slots only for finished downloads. Resolve ranges
    /// and sequence-dependent values first, keep the last applicable map
    /// and drop headers that no surviving segment uses.
    pub(crate) fn omit_gaps(&mut self) {
        if self.live || self.gaps.is_empty() {
            return;
        }
        let mut changes = std::mem::take(&mut self.map_changes);
        let mut map = self.init.take();
        let mut pos = 0;
        for i in 0..self.segments.len() {
            if let Some(new) = changes.remove(&i) {
                map = Some(new);
            }
            if self.gaps.contains(&i) {
                continue;
            }
            if let Some(header) = map.take() {
                if pos == 0 {
                    self.init = Some(header);
                } else {
                    self.map_changes.insert(pos, header);
                }
            }
            self.segments.swap(pos, i);
            self.durations_ms.swap(pos, i);
            pos += 1;
        }
        self.segments.truncate(pos);
        self.durations_ms.truncate(pos);
        self.partial.groups.clear();
        self.gaps.clear();
    }

    /// A finished playlist normally ends with a full segment. Some servers
    /// close with completed parts instead. Append only that unmatched tail.
    pub(crate) fn finish_parts(&mut self) -> Result<u64, BoxError> {
        if self.live {
            return Ok(0);
        }
        let Some(tail) = self.partial.groups.remove(&self.segments.len()) else { return Ok(0) };
        if tail.iter().any(|p| p.gap) {
            return Err("The final HLS segment has missing parts.".into());
        }
        let mut duration = 0;
        for part in tail {
            self.segments.push(part.segment);
            self.durations_ms.push(part.ms);
            duration += part.ms;
        }
        Ok(duration)
    }
}
