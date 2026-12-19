//! Bounded local decoding and explicit, non-destructive conversion. The
//! decoder accepts regular media containers, never a remote URL or playlist.
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use super::tools;

const DEMUXERS: &str = "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,mpegts,avi,asf,flv,mp3,ogg,wav,flac,aac,mpeg,mpegvideo";

fn local(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    #[cfg(windows)]
    if !matches!(path.components().next(),Some(std::path::Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::Disk(_)|std::path::Prefix::VerbatimDisk(_)))
    {
        return false;
    }
    path.is_file()
}

pub(super) fn decoder(configured: &str) -> Result<Command, String> {
    let mut cmd = tools::command(configured, "ffmpeg")?;
    cmd.args([
        "-hide_banner",
        "-nostdin",
        "-v",
        "error",
        "-max_alloc",
        "134217728",
        "-filter_threads",
        "2",
        "-threads",
        "2",
        "-protocol_whitelist",
        "file,pipe",
        "-format_whitelist",
        DEMUXERS,
    ]);
    Ok(cmd)
}

pub(super) fn check_file(path: &Path) -> Result<(), String> {
    if !local(path) {
        return Err("Choose a local media file that still exists.".into());
    }
    Ok(())
}

pub(super) fn probe(configured: &str) -> Option<Command> {
    let mut tool = tools::locate(configured, "ffmpeg")?;
    tool.set_file_name(format!("ffprobe{}", std::env::consts::EXE_SUFFIX));
    let mut cmd = tools::command(tool.to_str()?, "ffprobe").ok()?;
    cmd.args([
        "-v",
        "error",
        "-protocol_whitelist",
        "file,pipe",
        "-format_whitelist",
        DEMUXERS,
    ]);
    Some(cmd)
}

pub async fn duration(configured: &str, path: &Path) -> Option<u64> {
    check_file(path).ok()?;
    let mut cmd = probe(configured)?;
    cmd.args(["-show_entries", "format=duration", "-of", "default=nk=1:nw=1"]).arg(path);
    let bytes = tools::capture(&mut cmd, 512, 8, "ffprobe").await.ok()?;
    let s = std::str::from_utf8(&bytes).ok()?.trim().parse::<f64>().ok()?;
    (s.is_finite() && s > 0.).then_some(s.ceil() as u64)
}

#[derive(Clone, Debug)]
pub enum Input {
    File(PathBuf),
    /// Completed pieces only, starting with the initialisation segment.
    Parts(Vec<PathBuf>),
}

#[derive(Debug)]
pub struct Frames {
    pub size: [usize; 2],
    pub data: Vec<u8>,
}
impl Frames {
    pub fn count(&self) -> usize {
        self.data.len() / (self.size[0] * self.size[1] * 3)
    }
    pub fn frame(&self, index: usize) -> Option<&[u8]> {
        let frame = self.size[0] * self.size[1] * 3;
        self.data.chunks_exact(frame).nth(index)
    }
}

pub const FPS: usize = 8;
pub const THUMBNAIL: [usize; 2] = [216, 122];
const FRAME: [usize; 2] = [480, 270];
const PART_LIMIT: u64 = 24 * 1024 * 1024;

async fn feed_parts(input: &Input, stdin: Option<tokio::process::ChildStdin>) -> Result<(), String> {
    let (Input::Parts(paths), Some(mut pipe)) = (input, stdin) else {
        return Ok(());
    };
    let mut remaining = PART_LIMIT;
    for path in paths.iter().take(12) {
        if remaining == 0 {
            break;
        }
        check_file(path)?;
        let file = tokio::fs::File::open(path).await.map_err(|_| "The video is still downloading.")?;
        match tokio::io::copy(&mut file.take(remaining), &mut pipe).await {
            Ok(n) => remaining -= n,
            Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => break,
            Err(_) => return Err("Couldn't read the partial video.".into()),
        }
    }
    let _ = pipe.shutdown().await;
    Ok(())
}

/// Extract a still or a short silent preview. A partial file may end with
/// an error after valid frames, so keep only complete RGB frames.
pub async fn decode(configured: &str, input: &Input, preview: bool) -> Result<Frames, String> {
    let mut cmd = decoder(configured)?;
    let [width, height] = if preview { FRAME } else { THUMBNAIL };
    let count = if preview { 6 * FPS } else { 1 };
    let frame_size = width * height * 3;
    let limit = frame_size * count;
    match input {
        Input::File(path) => {
            check_file(path)?;
            cmd.arg("-i").arg(path);
        }
        Input::Parts(_) => {
            cmd.stdin(Stdio::piped()).args(["-i", "pipe:0"]);
        }
    }
    let mut filters = if preview { format!("fps={FPS},") } else { String::new() };
    filters.push_str(&format!(
        "scale={width}:{height}:force_original_aspect_ratio=decrease,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2,setsar=1"
    ));
    cmd.args([
        "-map",
        "0:V:0",
        "-an",
        "-sn",
        "-dn",
        "-vf",
        &filters,
        "-frames:v",
        &count.to_string(),
        "-threads",
        "1",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgb24",
        "pipe:1",
    ]);
    let run = async {
        let mut child = cmd.spawn().map_err(|e| format!("Could not start FFmpeg. {e}"))?;
        let mut output = child.stdout.take().ok_or("Could not read FFmpeg frames.")?.take(limit as u64 + 1);
        let mut data = Vec::with_capacity(frame_size);
        let read = async { output.read_to_end(&mut data).await.map_err(|_| "Could not read FFmpeg frames.".to_string()) };
        tokio::try_join!(feed_parts(input, child.stdin.take()), read)?;
        if data.len() > limit {
            return Err("The decoder returned too much data.".into());
        }
        let _ = child.wait().await;
        data.truncate(data.len() / frame_size * frame_size);
        if data.is_empty() {
            return Err("No readable frames yet. Some formats need the complete file before preview.".into());
        }
        Ok(Frames { size: [width, height], data })
    };
    tokio::time::timeout(Duration::from_secs(if preview { 18 } else { 8 }), run)
        .await
        .map_err(|_| "FFmpeg timed out while reading the video.".to_string())?
}
