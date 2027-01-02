//! Follow a sliding HLS playlist or a dynamic DASH presentation. Keep a local file per continuous section
//! and append only fully received segments. An interrupted request never
//! contributes a partial segment to the recording.
use super::*;
use tokio::time::{sleep, timeout, Instant};

// Completed parts of the latest unfinished segment are staged on disk.
// If the next update omits a part we can still use the complete parent.
#[derive(Default)]
struct PartialPrefix {
    count: usize,
    ms: u64,
    bytes: u64,
}

struct RecordingTrack {
    playlist: MediaPlaylist,
    stream: Stream,
    file: File,
    scratch: PathBuf,
    last: Option<HlsSegment>,
    next: Option<u64>,
    next_tick: Option<u64>,
    prefix: PartialPrefix,
    window_ms: u64,
    init_digest: Option<[u8; 32]>,
    active_map: Option<HlsSegment>,
    pending_boundary: bool,
    gaps: usize,
    section_ms: Vec<u64>,
    keys: HashMap<String, [u8; 16]>,
    updated: Instant,
}

// Choose a short live edge across period boundaries. The audio segment
// duration can differ from the video duration, so match the same span.
fn opening_skip(windows: &[MediaPlaylist], window_ms: u64) -> usize {
    let total = windows.iter().map(|p| p.segments.len()).sum::<usize>();
    if window_ms > 0 && windows.iter().all(|p| p.durations_ms.len() == p.segments.len()) {
        let mut elapsed = 0u64;
        for (taken, &ms) in windows.iter().rev().flat_map(|p| p.durations_ms.iter().rev()).enumerate() {
            if ms == 0 {
                return total.saturating_sub(3);
            }
            let next = elapsed.saturating_add(ms);
            if next >= window_ms {
                let nearer = elapsed > 0 && window_ms - elapsed < next - window_ms;
                return total - taken - usize::from(!nearer);
            }
            elapsed = next;
        }
        return 0;
    }
    total.saturating_sub(3)
}

impl RecordingTrack {
    fn new(dir: &Path, playlist: MediaPlaylist, stream: Stream) -> io::Result<Self> {
        let name = if stream == Stream::Video { "video.bin" } else { "audio.bin" };
        let mut file = File::create_new(dir.join(name))?;
        if let Some(bytes) = &playlist.smooth_header { file.write_all(bytes)?; }
        Ok(Self {
            playlist,
            stream,
            file,
            scratch: dir.join(format!("{}.part", stream.prefix())),
            last: None,
            next: None,
            next_tick: None,
            prefix: PartialPrefix::default(),
            window_ms: 0,
            init_digest: None,
            active_map: None,
            pending_boundary: false,
            gaps: 0,
            section_ms: Vec::new(),
            keys: HashMap::new(),
            updated: Instant::now(),
        })
    }

    /// Do not download a long DVR backlog on joining a broadcast. After that,
    /// sequence numbers identify segments even when the server rotates URLs.
    fn first_new(&self) -> Result<usize, BoxError> {
        let list = &self.playlist;
        let Some(last) = &self.last else {
            return Ok(opening_skip(std::slice::from_ref(list), self.window_ms));
        };
        if let (Some(window), Some(tick)) = (&list.dash, self.next_tick) {
            if window.starts.is_empty() && !list.segments.is_empty() {
                return Err("The live DASH timeline changed.".into());
            }
            let index = window.starts.partition_point(|&start| start < tick);
            if window.starts.get(index).is_some_and(|&start| start != tick) {
                return Err("The live DASH window skipped part of the broadcast.".into());
            }
            return Ok(index);
        }
        let sequence = list.sequence.or_else(|| (self.prefix.count > 0).then_some(0));
        if let (Some(first), Some(next)) = (sequence, self.next) {
            let offset = next.checked_sub(first).ok_or("The live playlist skipped part of the broadcast.")?;
            return Ok(offset.min(list.segments.len() as u64) as usize);
        }
        list.segments
            .iter()
            .position(|p| p.url == last.url && p.byte_range == last.byte_range)
            .or_else(|| renewal::previous_segment(&list.segments, last))
            .map(|index| index + 1)
            .ok_or_else(|| "The live playlist lost its previous segment.".into())
    }

    async fn fetch(&mut self, grabber: &HLSGrabber, client: &Client, part: &HlsSegment, path: &Path) -> Result<u64, BoxError> {
        // Keep only the active key. A long broadcast may change keys often.
        self.keys.retain(|url, _| part.key.as_ref().is_some_and(|k| &k.uri == url));
        timeout(Duration::from_secs(15), grabber.load_keys(client, std::iter::once(part), &mut self.keys))
            .await
            .map_err(|_| "The live key request timed out.")??;
        let mut tries = 0;
        loop {
            let counter = HlsProgress::default();
            let result =
                timeout(Duration::from_secs(20), fetch_part(client, &grabber.request, part, path, &counter, &self.keys)).await;
            let error = match result {
                Ok(Ok(n)) => return Ok(n),
                Ok(Err(PartError::Expired(error))) => return Err(Box::new(error)),
                Ok(Err(PartError::Stop(why))) => return Err(why.into()),
                Ok(Err(PartError::Retry(why))) => why,
                Err(_) => "Live segment request timed out.".to_owned(),
            };
            if tries >= 2 {
                return Err(error.into());
            }
            tries += 1;
            sleep(Duration::from_millis(250 * tries)).await;
        }
    }

