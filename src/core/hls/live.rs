//! Follow a sliding HLS playlist or a dynamic DASH presentation. Keep a local file per continuous section
//! and append only fully received segments. An interrupted request never
//! contributes a partial segment to the recording.
use super::*;
use tokio::time::{sleep, timeout, Instant};

struct RecordingTrack {
    playlist: MediaPlaylist,
    stream: Stream,
    file: File,
    scratch: PathBuf,
    last: Option<HlsSegment>,
    next: Option<u64>,
    next_tick: Option<u64>,
    window_ms: u64,
    init_digest: Option<[u8; 32]>,
    active_map: Option<HlsSegment>,
    section_ms: Vec<u64>,
    keys: HashMap<String, [u8; 16]>,
    updated: Instant,
}

impl RecordingTrack {
    fn new(dir: &Path, playlist: MediaPlaylist, stream: Stream) -> io::Result<Self> {
        let name = if stream == Stream::Video { "video.bin" } else { "audio.bin" };
        Ok(Self {
            playlist,
            stream,
            file: File::create_new(dir.join(name))?,
            scratch: dir.join(format!("{}.part", stream.prefix())),
            last: None,
            next: None,
            next_tick: None,
            window_ms: 0,
            init_digest: None,
            active_map: None,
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
            // Renditions need not use the same segment duration. Choose the
            // audio boundary closest to the start of the captured video.
            if self.window_ms > 0 && list.durations_ms.len() == list.segments.len() {
                let mut elapsed = 0u64;
                for (i, &ms) in list.durations_ms.iter().enumerate().rev() {
                    if ms == 0 {
                        break;
                    }
                    let next = elapsed.saturating_add(ms);
                    if next >= self.window_ms {
                        return Ok(if elapsed > 0 && self.window_ms - elapsed < next - self.window_ms { i + 1 } else { i });
                    }
                    elapsed = next;
                    if i == 0 {
                        return Ok(0);
                    }
                }
            }
            return Ok(list.segments.len().saturating_sub(3));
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
        if let (Some(first), Some(next)) = (list.sequence, self.next) {
            let offset = next.checked_sub(first).ok_or("The live playlist skipped part of the broadcast.")?;
            return Ok(offset.min(list.segments.len() as u64) as usize);
        }
        list.segments
            .iter()
            .position(|p| p.url == last.url && p.byte_range == last.byte_range)
            .map(|index| index + 1)
            .ok_or_else(|| "The live playlist lost its previous segment.".into())
    }

    async fn fetch(&mut self, grabber: &HLSGrabber, client: &Client, part: &HlsSegment) -> Result<u64, BoxError> {
        // Keep only the active key. A long broadcast may change keys often.
        self.keys.retain(|url, _| part.key.as_ref().is_some_and(|k| &k.uri == url));
        timeout(Duration::from_secs(15), grabber.load_keys(client, std::iter::once(part), &mut self.keys))
            .await
            .map_err(|_| "The live key request timed out.")??;
        let mut tries = 0;
        loop {
            let counter = HlsProgress::default();
            let result =
                timeout(Duration::from_secs(20), fetch_part(client, &grabber.request, part, &self.scratch, &counter, &self.keys)).await;
            let error = match result {
                Ok(Ok(n)) => return Ok(n),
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

    fn append(&mut self, grabber: &HLSGrabber, bytes: u64) -> Result<(), BoxError> {
        let before = self.file.metadata()?.len();
        let mut part = File::open(&self.scratch)?;
        if let Err(err) = io::copy(&mut part, &mut self.file) {
            self.file.set_len(before)?;
            return Err(err.into());
        }
        drop(part);
        fs::remove_file(&self.scratch)?;
        grabber.progress.bytes.fetch_add(bytes, Ordering::Relaxed);
        Ok(())
    }

    // Check the header in force at the actual start of this window. A
    // change of a signed URL can still refer to the existing header.
    async fn begin_segment(&mut self, index: usize, grabber: &HLSGrabber, client: &Client) -> Result<bool, BoxError> {
        let map = self.playlist.map_at(index);
        let boundary = (index == 0 && self.playlist.begins_section) || self.playlist.map_changes.contains_key(&index);
        if !boundary && self.active_map.as_ref() == map {
            return Ok(self.last.is_none());
        }
        let init = map.cloned().ok_or("The broadcast switched to a different media format.")?;
        let bytes = self.fetch(grabber, client, &init).await?;
        let digest = self.header_digest()?;
        self.active_map = Some(init);
        if self.last.is_some() {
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
        self.append(grabber, bytes)?;
        Ok(true)
    }

    async fn consume(&mut self, grabber: &HLSGrabber, client: &Client) -> Result<(), BoxError> {
        let index = self.first_new()?;
        for i in index..self.playlist.segments.len() {
            let new_section = self.begin_segment(i, grabber, client).await?;
            let part = self.playlist.segments[i].clone();
            let bytes = self.fetch(grabber, client, &part).await?;
            self.append(grabber, bytes)?;
            // Do not publish a trailing initialization with no media when
            // the user stops or the next segment fails partway through.
            if new_section {
                self.section_ms.push(0);
            }
            let ms = self.playlist.durations_ms.get(i).copied().unwrap_or(0);
            if let Some(duration) = self.section_ms.last_mut() {
                *duration = duration.saturating_add(ms);
            }
            self.last = Some(part);
            self.next = self.playlist.sequence.and_then(|first| first.checked_add(i as u64 + 1));
            self.next_tick = self.playlist.dash.as_ref().and_then(|w| w.starts.get(i + 1).copied().or(w.end));
            self.updated = Instant::now();
            if self.stream == Stream::Video {
                grabber.progress.recorded_ms.fetch_add(ms, Ordering::Relaxed);
                grabber.progress.done_parts.fetch_add(1, Ordering::Relaxed);
            }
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
        self.update(grabber, client, next).await
    }

    async fn update(&mut self, grabber: &HLSGrabber, client: &Client, next: MediaPlaylist) -> Result<(), BoxError> {
        if self.playlist.dash.as_ref().map(|w| &w.identity) != next.dash.as_ref().map(|w| &w.identity) || !next.period_ends.is_empty() {
            return Err("The live DASH period or track changed.".into());
        }
        self.playlist = next;
        self.consume(grabber, client).await?;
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
            Ok(Ok(Some(data))) if dash::looks_like_mpd(&data.0) => break data,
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
        track.window_ms = video.playlist.durations_ms.iter().rev().take(3).copied().fold(0, u64::saturating_add);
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
        sleep(Duration::from_millis(pause * 500)).await;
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
    ) -> Result<PathBuf, BoxError> {
        let parent = self.temp_dir.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        fs::create_dir_all(parent)?;
        if let Some(dir) = self.output_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(dir)?;
        }
        // Never append to an old VOD resume folder or a previous broadcast.
        let work = tempfile::Builder::new().prefix(".klippo-live-").tempdir_in(parent)?;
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
        if picture.last.is_none() {
            result?;
            if *finish.borrow() {
                return Err(Box::new(DownloadStopped));
            }
            return Err("Recording ended before the first complete video segment arrived.".into());
        }
        if let Err(error) = result {
            self.note(format!("Recording ended early. Saved the complete segments. {error}"));
        }
        let has_audio = sound.as_ref().is_some_and(|t| t.last.is_some());
        if sound.is_some() && !has_audio {
            self.note("Recording ended before the first complete audio segment. Saved video only.".into());
        }
        let video_ms = std::mem::take(&mut picture.section_ms);
        let audio_ms = sound.as_mut().map(|track| std::mem::take(&mut track.section_ms)).unwrap_or_default();
        drop((picture, sound));
        self.progress.stage.store(HlsProgress::MERGING, Ordering::Relaxed);
        if video_ms.len() > 1 || audio_ms.len() > 1 {
            let audio = has_audio.then_some(audio_ms.as_slice());
            match self.join_sections(work.path(), &video_ms, audio, true).await {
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
