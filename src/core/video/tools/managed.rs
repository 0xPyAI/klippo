//! Klippo-owned copies only. A small atomic pointer selects a complete version,
//! so a running conversion can finish with the executable it already opened.
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tool {
    YtDlp,
    Ffmpeg,
}

impl Tool {
    pub(crate) const ALL: [Self; 2] = [Self::YtDlp, Self::Ffmpeg];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::YtDlp => "yt-dlp",
            Self::Ffmpeg => "FFmpeg",
        }
    }

    pub(crate) fn files(self) -> &'static [&'static str] {
        match self {
            Self::YtDlp => &["yt-dlp.exe"],
            Self::Ffmpeg => &["ffmpeg.exe", "ffprobe.exe"],
        }
    }

    pub(crate) fn valid_version(self, text: &str) -> bool {
        let parts = text.split('.');
        text.len() <= 32
            && (2..=4).contains(&parts.clone().count())
            && parts.clone().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u32>().is_ok())
            && (self != Self::YtDlp || parts.count() >= 3)
    }

    pub(crate) fn installed(self, profile: &Path) -> Option<Installed> {
        let dir = self.folder(profile, false).ok()?;
        let marker = dir.join("current.json");
        if !regular_file(&marker) || marker.metadata().ok()?.len() > 1024 {
            return None;
        }
        let mut bytes = Vec::new();
        fs::File::open(marker).ok()?.take(1025).read_to_end(&mut bytes).ok()?;
        let active: Installed = serde_json::from_slice(&bytes).ok()?;
        if !self.valid_version(&active.version) || !valid_slot(&active.slot) || !self.complete(&dir.join(&active.slot)) {
            return None;
        }
        Some(active)
    }

    fn complete(self, dir: &Path) -> bool {
        real_directory(dir) && self.files().iter().all(|name| regular_file(&dir.join(name)))
    }

    fn folder(self, profile: &Path, create: bool) -> io::Result<PathBuf> {
        let tools = profile.join("Tools");
        let folder = tools.join(self.label());
        if !profile.is_absolute() {
            return Err(io::Error::other("The Klippo profile folder is unavailable."));
        }
        for path in [profile, &tools, &folder] {
            if create {
                match fs::create_dir(path) {
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                    result => result?,
                }
            }
            if !real_directory(path) {
                return Err(io::Error::other("The video tools folder is unavailable."));
            }
        }
        Ok(folder)
    }

    pub(crate) fn stage(self, profile: &Path) -> io::Result<tempfile::TempDir> {
        let dir = self.folder(profile, true)?;
        tempfile::Builder::new().prefix("release-").rand_bytes(16).tempdir_in(dir)
    }

    pub(crate) fn activate(self, profile: &Path, version: &str, staged: tempfile::TempDir) -> io::Result<()> {
        let dir = self.folder(profile, false)?;
        let slot = staged.path().file_name().and_then(|s| s.to_str()).unwrap_or_default();
        if !self.valid_version(version) || !valid_slot(slot) || staged.path().parent() != Some(&dir) || !self.complete(staged.path()) {
            return Err(io::Error::other("The new tool is incomplete."));
        }
        let old = self.installed(profile);
        let active = Installed { version: version.to_owned(), slot: slot.into(), previous: old.as_ref().map(|i| i.slot.clone()) };
        let mut marker = tempfile::NamedTempFile::new_in(&dir)?;
        marker.write_all(&serde_json::to_vec(&active)?)?;
        marker.as_file().sync_all()?;
        marker.persist(dir.join("current.json")).map_err(|e| e.error)?;
        let _ = staged.keep();

        // Keep one previous version for in-flight work. Never recursively
        // delete a named path or touch other files in this directory.
        if let Some(slot) =
            old.and_then(|i| i.previous).filter(|s| valid_slot(s) && *s != active.slot && Some(s) != active.previous.as_ref())
        {
            let old_dir = dir.join(slot);
            if self.complete(&old_dir) {
                for file in self.files() {
                    let _ = fs::remove_file(old_dir.join(file));
                }
                let _ = fs::remove_dir(old_dir);
            }
        }
        Ok(())
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Installed {
    pub(crate) version: String,
    slot: String,
    previous: Option<String>,
}

fn valid_slot(name: &str) -> bool {
    name.strip_prefix("release-").is_some_and(|s| s.len() == 16 && s.bytes().all(|c| c.is_ascii_alphanumeric()))
}

fn local_metadata(path: &Path) -> Option<fs::Metadata> {
    let meta = path.symlink_metadata().ok()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return None;
        }
    }
    (!meta.is_symlink()).then_some(meta)
}

