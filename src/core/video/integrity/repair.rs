//! Recover into a temporary sibling. The GUI publishes it only after the
//! original file, scanner verdict and verification settings are rechecked.
use super::{ffmpeg, tools, Check, Mode};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tempfile::TempPath;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Repair {
    Off,
    Remux,
    #[default]
    Automatic,
}

impl Repair {
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Remux => "Remux only",
            Self::Automatic => "Remux, then re-encode",
        }
    }
}

pub(crate) struct Candidate {
    pub file: TempPath,
    pub reencoded: bool,
}

impl Candidate {
    pub fn target(original: &Path) -> PathBuf {
        let name = original.file_stem().unwrap_or_default().to_string_lossy();
        let stem: String = name.chars().take(160).collect();
        original.with_file_name(format!("{stem} - Repaired.mkv"))
    }

    pub fn report(&self) -> String {
        let method = if self.reencoded { "Re-encoded" } else { "Remuxed" };
        format!("{method} and fully checked a repaired copy. The original was kept.")
    }
}

impl Check {
    pub(crate) async fn recover(&self, original: &Path, policy: Repair) -> Result<Candidate, String> {
        if policy == Repair::Off {
            return Err("Repair is off.".into());
        }
        // A rebuild cannot invent absent tracks or redownload a truncated tail.
        let tracks = self.read_tracks(original).await?;
        let expected = tracks.seconds.unwrap_or_default().max(self.duration as f64);
        if expected <= 0. {
            return Err("No reliable duration is available to verify a repair.".into());
        }
        let strict = Check { mode: Mode::Full, audio: Some(tracks.audio), ..self.clone() };
        match strict.attempt(original, expected, false).await {
            Ok(copy) => Ok(copy),
            Err(_) if policy == Repair::Automatic => strict.attempt(original, expected, true).await,
            Err(e) => Err(e),
        }
    }

    async fn attempt(&self, original: &Path, expected: f64, reencoded: bool) -> Result<Candidate, String> {
        let directory = original.parent().ok_or("Missing video folder.")?;
        let file = tempfile::Builder::new()
            .prefix(".klippo-repair-")
            .suffix(".mkv")
            .tempfile_in(directory)
            .map_err(|e| format!("Could not create a repaired copy. {e}"))?
            .into_temp_path();
        let mut cmd = ffmpeg::decoder(&self.ffmpeg)?;
        cmd.args(["-y", "-fflags", "+genpts+discardcorrupt", "-err_detect", "ignore_err", "-i"])
            .arg(original)
            .args(["-map", "0:V:0", "-map", "0:a?", "-dn"]);
        if reencoded {
            cmd.args(["-c:v", "libx264", "-preset", "veryfast", "-crf", "18", "-threads", "2", "-c:a", "aac", "-b:a", "192k"]);
        } else {
            cmd.args(["-map", "0:s?", "-c", "copy"]);
        }
        cmd.args(["-avoid_negative_ts", "make_zero", "-f", "matroska"]).arg(&file);
        tools::capture(&mut cmd, 4096, 2 * 60 * 60, "FFmpeg repair").await?;
        self.run(&file).await?;
        // Container duration can come from an intact audio track. Require video
        // frames through the end as well, even when sound is longer.
        let actual = self.decode(&file, 0., true, true).await?.ok_or("The repaired duration could not be confirmed.")?;
        if actual + (expected * 0.01).clamp(0.35, 2.) < expected {
            return Err("The repaired video ends too early.".into());
        }
        Ok(Candidate { file, reencoded })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn recovery_fully_decodes_a_damaged_clip_and_never_overwrites_the_source() {
        if ffmpeg::probe("").is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("film.mp4");
        let mut cmd = tools::command("", "ffmpeg").unwrap();
        cmd.args([
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=128x96:r=12:d=6",
            "-f",
            "lavfi",
            "-i",
            "sine=d=6",
            "-c:a",
            "aac",
            "-c:v",
            "mpeg4",
            "-g",
            "12",
            "-movflags",
            "+faststart",
        ])
        .arg(&source);
        tools::capture(&mut cmd, 8, 30, "test video").await.unwrap();
        let check = Check { mode: Mode::Full, ffmpeg: String::new(), duration: 6, audio: Some(true) };
        let copy = check.recover(&source, Repair::Remux).await.unwrap();
        assert!(!copy.reencoded);
        drop(copy);
        let mut bytes = std::fs::read(&source).unwrap();
        let p = bytes.windows(4).position(|v| v == b"mdat").unwrap() + 900;
        bytes[p..p + 88].fill(0xff);
        std::fs::write(&source, &bytes).unwrap();
        assert!(check.run(&source).await.is_err());
        let copy = check.recover(&source, Repair::Automatic).await.unwrap();
        assert!(copy.reencoded);
        let existing = Candidate::target(&source);
        std::fs::write(&existing, b"keep").unwrap();
        assert!(copy.file.persist_noclobber(&existing).is_err());
        assert_eq!(std::fs::read(existing).unwrap(), b"keep");
        assert_eq!(std::fs::read(source).unwrap(), bytes);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[tokio::test]
    async fn missing_audio_and_short_files_are_never_presented_as_repaired() {
        if ffmpeg::probe("").is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("silent.mp4");
        let mut cmd = tools::command("", "ffmpeg").unwrap();
        cmd.args(["-f", "lavfi", "-i", "color=s=96x64:d=1", "-c:v", "mpeg4"]).arg(&path);
        tools::capture(&mut cmd, 8, 30, "test video").await.unwrap();
        let mut check = Check { mode: Mode::Full, ffmpeg: String::new(), duration: 1, audio: Some(true) };
        assert!(check.recover(&path, Repair::Automatic).await.is_err());
        check.audio = None;
        check.duration = 120;
        assert!(check.recover(&path, Repair::Automatic).await.is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
