//! Keep alternatives inside their own period. A live update is a snapshot
//! of a moving window, never a finished one-period download.
use super::*;

pub(super) struct Period {
    pub first: usize,
    pub start: Option<f64>,
    pub duration: Option<f64>,
    pub id: String,
}

#[derive(Debug, Clone)]
pub(crate) struct Window {
    pub identity: String,
    /// Timeline ticks are stable even if the server re-signs its URLs and
    /// resets startNumber on every update.
    pub starts: Vec<u64>,
    pub end: Option<u64>,
}

const LIMIT: usize = 200_000;
const INVALID: &str = "Invalid or unbounded DASH timeline.";
const INCOMPATIBLE: &str = "DASH periods have incompatible tracks. Choose a quality and language available throughout the video.";
const NO_WINDOW: &str = "This live DASH stream does not advertise a usable segment window.";

impl Mpd {
    pub(super) fn split_periods(mut self, mut periods: Vec<Period>) -> Result<Self, BoxError> {
        if periods.is_empty() {
            self.period_duration = self.duration;
            return Ok(self);
        }
        if self.live && periods.len() > 1 {
            return Err("Live DASH recording requires a single continuous period.".into());
        }
        let mut cursor = 0.;
        let mut complete = true;
        for i in 0..periods.len() {
            let start = periods[i].start.unwrap_or(cursor);
            let next = periods
                .get(i + 1)
                .and_then(|p| p.start)
                .or_else(|| (i + 1 == periods.len() && self.duration > 0.).then_some(self.duration));
            let duration = periods[i].duration.or_else(|| next.map(|n| n - start));
            if !start.is_finite() || duration.is_some_and(|s| !s.is_finite() || s < 0.) {
                return Err(INVALID.into());
            }
            periods[i].start = Some(start);
            periods[i].duration = duration;
            complete &= duration.is_some();
            cursor = start + duration.unwrap_or(0.);
        }
        if self.duration == 0. && complete {
            self.duration = cursor;
        }
        // Split from the end so the indexes into the parsed array stay valid.
        for (i, period) in periods.into_iter().enumerate().rev() {
            let duration = period.duration.unwrap_or(0.);
            if i == 0 {
                self.period_duration = duration;
                self.period_id = period.id;
                self.available_seconds = self.available_seconds.map(|secs| (secs - period.start.unwrap_or(0.)).max(0.));
            } else {
                let representations = self.representations.split_off(period.first);
                self.following.push(Self {
                    period_id: period.id,
                    duration,
                    period_duration: duration,
                    representations,
                    ..Default::default()
                });
            }
        }
        self.following.reverse();
        Ok(self)
    }

    /// Hold the same codec, resolution and audio language across periods.
    /// A different bitrate or representation ID is fine.
    fn continuation(&self, first: &Representation) -> Result<&Representation, BoxError> {
        let codec = |r: &Representation| r.codecs.split('.').next().unwrap_or("").to_ascii_lowercase();
        let primary = codec(first);
        self.representations
            .iter()
            .filter(|r| {
                r.is_webm() == first.is_webm()
                    && r.is_mp4() == first.is_mp4()
                    && (r.codecs.is_empty() || primary.is_empty() || codec(r) == primary)
                    && if first.is_video() {
                        r.is_video() && r.height == first.height && r.width == first.width
                    } else {
                        r.is_audio() && r.audio_lang() == first.audio_lang() && r.role == first.role
                    }
            })
            .max_by_key(|r| r.bandwidth)
            .ok_or_else(|| INCOMPATIBLE.into())
    }

    pub(super) fn presentation_playlist(&self, rep: &Representation) -> Result<MediaPlaylist, BoxError> {
        let mut media = self.one_period(rep)?;
        if self.following.is_empty() {
            return Ok(media);
        }
        let mut count = media.segments.len() + usize::from(media.init.is_some());
        if media.segments.is_empty() {
            return Err(INCOMPATIBLE.into());
        }
        media.period_ends.push(count);
        for period in &self.following {
            let selected = period.continuation(rep)?;
            let next = period.one_period(selected)?;
            if next.segments.is_empty() || media.segments.len() + next.segments.len() >= LIMIT {
                return Err(INCOMPATIBLE.into());
            }
            count += next.segments.len() + usize::from(next.init.is_some());
            media.segments.extend(next.init);
            media.segments.extend(next.segments);
            media.period_ends.push(count);
        }
        Ok(media)
    }