    fn header_digest(&self) -> io::Result<[u8; 32]> {
        use sha2::{Digest, Sha256};
        let mut digest = Sha256::new();
        io::copy(&mut File::open(&self.scratch)?, &mut digest)?;
        Ok(digest.finalize().into())
    }

    fn copy_finished(source: &Path, destination: &mut File) -> io::Result<()> {
        let before = destination.metadata()?.len();
        let mut part = File::open(source)?;
        if let Err(err) = io::copy(&mut part, destination) {
            destination.set_len(before)?;
            return Err(err);
        }
        drop(part);
        fs::remove_file(source)
    }

    fn append(&mut self, grabber: &HLSGrabber, path: &Path, bytes: u64) -> Result<(), BoxError> {
        Self::copy_finished(path, &mut self.file)?;
        grabber.progress.bytes.fetch_add(bytes, Ordering::Relaxed);
        Ok(())
    }

    fn commit_prefix(&mut self) -> io::Result<()> {
        if self.prefix.count != 0 {
            Self::copy_finished(&self.scratch.with_extension("prefix"), &mut self.file)?;
            self.prefix = PartialPrefix::default();
        }
        Ok(())
    }

    fn record_duration(&mut self, grabber: &HLSGrabber, new_section: bool, ms: u64) {
        if new_section {
            self.section_ms.push(0);
        }
        if let Some(duration) = self.section_ms.last_mut() {
            *duration = duration.saturating_add(ms);
        }
        self.updated = Instant::now();
        if self.stream == Stream::Video {
            grabber.progress.recorded_ms.fetch_add(ms, Ordering::Relaxed);
            grabber.progress.done_parts.fetch_add(1, Ordering::Relaxed);
        }
    }

    async fn consume_parts(&mut self, i: usize, grabber: &HLSGrabber, client: &Client) -> Result<(), BoxError> {
        let Some(group) = self.playlist.partial.groups.get(&i) else { return Ok(()) };
        let sequence = self.playlist.sequence.unwrap_or(0).checked_add(i as u64).ok_or("Invalid HLS part sequence.")?;
        if self.next.is_some_and(|next| sequence < next) {
            return Ok(()); // Late snapshot.
        }
        let count = group.len();
        if self.prefix.count > count {
            return Ok(());
        }
        if group.iter().take(self.prefix.count).map(|p| p.ms).sum::<u64>() != self.prefix.ms {
            return Err("A live partial segment changed its timeline.".into());
        }
        for index in self.prefix.count..count {
            let part = self.playlist.partial.groups[&i][index].clone();
            if part.gap {
                break; // Wait for a complete parent instead of stitching across missing bytes.
            }
            // A published part can disappear when the parent becomes
            // available. Fetch it before changing files or writing a header.
            let piece = self.scratch.with_extension("piece");
            let counter = HlsProgress::default();
            let fetch = fetch_part(client, &grabber.request, &part.segment, &piece, &counter, &self.keys);
            let wait = Duration::from_millis(part.ms.saturating_mul(4).clamp(2000, 10000));
            let bytes = match timeout(wait, fetch).await {
                Ok(Ok(n)) => n,
                Ok(Err(PartError::Expired(error))) => return Err(Box::new(error)),
                Ok(Err(PartError::Stop(error))) => return Err(error.into()),
                _ if self.playlist.live || i < self.playlist.segments.len() => break,
                Ok(Err(PartError::Retry(error))) => return Err(error.into()),
                Err(_) => return Err("The final partial segment timed out.".into()),
            };
            let new_section = index == 0 && self.begin_segment(i, grabber, client).await?;
            let mut file = fs::OpenOptions::new().create(true).append(true).open(self.scratch.with_extension("prefix"))?;
            Self::copy_finished(&piece, &mut file)?;
            self.prefix.count += 1;
            self.prefix.ms += part.ms;
            self.prefix.bytes += bytes;
            grabber.progress.bytes.fetch_add(bytes, Ordering::Relaxed);
            self.last = Some(part.segment);
            self.next = Some(sequence);
            self.record_duration(grabber, new_section, part.ms);
        }
        Ok(())
    }

