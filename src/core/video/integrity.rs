//! Validate local playback with bounded FFprobe output and an FFmpeg null sink.
//! The original is never modified, converted or uploaded.
use super::{ffmpeg, tools};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

mod repair;
pub use repair::Repair;
pub(crate) use repair::Candidate;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    Off,
    #[default]
    Quick,
    Full,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Quick => "Quick playback check",
            Self::Full => "Full playback check",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Check {
    pub mode: Mode,
    pub ffmpeg: String,
    pub duration: u64,
    pub audio: Option<bool>,
}

struct Tracks {
    seconds: Option<f64>,
    audio: bool,
}

fn seconds(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.parse().ok()).filter(|v| v.is_finite() && *v > 0.)
}

fn check_duration(expected: f64, actual: f64, track: &str) -> Result<(), String> {
    let tolerance = (expected * 0.02).clamp(2., 15.);
    if actual + tolerance < expected {
        return Err(format!("The {track} ends early ({actual:.1} of {expected:.1} seconds)."));
    }
    Ok(())
}

fn inspect(data: &Value, expected: u64, audio: Option<bool>) -> Result<Tracks, String> {
    let streams = data["streams"].as_array().ok_or("No readable tracks were found.")?;
    let video = streams
        .iter()
        .find(|s| s["codec_type"] == "video" && s["disposition"]["attached_pic"] != 1)
        .ok_or("No playable video track was found.")?;
    let sound = streams.iter().find(|s| s["codec_type"] == "audio");
    if audio == Some(true) && sound.is_none() {
        return Err("The selected audio track is missing.".into());
    }
    let duration = seconds(&video["duration"]).or_else(|| seconds(&data["format"]["duration"]));
    if let Some(length) = duration {
        check_duration(expected as f64, length, "video")?;
        if audio == Some(true) {
            if let Some(actual) = sound.and_then(|s| seconds(&s["duration"])) {
                check_duration(length, actual, "audio")?;
            }
        }
    }
    Ok(Tracks { seconds: duration, audio: sound.is_some() })
}

impl Check {
    pub(crate) fn available(configured: &str) -> bool {
        ffmpeg::probe(configured).is_some()
    }

    pub async fn run(&self, path: &Path) -> Result<String, String> {
        if !Self::available(&self.ffmpeg) {
            return if self.mode == Mode::Quick {
                Ok("Playback not checked. Install FFmpeg and FFprobe to enable checks.".into())
            } else {
                Err("Full playback check needs FFmpeg with FFprobe. Check Video streams settings.".into())
            };
        };
        let tracks = self.read_tracks(path).await?;
        self.verify(path, tracks).await
    }

    async fn read_tracks(&self, path: &Path) -> Result<Tracks, String> {
        let mut probe = ffmpeg::probe(&self.ffmpeg).ok_or("Repair requires FFmpeg and FFprobe.")?;
        ffmpeg::check_file(path)?;
        probe
            .args([
                "-max_alloc",
                "134217728",
                "-show_entries",
                "format=duration:stream=codec_type,duration:stream_disposition=attached_pic",
                "-of",
                "json",
            ])
            .arg(path);
        let data = tools::capture(&mut probe, 256 * 1024, 30, "FFprobe").await?;
        let metadata = serde_json::from_slice(&data).map_err(|_| "Could not read track information.")?;
        inspect(&metadata, self.duration, self.audio)
    }

    async fn verify(&self, path: &Path, tracks: Tracks) -> Result<String, String> {
        let full = self.mode == Mode::Full;
        let decoded = self.decode(path, 0., full, false).await?;
        let mut summary = if full {
            if let Some(actual) = decoded {
                check_duration(self.duration as f64, actual, "playback")?;
                if let Some(length) = tracks.seconds {
                    check_duration(length, actual, "playback")?;
                }
            }
            "Full playback check passed".to_owned()
        } else if let Some(length) = tracks.seconds.or_else(|| (self.duration > 0).then_some(self.duration as f64)).filter(|n| *n > 3.) {
            self.decode(path, length - 2., false, false).await?;
            "Start and end samples passed".to_owned()
        } else {
            "Opening sample passed".to_owned()
        };
        if !tracks.audio {
            summary.push_str(if self.audio == Some(false) { " · Silent source" } else { " · No audio track found" });
        }
        Ok(summary)
    }