    fn one_period(&self, rep: &Representation) -> Result<MediaPlaylist, BoxError> {
        let mut base = Url::parse(&rep.base)?;
        base.set_fragment(None);
        let segment = |u: &str, range: Option<&str>| -> Result<HlsSegment, BoxError> {
            let url = if u.is_empty() { base.clone() } else { base.join(u)? };
            if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() || url.password().is_some() {
                return Err("Invalid DASH media address.".into());
            }
            let byte_range = range.map(|r| byte_range(Some(r)).ok_or("Invalid DASH byte range.")).transpose()?;
            Ok(HlsSegment { url: url.into(), byte_range, key: None })
        };
        let mut media = MediaPlaylist { live: self.live, target_seconds: self.update_secs, ..Default::default() };
        let scale = rep.template.as_ref().map(|t| t.timescale).or_else(|| rep.list.as_ref().map(|l| l.timescale)).unwrap_or(1);
        if scale == 0 {
            return Err(INVALID.into());
        }
        let ms = |ticks| (ticks as f64 * 1000. / scale as f64).round() as u64;
        let mut window = Window {
            identity: format!("{:?}", (&self.period_id, &rep.id, &rep.mime, &rep.codecs, &rep.lang, rep.height, scale)),
            starts: Vec::new(),
            end: None,
        };
        if let Some(t) = &rep.template {
            let pattern = t.media.as_deref().ok_or("The DASH template has no media address")?;
            if let Some(init) = &t.init {
                media.init = Some(segment(&fill(init, rep, 0, 0), None)?);
            }
            let points = self.points(t, None)?;
            if self.live && !pattern.contains("$Number") && !pattern.contains("$Time") {
                return Err(NO_WINDOW.into());
            }
            let timed = t.timeline.first().is_some_and(|(start, _, _)| start.is_some());
            for (number, time, d) in points {
                if timed {
                    window.starts.push(time);
                    window.end = Some(time.checked_add(d).ok_or(INVALID)?);
                }
                media.sequence.get_or_insert(number);
                media.durations_ms.push(ms(d));
                media.segments.push(segment(&fill(pattern, rep, number, time), None)?);
            }
        } else if let Some(list) = &rep.list {
            let seg = |(url, range): &(String, Option<String>)| segment(url, range.as_deref());
            media.init = list.init.as_ref().map(seg).transpose()?;
            if list.media.len() > LIMIT {
                return Err(INVALID.into());
            }
            let skip = if self.live { list.media.len().saturating_sub(512) } else { 0 };
            media.segments = list.media[skip..].iter().map(seg).collect::<Result<_, _>>()?;
            media.sequence = list.start_number.map(|n| n.checked_add(skip as u64).ok_or(INVALID)).transpose()?;
            if list.timeline.is_empty() {
                media.durations_ms = vec![ms(list.duration.unwrap_or(0)); media.segments.len()];
            } else {
                let t = Template { timescale: scale, timeline: list.timeline.clone(), ..Default::default() };
                let points = self.points(&t, Some(list.media.len()))?;
                if points.len() != media.segments.len() {
                    return Err("DASH timing and segment counts do not match.".into());
                }
                let timed = list.timeline[0].0.is_some();
                for (_, time, d) in points {
                    if timed {
                        window.starts.push(time);
                        window.end = Some(time.checked_add(d).ok_or(INVALID)?);
                    }
                    media.durations_ms.push(ms(d));
                }
            }
            if self.live && media.durations_ms.first().copied().unwrap_or(0) == 0 {
                return Err(NO_WINDOW.into());
            }
        } else if self.live {
            return Err(NO_WINDOW.into());
        } else {
            media.segments.push(segment("", None)?);
        }
        media.dash = Some(window);
        Ok(media)
    }