    // Once a parent arrives, finish from the known part list or replace
    // an incomplete staged prefix with the parent's bytes in a single step.
    async fn finish_parent(&mut self, i: usize, grabber: &HLSGrabber, client: &Client) -> Result<(), BoxError> {
        let ms = self.playlist.durations_ms[i];
        let complete = self.playlist.partial.groups.get(&i).is_some_and(|group| {
            group.len() >= self.prefix.count
                && group.iter().all(|p| !p.gap)
                && group.iter().map(|p| p.ms).sum::<u64>().abs_diff(ms) <= group.len() as u64
        });
        if complete {
            self.consume_parts(i, grabber, client).await?;
        }
        let parent = self.playlist.segments[i].clone();
        let received_all = self.playlist.partial.groups.get(&i).is_none_or(|group| self.prefix.count >= group.len());
        if received_all && self.prefix.ms.abs_diff(ms) <= self.prefix.count as u64 && ms > 0 {
            self.commit_prefix()?;
        } else {
            let path = self.scratch.with_extension("media");
            let bytes = self.fetch(grabber, client, &parent, &path).await?;
            self.append(grabber, &path, bytes)?;
            let prefix = std::mem::take(&mut self.prefix);
            fs::remove_file(self.scratch.with_extension("prefix"))?;
            grabber.progress.bytes.fetch_sub(prefix.bytes, Ordering::Relaxed);
            if let Some(duration) = self.section_ms.last_mut() {
                *duration = duration.saturating_sub(prefix.ms).saturating_add(ms);
            }
            if self.stream == Stream::Video {
                grabber.progress.recorded_ms.fetch_sub(prefix.ms, Ordering::Relaxed);
                grabber.progress.recorded_ms.fetch_add(ms, Ordering::Relaxed);
            }
        }
        self.last = Some(parent);
        self.next = self.next.and_then(|n| n.checked_add(1));
        self.updated = Instant::now();
        Ok(())
    }

    // Check the header in force at the actual start of this window. A
    // change of a signed URL can still refer to the existing header.
    async fn begin_segment(&mut self, index: usize, grabber: &HLSGrabber, client: &Client) -> Result<bool, BoxError> {
        let map = self.playlist.map_at(index);
        let boundary = self.pending_boundary || (index == 0 && self.playlist.begins_section) || self.playlist.map_changes.contains_key(&index);
        if !boundary && self.active_map.as_ref() == map {
            return Ok(self.last.is_none() || self.section_ms.is_empty());
        }
        let init = map.cloned().ok_or("The broadcast switched to a different media format.")?;
        let path = self.scratch.clone();
        let bytes = self.fetch(grabber, client, &init, &path).await?;
        let digest = self.header_digest()?;
        self.active_map = Some(init);
        self.pending_boundary = false;
        if self.last.is_some() && !self.section_ms.is_empty() {
            if !boundary && self.init_digest == Some(digest) {
                fs::remove_file(&self.scratch)?;
                return Ok(false);
            }
            if self.playlist.dash.is_some() {
                return Err("The broadcast switched to a different media format.".into());
            }
            let name = periods::section_name(self.stream, self.section_ms.len());
            self.file = File::create_new(self.scratch.with_file_name(name))?;
        }
        self.init_digest = Some(digest);
        self.append(grabber, &path, bytes)?;
        Ok(true)
    }

    async fn consume(&mut self, grabber: &HLSGrabber, client: &Client) -> Result<(), BoxError> {
        if self.playlist.dash.is_some() {
            let snapshot = std::mem::take(&mut self.playlist);
            return self.consume_dash(grabber, client, snapshot).await;
        }
        match self.consume_window(grabber, client, self.first_new()?).await {
            Err(error) if error.is::<renewal::Expired>() && self.playlist.parent.is_some() => {
                // One renewal per failed window. Reuse the cursor of the
                // last committed piece, including any staged partial prefix.
                self.playlist = self.renew(grabber, client).await?;
                self.consume_window(grabber, client, self.first_new()?).await
            }
            result => result,
        }
    }

    async fn renew(&self, grabber: &HLSGrabber, client: &Client) -> Result<MediaPlaylist, BoxError> {
        let parent = self.playlist.parent.as_ref().ok_or("The selected live track has no master playlist.")?;
        let mut next = timeout(Duration::from_secs(20), parent.refresh(grabber, client, &self.playlist, self.stream))
            .await.map_err(|_| "The live playlist renewal timed out.")??;
        if next.partial.skipped && next.init.is_none() && !next.begins_section {
            next.init.clone_from(&self.active_map);
        }
        Ok(next)
    }