fn real_directory(path: &Path) -> bool {
    local_metadata(path).is_some_and(|m| m.is_dir())
}

fn regular_file(path: &Path) -> bool {
    local_metadata(path).is_some_and(|m| m.is_file() && m.len() > 0)
}

pub(super) fn locate(profile: &Path, name: &str) -> Option<PathBuf> {
    let tool = match name {
        "yt-dlp" => Tool::YtDlp,
        "ffmpeg" | "ffprobe" => Tool::Ffmpeg,
        _ => return None,
    };
    let installed = tool.installed(profile)?;
    Some(profile.join("Tools").join(tool.label()).join(installed.slot).join(format!("{name}.exe")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage_copy(root: &Path, tool: Tool, data: &[u8]) -> tempfile::TempDir {
        let stage = tool.stage(root).unwrap();
        for file in tool.files() {
            fs::write(stage.path().join(file), data).unwrap();
        }
        stage
    }

    #[test]
    fn activate_only_complete_pairs_and_keep_the_working_version_on_failure() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path();
        let tool = Tool::Ffmpeg;
        tool.activate(profile, "8.1", stage_copy(profile, tool, b"one")).unwrap();
        let old = locate(profile, "ffmpeg").unwrap();
        let probe = locate(profile, "ffprobe").unwrap();
        assert_eq!(probe.parent(), old.parent());
        let bad = tool.stage(profile).unwrap();
        fs::write(bad.path().join("ffmpeg.exe"), b"alone").unwrap();
        assert!(tool.activate(profile, "8.2", bad).is_err());
        assert_eq!(locate(profile, "ffmpeg").unwrap(), old);
        let cancelled = stage_copy(profile, tool, b"cancel");
        let path = cancelled.path().to_path_buf();
        drop(cancelled);
        assert!(!path.exists());
        assert_eq!(tool.installed(profile).unwrap().version, "8.1");
        tool.activate(profile, "8.2", stage_copy(profile, tool, b"two")).unwrap();
        assert_eq!(fs::read(&old).unwrap(), b"one");
        assert_eq!(fs::read(locate(profile, "ffprobe").unwrap()).unwrap(), b"two");
        fs::write(old.with_file_name("notes.txt"), "keep").unwrap();
        tool.activate(profile, "8.3", stage_copy(profile, tool, b"three")).unwrap();
        assert!(!old.exists());
        assert!(old.with_file_name("notes.txt").is_file());
    }

    #[test]
    fn corrupted_metadata_cannot_choose_an_external_program() {
        let root = tempfile::tempdir().unwrap();
        let tool = Tool::YtDlp;
        let dir = tool.folder(root.path(), true).unwrap();
        fs::write(root.path().join("yt-dlp.exe"), b"outside").unwrap();
        for slot in ["../..", "C:/external", "release-../a", "release-12345678901234/5"] {
            fs::write(dir.join("current.json"), serde_json::json!({"version":"2026.01.01","slot":slot}).to_string()).unwrap();
            assert!(locate(root.path(), "yt-dlp").is_none());
        }
        assert_eq!(fs::read(root.path().join("yt-dlp.exe")).unwrap(), b"outside");
    }

    #[cfg(windows)]
    #[test]
    fn explicit_paths_override_managed_tools_and_managed_tools_precede_path() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("Klippo");
        fs::create_dir(&profile).unwrap();
        let path = root.path().join("yt-dlp.exe");
        fs::write(&path, b"external").unwrap();
        let tool = Tool::YtDlp;
        let env = |key: &str| matches!(key, "PATH" | "APPDATA").then(|| root.path().as_os_str().to_owned());
        assert_eq!(super::super::locate_with("", "yt-dlp", env), Some(path.clone()));
        tool.activate(&profile, "2026.09.01", stage_copy(&profile, tool, b"managed")).unwrap();
        assert_eq!(super::super::locate_with("", "yt-dlp", env), locate(&profile, "yt-dlp"));
        assert_eq!(super::super::locate_with(path.to_str().unwrap(), "yt-dlp", env), Some(path.clone()));
        assert_eq!(fs::read(&path).unwrap(), b"external");
    }
}
