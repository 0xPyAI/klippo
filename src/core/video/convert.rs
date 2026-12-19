//! Local conversion. The output is staged beside its destination and published
//! with create-new semantics. Never overwrite the original or a raced-in file.
use super::ffmpeg;
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::oneshot;

pub const CANCELLED: &str = "Conversion cancelled.";

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    #[default]
    Mp4,
    WebM,
    Mp3,
    M4a,
    Wav,
}
impl Format {
    pub const ALL: [Self; 5] = [Self::Mp4, Self::WebM, Self::Mp3, Self::M4a, Self::Wav];
    pub fn label(self) -> &'static str {
        match self {
            Self::Mp4 => "MP4 · H.264 + AAC",
            Self::WebM => "WebM · VP9 + Opus",
            Self::Mp3 => "MP3 · 192 kb/s",
            Self::M4a => "M4A · AAC 192 kb/s",
            Self::Wav => "WAV · 16-bit PCM",
        }
    }
    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::WebM => "webm",
            Self::Mp3 => "mp3",
            Self::M4a => "m4a",
            Self::Wav => "wav",
        }
    }
    pub fn audio_only(self) -> bool {
        matches!(self, Self::Mp3 | Self::M4a | Self::Wav)
    }
    fn options(self) -> &'static [&'static str] {
        match self {
            Self::Mp4 => {
                &["-c:v", "libx264", "-preset", "veryfast", "-crf", "21", "-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"]
            }
            Self::WebM => &[
                "-c:v",
                "libvpx-vp9",
                "-row-mt",
                "1",
                "-deadline",
                "good",
                "-cpu-used",
                "4",
                "-crf",
                "32",
                "-b:v",
                "0",
                "-c:a",
                "libopus",
                "-b:a",
                "160k",
            ],
            Self::Mp3 => &["-c:a", "libmp3lame", "-b:a", "192k"],
            Self::M4a => &["-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"],
            Self::Wav => &["-c:a", "pcm_s16le"],
        }
    }
}

#[derive(Default)]
pub struct Progress {
    pub duration_us: AtomicU64,
    pub converted_us: AtomicU64,
}

#[derive(Debug, Clone)]
pub struct Request {
    pub input: PathBuf,
    pub output: PathBuf,
    pub format: Format,
    pub ffmpeg: String,
    pub duration_secs: u64,
}

struct Staging {
    dir: PathBuf,
    file: PathBuf,
}
impl Staging {
    fn new(output: &Path, format: Format) -> io::Result<Self> {
        let parent = output.parent().ok_or_else(|| io::Error::other("Choose an output folder."))?;
        let mut id = [0; 8];
        getrandom::fill(&mut id).map_err(|_| io::Error::other("Could not create a temporary filename."))?;
        let dir = parent.join(format!(".klippo-convert-{:016x}", u64::from_le_bytes(id)));
        fs::create_dir(&dir)?;
        let file = dir.join(format!("media.{}", format.extension()));
        Ok(Self { dir, file })
    }
    async fn publish(&self, output: &Path, stop: &mut oneshot::Receiver<()>) -> Result<(), String> {
        if fs::metadata(&self.file).map_err(|e| e.to_string())?.len() == 0 {
            return Err("FFmpeg returned an empty file.".into());
        }
        match fs::hard_link(&self.file, output) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err("Another file now occupies that name. Choose another output.".into()),
            Err(_) => {
                // Some removable drives cannot create hard links.
                let mut src = tokio::fs::File::open(&self.file).await.map_err(|e| e.to_string())?;
                let mut dst = tokio::fs::File::create_new(output).await.map_err(|e| format!("Cannot create the converted file. {e}"))?;
                let result = tokio::select! {
                    biased;
                    _=stop=>Err(CANCELLED.into()),
                    result=async{
                        tokio::io::copy(&mut src,&mut dst).await?;
                        dst.sync_all().await
                    }=>result.map_err(|e|e.to_string())
                };
                drop(dst);
                if result.is_err() {
                    let _ = fs::remove_file(output);
                }
                result
            }
        }
    }
}
impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.file);
        let _ = fs::remove_dir(&self.dir);
    }
}