    async fn consume_window(&mut self, grabber: &HLSGrabber, client: &Client, index: usize) -> Result<(), BoxError> {
        for i in index..self.playlist.segments.len() {
            if self.playlist.gaps.contains(&i) {
                // A GAP still occupies a media sequence number. Do not
                // request its bytes, even if there are staged earlier parts.
                self.commit_prefix()?;
                self.gaps += 1;
                self.last = Some(self.playlist.segments[i].clone());
                self.next = self.playlist.sequence.and_then(|n| n.checked_add(i as u64 + 1));
                self.pending_boundary |= (i == 0 && self.playlist.begins_section) || self.playlist.map_changes.contains_key(&i);
                continue;
            }
            if self.prefix.count > 0 {
                self.finish_parent(i, grabber, client).await?;
                continue;
            }
            // Stage media before committing a new header. An expired
            // segment can now be retried without writing its header twice.
            let path = self.scratch.with_extension("media");
            let part = self.playlist.segments[i].clone();
            let bytes = self.fetch(grabber, client, &part, &path).await?;
            let new_section = self.begin_segment(i, grabber, client).await?;
            self.append(grabber, &path, bytes)?;
            self.last = Some(part);
            self.next = self.playlist.sequence.and_then(|first| first.checked_add(i as u64 + 1));
            self.next_tick = self.playlist.dash.as_ref().and_then(|w| w.starts.get(i + 1).copied().or(w.end));
            let ms = self.playlist.durations_ms.get(i).copied().unwrap_or(0);
            self.record_duration(grabber, new_section, ms);
        }
        self.consume_parts(self.playlist.segments.len(), grabber, client).await
    }

    /// Skip older periods when a refresh still advertises them. A new
    /// period gets its own header and file even if the URL was reused.
    async fn consume_dash(&mut self, grabber: &HLSGrabber, client: &Client, mut snapshot: MediaPlaylist) -> Result<(), BoxError> {
        let source = snapshot.source.clone();
        let following = std::mem::take(&mut snapshot.dash.as_mut().ok_or("Missing DASH window.")?.following);
        let mut windows = vec![snapshot];
        windows.extend(following);
        let Some(last) = windows.iter().rposition(|p| !p.segments.is_empty()) else {
            if self.last.is_none() {
                self.playlist = windows.remove(0);
            } else {
                self.playlist.live = windows[0].live;
                self.playlist.target_seconds = windows[0].target_seconds;
            }
            return Ok(());
        };
        windows.truncate(last + 1);
        let mut first = 0;
        let mut skip = 0;
        if self.last.is_none() {
            skip = opening_skip(&windows, self.window_ms);
            while skip >= windows[first].segments.len() {
                skip -= windows[first].segments.len();
                first += 1;
            }
        } else if let Some(current) = self.playlist.dash.as_deref() {
            first = windows.iter().position(|p| p.dash.as_ref().is_some_and(|w| w.same_period(current))).unwrap_or(0);
        }

        for mut next in windows.into_iter().skip(first) {
            if next.segments.is_empty() {
                return Err("A DASH period has no complete segments.".into());
            }
            next.source.clone_from(&source);
            let mut index = Some(skip);
            if let Some(current) = self.playlist.dash.as_deref().filter(|_| self.last.is_some()) {
                let window = next.dash.as_deref().ok_or("Missing DASH window.")?;
                if current.format != window.format {
                    return Err("The live DASH track changed format.".into());
                }
                if current.same_period(window) {
                    if current.identity != window.identity {
                        return Err("The live DASH track changed within a period.".into());
                    }
                    index = None;
                } else {
                    if !current.immediately_precedes(window) {
                        return Err("The live DASH broadcast skipped or repeated a period.".into());
                    }
                    let name = periods::section_name(self.stream, self.section_ms.len());
                    self.file = File::create_new(self.scratch.with_file_name(name))?;
                    self.last = None;
                    self.next = None;
                    self.next_tick = None;
                    self.active_map = None;
                    self.init_digest = None;
                }
            }
            self.playlist = next;
            let index = match index {
                Some(index) => index,
                None => self.first_new()?,
            };
            self.consume_window(grabber, client, index).await?;
            skip = 0;
        }
        Ok(())
    }

    async fn reload(&mut self, grabber: &HLSGrabber, client: &Client) -> Result<(), BoxError> {
        if !self.playlist.live {
            return Ok(());
        }
        let source = &self.playlist.source;
        let mut tries = 0;
        let (text, base) = loop {
            match timeout(Duration::from_secs(15), fetch_if_playlist(&grabber.request, client, source)).await {
                Ok(Ok(Some(text))) => break text,
                Ok(Ok(None)) | Ok(Err(_)) | Err(_) if self.playlist.parent.is_some() && tries == 0 => {
                    // An expired URL can return an HTML error page with
                    // status 200. Ask the parent once before retrying.
                    if let Ok(next) = self.renew(grabber, client).await {
                        return self.update(grabber, client, next).await;
                    }
                }
                Ok(Ok(None)) => return Err("The live address stopped returning a playlist.".into()),
                Ok(Err(e)) if tries >= 2 => return Err(e),
                Err(_) if tries >= 2 => return Err("The live playlist timed out.".into()),
                _ => {}
            }
            tries += 1;
            sleep(Duration::from_millis(500 * tries)).await;
        };
        let (expanded, _) = variables::expand(&text, &base, &self.playlist.imports)?;
        let mut next = media_playlist(&expanded, &base)?;
        next.source.clone_from(&self.playlist.source);
        next.imports = self.playlist.imports.clone();
        next.parent.clone_from(&self.playlist.parent);
        if next.partial.skipped && next.init.is_none() && !next.begins_section {
            next.init.clone_from(&self.active_map);
        }
        self.update(grabber, client, next).await
    }