    /// Segment number, media time, duration. A negative repeat terminates
    /// at the next explicit start, the period end or the last complete slot.
    fn points(&self, t: &Template, list_len: Option<usize>) -> Result<Vec<(u64, u64, u64)>, BoxError> {
        let mut out = Vec::new();
        let mut time = 0u64;
        let mut number = t.start_number;
        let scale = t.timescale as f64;
        if t.timeline.is_empty() {
            let d = t.duration.filter(|&d| d != 0).ok_or(INVALID)?;
            let count = if self.live {
                (self.available_seconds.ok_or(NO_WINDOW)? * scale / d as f64).floor() as u64
            } else {
                if self.period_duration <= 0. {
                    return Err("Missing DASH period duration.".into());
                }
                (self.period_duration * scale / d as f64).ceil() as u64
            };
            let first = if self.live { count.saturating_sub(32) } else { 0 };
            if count - first > LIMIT as u64 {
                return Err(INVALID.into());
            }
            for i in first..count {
                out.push((number.checked_add(i).ok_or(INVALID)?, i.checked_mul(d).ok_or(INVALID)?, d));
            }
            return Ok(out);
        }
        for (i, &(start, d, r)) in t.timeline.iter().enumerate() {
            if d == 0 || r < -1 {
                return Err(INVALID.into());
            }
            if let Some(s) = start {
                if out.last().is_some_and(|&(_, prev, _)| s <= prev) {
                    return Err(INVALID.into());
                }
                time = s;
            }
            let count = if r >= 0 {
                r as u64 + 1
            } else if let Some((Some(next), _, _)) = t.timeline.get(i + 1) {
                next.checked_sub(time).ok_or(INVALID)?.div_ceil(d)
            } else if i + 1 < t.timeline.len() {
                return Err(INVALID.into());
            } else if let Some(length) = list_len {
                (length as u64).checked_sub(number - t.start_number).ok_or(INVALID)?
            } else if self.live {
                let now = (self.available_seconds.ok_or(NO_WINDOW)? * scale) as u64;
                now.saturating_add(t.offset).saturating_sub(time) / d
            } else {
                let end = (self.period_duration * scale).round() as u64;
                end.checked_add(t.offset).and_then(|n| n.checked_sub(time)).ok_or(INVALID)?.div_ceil(d)
            };
            if let Some(length) = list_len {
                if count > (length as u64).saturating_sub(number - t.start_number) {
                    return Err(INVALID.into());
                }
            }
            if self.live && count > 512 {
                let skip = count - 512;
                time = time.checked_add(skip.checked_mul(d).ok_or(INVALID)?).ok_or(INVALID)?;
                number = number.checked_add(skip).ok_or(INVALID)?;
                out.clear();
            }
            let take = if self.live { count.min(512) } else { count };
            if take > LIMIT as u64 || out.len() + take as usize > LIMIT {
                return Err(INVALID.into());
            }
            for _ in 0..take {
                out.push((number, time, d));
                time = time.checked_add(d).ok_or(INVALID)?;
                number = number.checked_add(1).ok_or(INVALID)?;
            }
        }
        if self.live && out.len() > 512 {
            out.drain(..out.len() - 512);
        }
        Ok(out)
    }

    /// Each period can change bitrate. A missing duration or bitrate makes
    /// the size unknown, not a projection of the first few seconds.
    pub(crate) fn presentation_bandwidth(&self, video: &Representation, audio: Option<&Representation>) -> u64 {
        use crate::core::video::discover::track_bandwidth;
        let initial = track_bandwidth(video.bandwidth, audio.map(|a| a.bandwidth));
        if !self.multi_period() || initial == 0 {
            return initial;
        }
        if self.period_duration <= 0. {
            return 0;
        }
        let mut bits = initial as f64 * self.period_duration;
        let mut seconds = self.period_duration;
        for period in &self.following {
            let Ok(picture) = period.continuation(video) else { return 0 };
            let Ok(sound) = audio.map(|a| period.continuation(a)).transpose() else { return 0 };
            let bandwidth = track_bandwidth(picture.bandwidth, sound.map(|a| a.bandwidth));
            if bandwidth == 0 || period.period_duration <= 0. {
                return 0;
            }
            bits += period.period_duration * bandwidth as f64;
            seconds += period.period_duration;
        }
        (bits / seconds).round() as u64
    }