    async fn decode(&self, path: &Path, start: f64, full: bool, video_only: bool) -> Result<Option<f64>, String> {
        let mut cmd = ffmpeg::decoder(&self.ffmpeg)?;
        cmd.args(["-xerror", "-err_detect", "explode", "-nostats", "-stats_period", "30", "-progress", "pipe:1"]);
        if start > 0. {
            cmd.args(["-ss", &format!("{start:.3}")]);
        }
        cmd.arg("-i").arg(path).args(["-map", "0:V:0", "-sn", "-dn"]);
        if !video_only {
            cmd.args(["-map", "0:a:0?"]);
        }
        if !full {
            cmd.args(["-t", "3"]);
        }
        cmd.args(["-f", "null", "-"]);
        let timeout = if full { 2 * 60 * 60 } else { 60 };
        let bytes = tools::capture(&mut cmd, 256 * 1024, timeout, "FFmpeg playback check").await?;
        let output = String::from_utf8_lossy(&bytes);
        let last = |key: &str| output.lines().rev().find_map(|s| s.strip_prefix(key)?.trim().parse::<u64>().ok());
        if last("frame=").unwrap_or(0) == 0 {
            return Err(
                if start > 0. { "No video frames near the expected end." } else { "The file has no decodable video frames." }.into()
            );
        }
        Ok(last("out_time_us=").map(|time| time as f64 / 1e6))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn detect_missing_or_short_tracks_without_flagging_intentionally_silent_clips() {
        let video = json!({"codec_type":"video","duration":"98.8"});
        let picture = json!({"codec_type":"video","disposition":{"attached_pic":1}});
        let audio = json!({"codec_type":"audio","duration":"30"});
        assert!(inspect(&json!({"streams":[picture,audio]}), 0, None).is_err());
        let silent = json!({"streams":[video]});
        assert!(inspect(&silent, 100, Some(false)).is_ok());
        assert!(inspect(&silent, 100, Some(true)).is_err());
        assert!(inspect(&silent, 150, None).is_err());
        assert!(inspect(&json!({"streams":[video,audio]}), 99, Some(true)).is_err());
        assert!(inspect(&json!({"streams":[]}), 0, None).is_err());
    }

    #[tokio::test]
    async fn verify_real_av_silent_and_corrupt_video_when_helpers_are_installed() {
        if ffmpeg::probe("").is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.mp4");
        let mut check = Check { mode: Mode::Quick, ffmpeg: String::new(), duration: 5, audio: Some(true) };
        for sound in [true, false] {
            let mut cmd = tools::command("", "ffmpeg").unwrap();
            cmd.args(["-y", "-f", "lavfi", "-i", "color=c=blue:s=96x64:r=10:d=5"]);
            if sound {
                cmd.args(["-f", "lavfi", "-i", "sine=d=5", "-c:a", "aac"]);
            }
            cmd.args(["-c:v", "mpeg4", "-movflags", "+faststart"]).arg(&path);
            tools::capture(&mut cmd, 8, 30, "test video").await.unwrap();
            check.mode = Mode::Quick;
            assert_eq!(check.run(&path).await.is_ok(), sound);
            if sound {
                check.mode = Mode::Full;
                assert!(check.run(&path).await.unwrap().starts_with("Full"));
                check.duration = 25;
                assert!(check.run(&path).await.unwrap_err().contains("early"));
                check.duration = 5;
                let len = std::fs::metadata(&path).unwrap().len();
                std::fs::OpenOptions::new().write(true).open(&path).unwrap().set_len(len / 2).unwrap();
                assert!(check.run(&path).await.is_err());
            } else {
                check.audio = Some(false);
                assert!(check.run(&path).await.unwrap().contains("Silent"));
            }
        }
        std::fs::write(&path, b"not a movie").unwrap();
        assert!(check.run(&path).await.is_err());
    }
}