    async fn update(&mut self, grabber: &HLSGrabber, client: &Client, next: MediaPlaylist) -> Result<(), BoxError> {
        if self.playlist.smooth_header != next.smooth_header || self.playlist.dash.is_some() != next.dash.is_some() || !next.period_ends.is_empty() {
            return Err("The broadcast changed playlist types.".into());
        }
        if next.dash.is_some() {
            self.consume_dash(grabber, client, next).await?;
        } else {
            self.playlist = next;
            self.consume(grabber, client).await?;
        }
        let limit = Duration::from_secs(self.playlist.target_seconds.saturating_mul(6).clamp(60, 600));
        if self.playlist.live && self.updated.elapsed() > limit {
            return Err("The live playlist stopped updating.".into());
        }
        Ok(())
    }
}

// Both tracks must see the same manifest revision. Reload the MPD once
// per poll even when the player uses separate audio and video timelines.
async fn refresh_dash(
    grabber: &HLSGrabber,
    client: &Client,
    video: &mut RecordingTrack,
    audio: Option<&mut RecordingTrack>,
) -> Result<(), BoxError> {
    let source = &video.playlist.source;
    let mut tries = 0;
    let (text, base) = loop {
        match timeout(Duration::from_secs(15), fetch_if_playlist(&grabber.request, client, source)).await {
            Ok(Ok(Some(data))) if dash::adaptive_manifest(&data.0) => break data,
            Ok(Ok(_)) => return Err("The live address stopped returning a DASH manifest.".into()),
            Ok(Err(e)) if tries >= 2 => return Err(e),
            Err(_) if tries >= 2 => return Err("The live DASH manifest timed out.".into()),
            _ => {}
        }
        tries += 1;
        sleep(Duration::from_millis(500 * tries)).await;
    };
    let (next, sound, _) = grabber.dash_tracks(&text, &base, source)?;
    match (audio, sound) {
        (Some(track), Some(sound)) => {
            tokio::try_join!(video.update(grabber, client, next), track.update(grabber, client, sound))?;
        }
        (None, None) => video.update(grabber, client, next).await?,
        _ => return Err("The broadcast changed its audio layout.".into()),
    }
    Ok(())
}

async fn follow(
    grabber: &HLSGrabber,
    client: &Client,
    video: &mut RecordingTrack,
    mut audio: Option<&mut RecordingTrack>,
) -> Result<(), BoxError> {
    if let Some(track) = audio.as_mut() {
        let later = video.playlist.dash.iter().flat_map(|w| w.following.iter());
        track.window_ms = std::iter::once(&video.playlist)
            .chain(later)
            .rev()
            .flat_map(|p| p.durations_ms.iter().rev())
            .take(3)
            .copied()
            .fold(0, u64::saturating_add);
        tokio::try_join!(video.consume(grabber, client), track.consume(grabber, client))?;
    } else {
        video.consume(grabber, client).await?;
    }
    while video.playlist.live {
        let target = video.playlist.target_seconds;
        let pause = if target == 0 { 2 } else { target.clamp(1, 10) };
        if video.playlist.dash.is_some() {
            sleep(Duration::from_secs(pause)).await;
            refresh_dash(grabber, client, video, audio.as_deref_mut()).await?;
            continue;
        }
        // Poll for completed parts only. A preload hint can still be
        // growing and must never be mistaken for recorded media.
        let interval = [video.playlist.partial.target_ms, audio.as_ref().map_or(0, |t| t.playlist.partial.target_ms)]
            .into_iter()
            .filter(|&ms| ms > 0)
            .min()
            .unwrap_or(pause * 500)
            .clamp(100, 5000);
        sleep(Duration::from_millis(interval)).await;
        if let Some(track) = audio.as_mut() {
            tokio::try_join!(video.reload(grabber, client), track.reload(grabber, client))?;
        } else {
            video.reload(grabber, client).await?;
        }
    }
    Ok(())
}

impl HLSGrabber {
    // A live broadcast cannot be fetched again. If the muxer cannot combine
    // the tracks, keep the complete media instead of dropping the recording.
    fn keep_track(&self, input: &Path, audio: bool) -> Result<PathBuf, BoxError> {
        use crate::core::parts;
        let ext = if mp4mux::looks_like_mp4(input) {
            if audio {
                "m4a"
            } else {
                "mp4"
            }
        } else if mkvmux::looks_like_webm(input) {
            "webm"
        } else {
            "ts"
        };
        let mut wanted = with_extension(&self.output_path, ext);
        if audio {
            wanted.set_extension(format!("audio.{ext}"));
        }
        let staged = parts::stage(&wanted)?;
        fs::rename(input, &staged).or_else(|_| fs::copy(input, &staged).map(|_| ()))?;
        if *self.cancel_rx.borrow() {
            return Err(Box::new(DownloadStopped));
        }
        Ok(parts::publish_new(staged, &wanted)?)
    }