impl Request {
    pub fn validate(&self) -> Result<(), String> {
        ffmpeg::check_file(&self.input)?;
        if !self.output.is_absolute() || !self.output.parent().is_some_and(Path::is_dir) {
            return Err("Choose an existing output folder.".into());
        }
        if self.output.try_exists().map_err(|e| e.to_string())? {
            return Err("That name is already in use. Choose a new name to keep both files.".into());
        }
        if !self.output.extension().is_some_and(|e| e.eq_ignore_ascii_case(self.format.extension())) {
            return Err(format!("Choose a filename ending in .{}.", self.format.extension()));
        }
        Ok(())
    }
    pub async fn run(&self, progress: &Progress, stop: oneshot::Receiver<()>) -> Result<PathBuf, String> {
        self.run_section(progress, stop, None).await
    }

    pub(super) async fn run_section(
        &self, progress: &Progress, mut stop: oneshot::Receiver<()>, range_ms: Option<(u64, u64)>,
    ) -> Result<PathBuf, String> {
        self.validate()?;
        let duration = if self.duration_secs > 0 {
            self.duration_secs
        } else {
            tokio::select! {
                biased;
                _=&mut stop=>return Err(CANCELLED.into()),
                duration=ffmpeg::duration(&self.ffmpeg,&self.input)=>duration.unwrap_or(0)
            }
        };
        progress.duration_us.store(duration.saturating_mul(1_000_000), Ordering::Relaxed);
        let temp = Staging::new(&self.output, self.format).map_err(|e| format!("Cannot create a temporary file. {e}"))?;
        let mut cmd = ffmpeg::decoder(&self.ffmpeg)?;
        if let Some((start, _)) = range_ms {
            cmd.args(["-ss", &format!("{}ms", start)]);
        }
        cmd.arg("-i").arg(&self.input);
        if let Some((start, end)) = range_ms {
            let len = end.checked_sub(start).filter(|n| *n > 0).ok_or("The chapter range is empty.")?;
            cmd.args(["-t", &format!("{}ms", len), "-abort_on", "empty_output"]);
        }
        cmd.args([
            "-n",
            "-sn",
            "-dn",
            "-map_metadata",
            "-1",
            "-map_chapters",
            "-1",
            "-nostats",
            "-progress",
            "pipe:1",
        ]);
        if self.format.audio_only() {
            cmd.args(["-map", "0:a:0", "-vn"]);
        } else {
            cmd.args(["-map", "0:V:0", "-map", "0:a:0?", "-vf", "scale=trunc(iw/2)*2:trunc(ih/2)*2", "-pix_fmt", "yuv420p"]);
        }
        cmd.args(self.format.options()).args(["-threads", "3"]).arg(&temp.file);
        if !matches!(stop.try_recv(), Err(oneshot::error::TryRecvError::Empty)) {
            return Err(CANCELLED.into());
        }
        let mut child = cmd.spawn().map_err(|e| format!("Cannot start FFmpeg. {e}"))?;
        let mut lines = BufReader::new(child.stdout.take().ok_or("Cannot read FFmpeg progress.")?).lines();
        let monitor = async {
            while let Some(line) = lines.next_line().await.map_err(|_| "Cannot read FFmpeg progress.".to_string())? {
                if let Some(t) = line.strip_prefix("out_time_us=").and_then(|s| s.parse::<u64>().ok()) {
                    progress.converted_us.store(t, Ordering::Relaxed);
                }
            }
            child.wait().await.map_err(|e| e.to_string())
        };
        let status = tokio::select! {
            biased;
            _=&mut stop=>{let _=child.kill().await;return Err(CANCELLED.into());}
            result=monitor=>result?
        };
        if !status.success() {
            return Err(if self.format.audio_only() {
                "FFmpeg could not convert the audio. Check that the file contains a readable audio track and there is enough space."
            } else {
                "FFmpeg could not convert the video. Check the source, available disk space and selected encoder."
            }
            .into());
        }
        if !matches!(stop.try_recv(), Err(oneshot::error::TryRecvError::Empty)) {
            return Err(CANCELLED.into());
        }
        temp.publish(&self.output, &mut stop).await?;
        Ok(self.output.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::video::{
        ffmpeg::{self, Input},
        tools,
    };
    async fn clip(path: &Path) {
        let mut cmd = tools::command("", "ffmpeg").unwrap();
        cmd.args([
            "-v",
            "error",
            "-nostdin",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=192x108:rate=16",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=44100",
            "-t",
            "1.5",
            "-threads",
            "1",
            "-c:v",
            "libx264",
            "-c:a",
            "aac",
            "-movflags",
            "+faststart",
            "-n",
        ])
        .arg(path);
        tools::capture(&mut cmd, 512, 20, "test clip").await.unwrap();
    }

    async fn check_clip(path: &Path, length: f64, video: bool) {
        assert!(fs::metadata(path).unwrap().len() > 100);
        let Ok(mut probe) = tools::command("", "ffprobe") else { return };
        probe.args(["-v", "error", "-show_entries", "format=duration:stream=codec_type", "-of", "json"]).arg(path);
        let output = tools::capture(&mut probe, 8192, 8, "ffprobe").await.unwrap();
        let info: serde_json::Value = serde_json::from_slice(&output).unwrap();
        let duration = info["format"]["duration"].as_str().unwrap().parse::<f64>().unwrap();
        assert!((duration - length).abs() < 0.08, "expected {length}, got {duration}");
        let tracks = info["streams"].as_array().unwrap();
        assert!(tracks.iter().any(|t| t["codec_type"] == "audio"));
        assert_eq!(tracks.iter().any(|t| t["codec_type"] == "video"), video);
    }

    #[tokio::test]
    async fn chapter_exports_keep_only_the_selected_ranges_and_preserve_existing_files() {
        use crate::core::video::{chapters::Chapter, Media};
        use tokio::sync::watch;
        if tools::locate("", "ffmpeg").is_none() {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("Talk.mp4");
        fs::write(&destination, b"original").unwrap();
        let sibling = temp.path().join("Talk - Chapters");
        fs::create_dir(&sibling).unwrap();
        fs::write(sibling.join("keep"), b"unrelated").unwrap();
        let mut media = Media {
            duration: 2,
            chapters: vec![
                Chapter { title: "Opening".into(), start_ms: 0, end_ms: 375, selected: true },
                Chapter { title: "Skip".into(), start_ms: 375, end_ms: 875, selected: false },
                Chapter { title: "Ending".into(), start_ms: 875, end_ms: 1500, selected: true },
            ],
            ..Default::default()
        };
        let export = media.chapter_plan("").unwrap().prepare(&destination).unwrap();
        let source = export.source();
        clip(&source).await;
        let original = fs::read(&source).unwrap();
        let (stop, rx) = watch::channel(false);
        let mut steps = Vec::new();
        let (folder, size) = export.run(&source, rx.clone(), |i| steps.push(i)).await.unwrap();
        assert_eq!(steps, [1, 2]);
        assert!(!source.exists());
        assert_eq!(folder, temp.path().join("Talk - Chapters (2)"));
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 2);
        let first = folder.join("01 - Opening.mp4");
        let last = folder.join("03 - Ending.mp4");
        check_clip(&first, 0.375, true).await;
        check_clip(&last, 0.625, true).await;
        assert_eq!(size, fs::metadata(&first).unwrap().len() + fs::metadata(&last).unwrap().len());
        assert_eq!(fs::read(sibling.join("keep")).unwrap(), b"unrelated");

        media.audio_only = true;
        media.chapters[0].selected = false;
        let existing = temp.path().join("Talk - 03 - Ending.m4a");
        fs::write(&existing, b"existing").unwrap();
        let export = media.chapter_plan("").unwrap().prepare(&destination).unwrap();
        let source = export.source();
        fs::write(&source, &original).unwrap();
        let (audio, size) = export.run(&source, rx.clone(), |_| {}).await.unwrap();
        assert_eq!(audio, temp.path().join("Talk - 03 - Ending (2).m4a"));
        check_clip(&audio, 0.625, false).await;
        assert_eq!(size, fs::metadata(&audio).unwrap().len());
        assert_eq!(fs::read(&existing).unwrap(), b"existing");
        assert_eq!(fs::read(&destination).unwrap(), b"original");
        assert!(!source.exists());

        let export = media.chapter_plan("").unwrap().prepare(&destination).unwrap();
        let source = export.source();
        fs::write(&source, &original).unwrap();
        stop.send_replace(true);
        assert!(export.run(&source, rx, |_| panic!("cancelled job started")).await.unwrap_err().is::<crate::core::DownloadStopped>());
        assert!(!source.exists());
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 5);

        // A bad final boundary must not leave a partial set of clips.
        media.audio_only = false;
        media.chapters[0].selected = true;
        media.chapters[2].start_ms = 8000;
        media.chapters[2].end_ms = 9000;
        let export = media.chapter_plan("").unwrap().prepare(&destination).unwrap();
        let source = export.source();
        fs::write(&source, original).unwrap();
        let (_keep, rx) = watch::channel(false);
        let err = export.run(&source, rx, |_| {}).await.unwrap_err();
        assert!(err.to_string().contains("chapter 3"), "{err}");
        assert!(!source.exists());
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 5);
    }