    pub(crate) fn multi_period(&self) -> bool {
        !self.following.is_empty()
    }

    pub(crate) fn fits_periods(&self, rep: &Representation) -> bool {
        self.following.iter().all(|p| p.continuation(rep).is_ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(xml: &str) -> Mpd {
        inspect(xml, &Url::parse("https://media.example/show.mpd#height=720").unwrap()).unwrap()
    }

    #[test]
    fn independent_period_clocks_renditions_and_init_segments() {
        let mpd = read(
            r#"<MPD><Period duration="PT30S"><BaseURL>first/</BaseURL>
            <AdaptationSet mimeType="video/mp4"><SegmentTemplate media="$Number$.m4s" initialization="start.mp4" duration="10"/>
            <Representation id="a" height="720" bandwidth="512"/></AdaptationSet></Period>
            <Period duration="PT60S"><BaseURL>next/</BaseURL>
            <AdaptationSet mimeType="video/mp4"><SegmentTemplate media="$Number$.m4s" initialization="start.mp4" duration="20"/>
            <Representation id="b" height="720" bandwidth="600"/><Representation id="alt" height="1080"/></AdaptationSet>
            </Period></MPD>"#,
        );
        assert_eq!(mpd.duration, 90.);
        let (rep, _) = mpd.choose(None, &[]).unwrap();
        assert_eq!(rep.height, 720);
        assert_eq!(mpd.presentation_bandwidth(rep, None), 571);
        let movie = mpd.playlist(rep).unwrap();
        assert_eq!(movie.period_ends, [4, 8]);
        assert_eq!(movie.init.unwrap().url, "https://media.example/first/start.mp4");
        assert_eq!(movie.segments[2].url, "https://media.example/first/3.m4s");
        assert_eq!(movie.segments[3].url, "https://media.example/next/start.mp4");
        assert_eq!(movie.segments[6].url, "https://media.example/next/3.m4s");
    }

    #[test]
    fn period_starts_determine_duration_and_missing_tracks_are_rejected() {
        let body = r#"<MPD mediaPresentationDuration="PT9S"><Period start="PT0S">
            <AdaptationSet contentType="video"><Representation height="360" codecs="avc1"><BaseURL>a.mp4</BaseURL></Representation></AdaptationSet>
            </Period><Period start="PT4S">
            <AdaptationSet contentType="video"><Representation height="360" codecs="avc1"><BaseURL>b.mp4</BaseURL></Representation></AdaptationSet>
            </Period></MPD>"#;
        let mpd = read(body);
        assert_eq!((mpd.period_duration, mpd.following[0].period_duration), (4., 5.));
        let (rep, _) = mpd.choose(None, &[]).unwrap();
        let files = mpd.playlist(rep).unwrap();
        assert_eq!(files.period_ends, [1, 2]);
        assert!(files.segments[1].url.ends_with("b.mp4"));
        assert!(read(&body.replacen("avc1", "hvc1", 1)).choose(None, &[]).is_err());
    }

    #[test]
    fn live_time_and_number_templates_have_bounded_windows() {
        let body = r#"<MPD type="dynamic"><Period><AdaptationSet contentType="video">
            <SegmentTemplate media="s-$Time$-$Number$.m4s" startNumber="4" timescale="10">
            <SegmentTimeline><S t="100" d="20" r="-1"/><S t="160" d="15" r="1"/></SegmentTimeline></SegmentTemplate>
            <Representation id="v" height="720"/></AdaptationSet></Period></MPD>"#;
        let mpd = read(body);
        assert!(mpd.tracks(None).live);
        let list = mpd.playlist(mpd.choose(None, &[]).unwrap().0).unwrap();
        assert_eq!(list.durations_ms, [2000, 2000, 2000, 1500, 1500]);
        assert_eq!(list.dash.unwrap().starts, [100, 120, 140, 160, 175]);
        assert!(list.segments[3].url.ends_with("s-160-7.m4s"));
        let mut mpd = read(
            r#"<MPD type="dynamic"><Period><AdaptationSet contentType="video">
            <SegmentTemplate media="s-$Number$.m4s" duration="2"/><Representation height="720"/></AdaptationSet></Period></MPD>"#,
        );
        assert!(mpd.playlist(&mpd.representations[0]).is_err());
        mpd.available_seconds = Some(1000.25);
        let list = mpd.playlist(&mpd.representations[0]).unwrap();
        assert_eq!(list.segments.len(), 32);
        assert_eq!(list.sequence, Some(469));
        assert!(list.segments.last().unwrap().url.ends_with("s-500.m4s"));
    }

    #[test]
    fn live_list_with_timeline_uses_tick_boundaries_and_checks_the_url_count() {
        let xml = r#"<MPD type="dynamic"><Period><AdaptationSet contentType="video">
          <SegmentList timescale="10" startNumber="8"><SegmentTimeline>
            <S t="60" d="20"/><S d="15" r="-1"/></SegmentTimeline>
            <SegmentURL media="a.m4s"/><SegmentURL media="b.m4s"/><SegmentURL media="c.m4s"/>
          </SegmentList><Representation id="v" height="720"/></AdaptationSet></Period></MPD>"#;
        let mpd = read(xml);
        let list = mpd.playlist(mpd.choose(None, &[]).unwrap().0).unwrap();
        assert_eq!(list.sequence, Some(8));
        assert_eq!(list.durations_ms, [2000, 1500, 1500]);
        assert_eq!(list.dash.unwrap().starts, [60, 80, 95]);
        let bad = read(&xml.replace("r=\"-1\"", "r=\"3\""));
        assert!(bad.playlist(&bad.representations[0]).is_err());
    }

    #[test]
    fn long_timeline_is_shared_by_inherited_qualities() {
        let xml = format!(
            r#"<MPD><Period><AdaptationSet contentType="video">
          <SegmentTemplate media="$Number$.m4s"><SegmentTimeline>{}</SegmentTimeline>
          </SegmentTemplate><Representation height="360"/><Representation height="720"/>
          </AdaptationSet></Period></MPD>"#,
            r#"<S d="1"/>"#.repeat(12000)
        );
        let mpd = read(&xml);
        let first = &mpd.representations[0].template.as_ref().unwrap().timeline;
        let second = &mpd.representations[1].template.as_ref().unwrap().timeline;
        assert_eq!(first.len(), 12000);
        assert!(Arc::ptr_eq(first, second));
    }

    #[test]
    fn unsupported_dynamic_or_unbounded_manifests_never_form_partial_files() {
        for template in [
            r#"<SegmentTemplate duration="0" media="$Number$"/>"#,
            r#"<SegmentTemplate media="$Number$"><SegmentTimeline><S d="1" r="9223372036854775807"/></SegmentTimeline></SegmentTemplate>"#,
        ] {
            let mpd = read(&format!(
                r#"<MPD mediaPresentationDuration="PT30S"><Period><AdaptationSet contentType="video">{template}
                <Representation height="360"/></AdaptationSet></Period></MPD>"#
            ));
            assert!(mpd.playlist(&mpd.representations[0]).is_err());
        }
        let url = Url::parse("https://media.example/live.mpd").unwrap();
        assert!(inspect(r#"<MPD type="dynamic"><Period/><Period/></MPD>"#, &url).is_err());
        assert!(inspect(r#"<MPD type="dynamic"><Period><ContentProtection/></Period></MPD>"#, &url).is_err());
    }
}