    async fn finish_recording(&self, dir: &Path, has_audio: bool) -> Result<PathBuf, BoxError> {
        let error = match self.assemble_files(dir, has_audio).await {
            Ok((path, _)) => return Ok(path),
            Err(error) if error.is::<DownloadStopped>() || *self.cancel_rx.borrow() => return Err(Box::new(DownloadStopped)),
            Err(error) => error,
        };
        let path =
            self.keep_track(&dir.join("video.bin"), false).map_err(|e| format!("{error} Could not keep the original recording. {e}"))?;
        let detail = if has_audio {
            match self.keep_track(&dir.join("audio.bin"), true) {
                Ok(audio) => format!("Audio saved separately as {}.", audio.file_name().unwrap_or_default().to_string_lossy()),
                Err(e) => format!("The separate audio could not be saved. {e}"),
            }
        } else {
            "The original stream may need a compatible player.".into()
        };
        self.note(format!("Saved the original recording. {detail} {error}"));
        Ok(path)
    }

    pub(super) async fn record(
        &self,
        client: &Client,
        video: MediaPlaylist,
        audio: Option<MediaPlaylist>,
        mut finish: watch::Receiver<bool>,
        drm_keys: Option<crate::core::drm::DrmKeys>,
    ) -> Result<PathBuf, BoxError> {
        let parent = self.temp_dir.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        fs::create_dir_all(parent)?;
        if let Some(dir) = self.output_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(dir)?;
        }
        // Never append to an old VOD resume folder or a previous broadcast.
        let work = tempfile::Builder::new().prefix(".klippo-live-").tempdir_in(parent)?;
        let hls = video.dash.is_none();
        let mut picture = RecordingTrack::new(work.path(), video, Stream::Video)?;
        let mut sound = audio.map(|a| RecordingTrack::new(work.path(), a, Stream::Audio)).transpose()?;
        let mut cancel = self.cancel_rx.clone();
        self.progress.stage.store(HlsProgress::RECORDING, Ordering::Relaxed);
        self.progress.size_hint.store(0, Ordering::Relaxed);
        let result = tokio::select! {
            biased;
            _ = wait_for_true(&mut cancel) => return Err(Box::new(DownloadStopped)),
            _ = wait_for_true(&mut finish) => Ok(()),
            captured = follow(self, client, &mut picture, sound.as_mut()) => captured,
        };
        if picture.section_ms.is_empty() {
            result?;
            if *finish.borrow() {
                return Err(Box::new(DownloadStopped));
            }
            return Err("Recording ended before the first complete video segment arrived.".into());
        }
        if let Err(error) = result {
            self.note(format!("Recording ended early. Saved the complete segments. {error}"));
        }
        // Stop can interrupt the next request, but all fully received
        // partial segments are still a valid prefix of the recording.
        picture.commit_prefix()?;
        if let Some(track) = sound.as_mut() {
            track.commit_prefix()?;
        }
        let has_audio = sound.as_ref().is_some_and(|t| !t.section_ms.is_empty());
        if sound.is_some() && !has_audio {
            self.note("Recording ended before the first complete audio segment. Saved video only.".into());
        }
        let gaps = picture.gaps + sound.as_ref().map_or(0, |t| t.gaps);
        if gaps > 0 {
            self.note(format!("Skipped {gaps} unavailable HLS segment(s) marked by the playlist."));
        }
        let video_ms = std::mem::take(&mut picture.section_ms);
        let audio_ms = sound.as_mut().map(|track| std::mem::take(&mut track.section_ms)).unwrap_or_default();
        drop((picture, sound));
        if let Some(keys) = &drm_keys {
            self.decrypt_sections(work.path(), Stream::Video, video_ms.len(), keys).await?;
            if has_audio {
                self.decrypt_sections(work.path(), Stream::Audio, audio_ms.len(), keys).await?;
            }
        }
        self.progress.stage.store(HlsProgress::MERGING, Ordering::Relaxed);
        let mixed = !hls && has_audio &&
            mkvmux::looks_like_webm(&work.path().join("video.bin")) != mkvmux::looks_like_webm(&work.path().join("audio.bin"));
        if mixed || video_ms.len() > 1 || audio_ms.len() > 1 {
            let audio = has_audio.then_some(audio_ms.as_slice());
            match self.join_sections(work.path(), &video_ms, audio, hls).await {
                Ok(path) => return Ok(path),
                Err(e) if e.is::<DownloadStopped>() || *self.cancel_rx.borrow() => return Err(Box::new(DownloadStopped)),
                Err(e) => self.note(format!("Could not join the recording. Saving complete sections separately. {e}")),
            }
            let mut first = None;
            for (stream, count) in [(Stream::Video, video_ms.len()), (Stream::Audio, audio_ms.len())] {
                for i in 0..count {
                    let input = work.path().join(periods::section_name(stream, i));
                    let path = self.keep_track(&input, stream == Stream::Audio)?;
                    self.note(format!("Saved {}.", path.file_name().unwrap_or_default().to_string_lossy()));
                    first.get_or_insert(path);
                }
            }
            return first.ok_or_else(|| "Recording contained no complete sections.".into());
        }
        self.finish_recording(work.path(), has_audio).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn broadcast(end: &'static str) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/live.m3u8", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let mut requests = 0;
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = [0; 4096];
                let n = socket.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                let body = match req.split_whitespace().nth(1).unwrap() {
                    "/live.m3u8" => {
                        requests += 1;
                        if requests == 1 {
                            "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:40\n#EXTINF:1,\none.ts\n#EXTINF:1,\ntwo.ts\n"
                        } else {
                            end
                        }
                    }
                    "/one.ts" => "one",
                    "/two.ts" => "two",
                    "/three.ts" => "three",
                    other => panic!("unexpected segment {other}"),
                };
                let response = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        (url, task)
    }