    #[tokio::test]
    async fn local_ffmpeg_extracts_thumbnails_partial_previews_and_converts_every_preset() {
        if tools::locate("", "ffmpeg").is_none() {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("sample video.mp4");
        clip(&input).await;
        let original = fs::read(&input).unwrap();
        let thumbnail = ffmpeg::decode("", &Input::File(input.clone()), false).await.unwrap();
        assert_eq!(thumbnail.count(), 1);
        assert_eq!(thumbnail.size, ffmpeg::THUMBNAIL);
        let preview = ffmpeg::decode("", &Input::File(input.clone()), true).await.unwrap();
        assert!(preview.count() > 5);
        assert_ne!(preview.frame(1).unwrap(), preview.frame(5).unwrap());

        let part = temp.path().join("v_00000.part");
        let next = temp.path().join("v_00001.part");
        fs::write(&part, &original[..original.len() / 2]).unwrap();
        fs::write(&next, &original[original.len() / 2..original.len() * 3 / 4]).unwrap();
        let incomplete = ffmpeg::decode("", &Input::Parts(vec![part, next]), true).await.unwrap();
        assert!(incomplete.count() > 0 && incomplete.count() < preview.count());
        let invalid = temp.path().join("empty.mp4");
        fs::write(&invalid, []).unwrap();
        assert!(ffmpeg::decode("", &Input::File(invalid), true).await.is_err());

        for format in Format::ALL {
            let output = temp.path().join(format!("converted.{}", format.extension()));
            let job = Request { input: input.clone(), output: output.clone(), format, ffmpeg: "".into(), duration_secs: 0 };
            let progress = Progress::default();
            let (_tx, rx) = oneshot::channel();
            let done = job.run(&progress, rx).await.unwrap_or_else(|e| panic!("{format:?}: {e}"));
            assert_eq!(done, output);
            assert!(fs::metadata(&output).unwrap().len() > 100);
            assert!(progress.converted_us.load(Ordering::Relaxed) > 0);
            assert!(job.validate().is_err());
            if ffmpeg::duration("", &input).await.is_some() {
                assert!(ffmpeg::duration("", &output).await.is_some());
            }
        }
        let output = temp.path().join("cancelled.mp4");
        let job = Request { input: input.clone(), output: output.clone(), format: Format::Mp4, ffmpeg: "".into(), duration_secs: 2 };
        let (tx, rx) = oneshot::channel();
        tx.send(()).unwrap();
        assert_eq!(job.run(&Progress::default(), rx).await.unwrap_err(), CANCELLED);
        assert!(!output.exists());
        assert_eq!(fs::read(&input).unwrap(), original);
        assert!(fs::read_dir(temp.path()).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().starts_with(".klippo-convert-")));
    }

    #[tokio::test]
    async fn conversion_preserves_racing_output_and_original() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("movie.mp4");
        let temp = Staging::new(&dest, Format::Mp4).unwrap();
        fs::write(&temp.file, b"new").unwrap();
        fs::write(&dest, b"user file").unwrap();
        let (_tx, mut rx) = oneshot::channel();
        assert!(temp.publish(&dest, &mut rx).await.is_err());
        assert_eq!(fs::read(&dest).unwrap(), b"user file");
        let job = Request { input: dest.clone(), output: dest.clone(), format: Format::Mp4, ffmpeg: "".into(), duration_secs: 2 };
        assert!(job.validate().is_err());
        let staged = temp.dir.clone();
        drop(temp);
        assert!(!staged.exists());
    }
}
