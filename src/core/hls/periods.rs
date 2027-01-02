//! Join finished DASH periods and HLS sections with independent headers.
//! The concat reader sees only generated file names in a private work
//! directory. No page addresses or remote playlist syntax are passed to it.
use super::*;
use crate::core::{parts, video::tools};

pub(super) fn section_name(stream: Stream, index: usize) -> String {
    match (stream, index) {
        (Stream::Video, 0) => "video.bin".into(),
        (Stream::Audio, 0) => "audio.bin".into(),
        _ => format!("{}-{index}.bin", stream.prefix()),
    }
}

impl MediaPlaylist {
    // Each boundary includes the initialization that starts that section.
    // Keep HLS audio and video timelines independent. Audio can have a
    // single header while the video changes headers at each chapter.
    fn sections(&self) -> Vec<(usize, u64)> {
        if !self.period_ends.is_empty() {
            return self.period_ends.iter().map(|&end| (end, 0)).collect();
        }
        let mut first = 0;
        let initial = usize::from(self.init.is_some());
        let mut result = Vec::new();
        let boundaries = self.map_changes.keys().copied().chain(std::iter::once(self.segments.len()));
        for (changes, end) in boundaries.enumerate() {
            let duration = self.durations_ms.get(first..end)
                .filter(|list| !list.contains(&0))
                .map(|list| list.iter().copied().fold(0u64, u64::saturating_add)).unwrap_or(0);
            result.push((initial + changes + end, duration));
            first = end;
        }
        result
    }
}

impl HLSGrabber {
    pub(super) fn check_periods(&self, video: &MediaPlaylist, audio: Option<&MediaPlaylist>) -> Result<(), BoxError> {
        if !video.period_ends.is_empty() && audio.is_some_and(|a| a.period_ends.len() != video.period_ends.len()) {
            return Err("The number of DASH audio and video periods differs.".into());
        }
        if tools::locate(&self.ffmpeg, "ffmpeg").is_none() {
            return Err("Joining stream sections requires FFmpeg. Select it in Settings > Downloads > Video streams.".into());
        }
        Ok(())
    }

    fn write_periods(&self, media: &MediaPlaylist, stream: Stream, dir: &Path) -> Result<Vec<u64>, BoxError> {
        let mut first = 0;
        let mut durations = Vec::new();
        for (end, duration) in media.sections() {
            if *self.cancel_rx.borrow() {
                return Err(Box::new(DownloadStopped));
            }
            let path = dir.join(section_name(stream, durations.len()));
            self.concat_range(stream, first..end, &path, None)?;
            durations.push(duration);
            first = end;
        }
        Ok(durations)
    }

    fn section_index(dir: &Path, stream: Stream, durations: &[u64], hls: bool) -> Result<(PathBuf, bool), BoxError> {
        let index = dir.join(format!("{}.ffconcat", stream.prefix()));
        let mut list = File::create_new(&index)?;
        writeln!(list, "ffconcat version 1.0")?;
        let mut webm = None;
        for (i, ms) in durations.iter().copied().enumerate() {
            let name = section_name(stream, i);
            let path = dir.join(&name);
            let is_webm = mkvmux::looks_like_webm(&path);
            if (!hls && !is_webm && !mp4mux::looks_like_mp4(&path)) || webm.is_some_and(|old| old != is_webm) {
                return Err("A section has a missing or incompatible media header.".into());
            }
            webm = Some(is_webm);
            writeln!(list, "file {name}")?;
            if ms > 0 {
                writeln!(list, "duration {}.{:03}", ms / 1000, ms % 1000)?;
            }
        }
        Ok((index, webm.unwrap_or(false)))
    }

    pub(super) async fn assemble_periods(&self, video: &MediaPlaylist, audio: Option<&MediaPlaylist>, drm_keys: Option<&crate::core::drm::DrmKeys>) -> Result<PathBuf, BoxError> {
        if let Some(dir) = self.output_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(dir)?;
        }
        let work = tempfile::Builder::new().prefix("periods-").tempdir_in(&self.temp_dir)?;
        let picture = self.write_periods(video, Stream::Video, work.path())?;
        let sound = audio.map(|a| self.write_periods(a, Stream::Audio, work.path())).transpose()?;
        if let Some(keys) = drm_keys {
            self.decrypt_sections(work.path(), Stream::Video, picture.len(), keys).await?;
            if let Some(counts) = &sound {
                self.decrypt_sections(work.path(), Stream::Audio, counts.len(), keys).await?;
            }
        }
        let path = self.join_sections(work.path(), &picture, sound.as_deref(), video.period_ends.is_empty()).await?;
        drop(work);
        let _ = resume::clear(&self.temp_dir, Source::Hls);
        Ok(path)
    }

    pub(super) async fn join_sections(&self, dir: &Path, video: &[u64], audio: Option<&[u64]>, hls: bool) -> Result<PathBuf, BoxError> {
        let (picture, webm) = Self::section_index(dir, Stream::Video, video, hls)?;
        let mut cmd = tools::command(&self.ffmpeg, "ffmpeg")?;
        // MP4 audio can include a few padding samples at each boundary.
        // Let the muxer adjust overlapping DTS, but fail on an empty track.
        cmd.args(["-v", "error", "-nostdin", "-abort_on", "empty_output+empty_output_stream", "-y"]);
        let formats = if hls { "concat,mov,mpegts,aac" } else { "concat,mov,matroska" };
        let input = ["-protocol_whitelist", "file", "-format_whitelist", formats, "-f", "concat", "-safe", "1", "-i"];
        cmd.args(input).arg(picture);
        let mut mixed = false;
        if let Some(audio) = audio {
            let (sound, audio_webm) = Self::section_index(dir, Stream::Audio, audio, hls)?;
            mixed = audio_webm != webm;
            if mixed && hls {
                return Err("Incompatible HLS audio and video containers.".into());
            }
            cmd.args(input).arg(sound);
        }
        let ext = if mixed { "mkv" } else if webm { "webm" } else { "mp4" };
        let staged = parts::stage(&self.output_path)?;
        cmd.args([
            "-map", if hls && audio.is_none() { "0:v:0?" } else { "0:v:0" },
            "-map", if audio.is_some() { "1:a:0" } else { "0:a:0?" },
            "-map_metadata", "-1", "-c", "copy", "-f", if mixed { "matroska" } else { ext },
        ]).arg(&*staged);
        let mut stop = self.cancel_rx.clone();
        tokio::select! {
            biased;
            _ = wait_for_true(&mut stop) => return Err(Box::new(DownloadStopped)),
            result = tools::capture(&mut cmd, 1024, 3600, "FFmpeg") => {
                result.map_err(|e| format!("Could not join the stream sections. {e}"))?;
            }
        }
        if staged.metadata()?.len() == 0 {
            return Err("FFmpeg returned an empty video file.".into());
        }
        let wanted = with_extension(&self.output_path, ext);
        if self.finish_tx.is_some() {
            if *self.cancel_rx.borrow() {
                return Err(Box::new(DownloadStopped));
            }
            return Ok(parts::publish_new(staged, &wanted)?);
        }
        Ok(parts::publish(staged, &self.output_path, &wanted)?)
    }
}