    #[tokio::test]
    async fn live_recording_deduplicates_rotating_urls_and_finishes_on_endlist() {
        let (url, server) =
            broadcast("#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:41\n#EXTINF:1,\ntwo.ts?new\n#EXTINF:1.25,\nthree.ts\n#EXT-X-ENDLIST").await;
        let dir = tempfile::tempdir().unwrap();
        let mut hls = HLSGrabber::new(&url, dir.path().join("broadcast.ts"), 1);
        hls.set_record_live(true);
        hls.set_ts_to_mp4(false);
        let path = timeout(Duration::from_secs(6), hls.run()).await.unwrap().unwrap();
        server.abort();
        assert_eq!(fs::read(path).unwrap(), b"onetwothree");
        assert_eq!(hls.progress.recorded_ms.load(Ordering::Relaxed), 3250);
        assert_eq!(hls.progress.bytes.load(Ordering::Relaxed), 11);
        assert!(hls.take_notes().is_empty());
    }

    #[tokio::test]
    async fn live_stop_saves_complete_segments_and_cancel_discards_them() {
        for cancel in [false, true] {
            let (url, server) = broadcast("#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:41\n#EXTINF:1,\ntwo.ts").await;
            let dir = tempfile::tempdir().unwrap();
            let output = dir.path().join("capture.ts");
            let mut hls = HLSGrabber::new(&url, &output, 1);
            hls.set_record_live(true);
            hls.set_ts_to_mp4(false);
            let control = hls.control();
            let progress = hls.progress();
            let task = tokio::spawn(async move { hls.run().await });
            timeout(Duration::from_secs(5), async {
                while progress.done_parts.load(Ordering::Relaxed) < 2 {
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(progress.estimated_total(), None);
            fs::write(&output, b"arrived during recording").unwrap();
            if cancel {
                control.cancel();
            } else {
                control.stop();
            }
            let result = timeout(Duration::from_secs(2), task).await.unwrap().unwrap();
            server.abort();
            if cancel {
                assert!(result.unwrap_err().is::<DownloadStopped>());
            } else {
                let saved = result.unwrap();
                assert_eq!(saved, dir.path().join("capture (2).ts"));
                assert_eq!(fs::read(saved).unwrap(), b"onetwo");
            }
            assert_eq!(fs::read(&output).unwrap(), b"arrived during recording");
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1 + usize::from(!cancel));
        }
    }

    #[tokio::test]
    async fn live_mux_failure_keeps_original_tracks_without_clobbering_any_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut hls = HLSGrabber::new("https://example.org/live.m3u8", dir.path().join("video.ts"), 1);
        hls.set_record_live(true);
        let video = b"\x00\x00\x00\x18ftypmp42";
        let audio = b"separate TS audio";
        fs::write(dir.path().join("video.bin"), video).unwrap();
        fs::write(dir.path().join("audio.bin"), audio).unwrap();
        fs::write(dir.path().join("video.mp4"), b"already exists").unwrap();
        let saved = hls.finish_recording(dir.path(), true).await.unwrap();
        assert_eq!(fs::read(&saved).unwrap(), video);
        assert_eq!(fs::read(dir.path().join("video.mp4")).unwrap(), b"already exists");
        assert_eq!(fs::read(dir.path().join("video.audio.ts")).unwrap(), audio);
        assert!(hls.take_notes()[0].contains("Audio saved separately"));
    }

    #[tokio::test]
    async fn live_stop_interrupts_a_stalled_playlist_before_recording_starts() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/live.m3u8", listener.local_addr().unwrap());
        let dir = tempfile::tempdir().unwrap();
        let mut hls = HLSGrabber::new(&url, dir.path().join("show.ts"), 1);
        hls.set_record_live(true);
        let control = hls.control();
        let task = tokio::spawn(async move { hls.run().await });
        let (_idle, _) = timeout(Duration::from_secs(3), listener.accept()).await.unwrap().unwrap();
        control.stop();
        let result = timeout(Duration::from_secs(2), task).await.unwrap().unwrap();
        assert!(result.unwrap_err().is::<DownloadStopped>());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn live_fragmented_mp4_records_separate_audio_and_video_with_one_init_per_track() {
        use crate::core::video::tools;
        if tools::locate("", "ffmpeg").is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let mut pieces = HashMap::new();
        for (name, source, codec) in
            [("v", "testsrc2=size=192x108:rate=16", "libx264"), ("a", "sine=frequency=440:sample_rate=44100", "aac")]
        {
            let file = dir.path().join(format!("{name}.mp4"));
            let mut cmd = tools::command("", "ffmpeg").unwrap();
            cmd.args([
                "-v",
                "error",
                "-nostdin",
                "-f",
                "lavfi",
                "-i",
                source,
                "-t",
                "1",
                "-threads",
                "1",
                "-c",
                codec,
                "-movflags",
                "empty_moov+default_base_moof+frag_keyframe",
                "-n",
            ])
            .arg(&file);
            tools::capture(&mut cmd, 512, 15, "fragmented input").await.unwrap();
            let data = fs::read(&file).unwrap();
            let split = data.windows(4).position(|s| s == b"moof").unwrap() - 4;
            pieces.insert(format!("/{name}.init"), data[..split].to_vec());
            pieces.insert(format!("/{name}.init?renewed"), data[..split].to_vec());
            pieces.insert(format!("/{name}.m4s"), data[split..].to_vec());
        }
        let bytes: u64 = pieces.iter().filter(|(k, _)| !k.contains('?')).map(|(_, p)| p.len() as u64).sum();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let mut seen = std::collections::HashSet::new();
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = [0; 4096];
                let n = socket.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.split_whitespace().nth(1).unwrap();
                let data = if let Some(name) = path.strip_suffix(".m3u8") {
                    let (query, end) = if seen.insert(name.to_owned()) { ("", "") } else { ("?renewed", "#EXT-X-ENDLIST\n") };
                    format!("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:12\n#EXT-X-MAP:URI=\"{name}.init{query}\"\n#EXTINF:1,\n{name}.m4s\n{end}").into_bytes()
                } else {
                    pieces.remove(path).expect("each part requested once")
                };
                let header = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", data.len());
                socket.write_all(header.as_bytes()).await.unwrap();
                socket.write_all(&data).await.unwrap();
            }
        });
        let mut hls = HLSGrabber::new(&format!("{base}/v.m3u8"), dir.path().join("joined.ts"), 1);
        hls.set_audio_url(Some(format!("{base}/a.m3u8")));
        hls.set_record_live(true);
        let saved = timeout(Duration::from_secs(6), hls.run()).await.unwrap().unwrap();
        server.abort();
        assert_eq!(saved, dir.path().join("joined.mp4"));
        assert_eq!(hls.progress.bytes.load(Ordering::Relaxed), bytes);
        assert!(hls.take_notes().is_empty());
        let mut check = tools::command("", "ffmpeg").unwrap();
        check.args(["-v", "error", "-nostdin", "-xerror", "-i"]).arg(saved).args(["-map", "0:v:0", "-map", "0:a:0", "-f", "null", "-"]);
        tools::capture(&mut check, 512, 15, "check both tracks").await.unwrap();
    }

    #[tokio::test]
    async fn live_gap_preserves_the_playable_prefix_with_a_warning() {
        let (url, server) = broadcast("#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:50\n#EXTINF:1,\nthree.ts\n#EXT-X-ENDLIST").await;
        let dir = tempfile::tempdir().unwrap();
        let mut hls = HLSGrabber::new(&url, dir.path().join("broadcast.ts"), 1);
        hls.set_record_live(true);
        hls.set_ts_to_mp4(false);
        let path = timeout(Duration::from_secs(6), hls.run()).await.unwrap().unwrap();
        server.abort();
        assert_eq!(fs::read(path).unwrap(), b"onetwo");
        assert!(hls.take_notes()[0].contains("skipped"));
    }

    #[test]
    fn live_window_joins_near_the_edge_and_aligns_shorter_audio_segments() {
        let dir = tempfile::tempdir().unwrap();
        let base = Url::parse("https://media.example/show.m3u8").unwrap();
        let playlist = |duration, segments| {
            let mut body = String::from("#EXTM3U\n");
            for i in 0..segments {
                body.push_str(&format!("#EXTINF:{duration},\n{i}.ts\n"));
            }
            media_playlist(&body, &base).unwrap()
        };
        let video = RecordingTrack::new(dir.path(), playlist(6, 100), Stream::Video).unwrap();
        let mut audio = RecordingTrack::new(dir.path(), playlist(2, 300), Stream::Audio).unwrap();
        assert_eq!(video.first_new().unwrap(), 97);
        audio.window_ms = video.playlist.durations_ms.iter().rev().take(3).copied().fold(0, u64::saturating_add);
        assert_eq!(audio.first_new().unwrap(), 291);
        audio.last = Some(audio.playlist.segments[295].clone());
        assert_eq!(audio.first_new().unwrap(), 296, "fallback without a media sequence");
    }
}
