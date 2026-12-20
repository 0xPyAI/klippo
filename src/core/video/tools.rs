//! Helpers are opt-in local programs. Never resolve an executable relative to a
//! download directory or use a shell to interpret a media name.
pub(crate) mod managed;

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::Command;

pub fn locate(configured: &str, name: &str) -> Option<PathBuf> {
    locate_with(configured, name, |key| std::env::var_os(key))
}

// Settings and media jobs must agree on which installation to use.
fn locate_with(configured: &str, name: &str, env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let configured = configured.trim().trim_matches('"');
    let valid =
        |p: &PathBuf| p.is_absolute() && (!cfg!(windows) || p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))) && p.is_file();
    // A missing manual choice must never silently run a different program.
    if !configured.is_empty() {
        let p = PathBuf::from(configured);
        return valid(&p).then_some(p);
    }
    if cfg!(windows) {
        if let Some(path) = env("APPDATA").and_then(|root| managed::locate(&PathBuf::from(root).join("Klippo"), name)) {
            return Some(path);
        }
    }
    let executable = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let path = env("PATH").unwrap_or_default();
    let found = std::env::split_paths(&path).filter(|dir| dir.is_absolute()).map(|dir| dir.join(&executable)).find(valid);
    if found.is_some() || !cfg!(windows) {
        return found;
    }

    // GUI processes can inherit an old PATH after a per-user installation.
    let dirs: &[(&str, &str)] = match name {
        "yt-dlp" => &[("LOCALAPPDATA", r"Programs\yt-dlp"), ("LOCALAPPDATA", r"Microsoft\WinGet\Links"), ("ProgramFiles", "yt-dlp")],
        "ffmpeg" | "ffprobe" => &[
            ("LOCALAPPDATA", r"Programs\FFmpeg\bin"),
            ("LOCALAPPDATA", r"Programs\FFmpeg"),
            ("LOCALAPPDATA", r"Microsoft\WinGet\Links"),
            ("ProgramFiles", r"FFmpeg\bin"),
            ("ProgramFiles", "FFmpeg"),
            ("ProgramFiles", r"WinGet\Links"),
        ],
        _ => return None,
    };
    let common = [("USERPROFILE", r".local\bin"), ("USERPROFILE", r"scoop\shims"), ("ProgramData", r"chocolatey\bin")];
    let root = |key: &str| env(key).map(PathBuf::from).filter(|p| p.is_absolute());
    let installed = dirs.iter().chain(&common).filter_map(|(key, dir)| Some(root(key)?.join(dir).join(&executable))).find(valid);
    if installed.is_some() || name == "yt-dlp" {
        return installed;
    }
    [("LOCALAPPDATA", r"Microsoft\WinGet\Packages"), ("ProgramFiles", r"WinGet\Packages")]
        .into_iter()
        .find_map(|(key, dir)| winget_ffmpeg(root(key)?.join(dir), &executable))
}

// WinGet can put a versioned bin directory directly on PATH without creating
// links. Inspect only the FFmpeg package and prefer the newest installed build.
fn winget_ffmpeg(packages: PathBuf, executable: &str) -> Option<PathBuf> {
    let package = packages.join("Gyan.FFmpeg_Microsoft.Winget.Source_8wekyb3d8bbwe");
    std::fs::read_dir(package)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let folder = entry.file_name();
            let version = folder.to_str()?.strip_prefix("ffmpeg-")?.strip_suffix("-full_build")?;
            let numbers = version.split('.').map(str::parse::<u32>).collect::<Result<Vec<_>, _>>().ok()?;
            let path = entry.path().join("bin").join(executable);
            path.is_file().then_some((numbers, path))
        })
        .max()
        .map(|(_, path)| path)
}

pub fn command(configured: &str, name: &str) -> Result<Command, String> {
    let path =
        locate(configured, name).ok_or_else(|| format!("Select {name} in Settings > Downloads > Video streams, or add it to PATH."))?;
    let mut cmd = Command::new(path);
    cmd.kill_on_drop(true).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    Ok(cmd)
}

/// Bound memory and execution time even for damaged media or a hung extractor.
/// Dropping the future also terminates the helper.
pub async fn capture(cmd: &mut Command, limit: usize, timeout: u64, label: &str) -> Result<Vec<u8>, String> {
    let run = async {
        let mut child = cmd.spawn().map_err(|e| format!("Cannot start {label}. {e}"))?;
        let mut stdout = child.stdout.take().ok_or_else(|| format!("No output from {label}."))?.take(limit as u64 + 1);
        let mut data = Vec::new();
        stdout.read_to_end(&mut data).await.map_err(|e| e.to_string())?;
        if data.len() > limit {
            return Err(format!("{label} returned too much data."));
        }
        if !child.wait().await.map_err(|e| e.to_string())?.success() {
            return Err(format!("{label} could not read this source."));
        }
        Ok(data)
    };
    tokio::time::timeout(Duration::from_secs(timeout), run).await.map_err(|_| format!("{label} timed out."))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_helpers_must_be_absolute_local_programs() {
        assert!(locate("ffmpeg.exe", "ffmpeg").is_none());
        assert!(locate("..\\Downloads\\test.exe", "ffmpeg").is_none());
        assert!(locate("https://example.org/ffmpeg.exe", "ffmpeg").is_none());
    }

    #[test]
    fn explicit_helper_takes_priority_even_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        let manual = dir.path().join("my helper.exe");
        let automatic = dir.path().join(format!("yt-dlp{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&manual, []).unwrap();
        std::fs::write(&automatic, []).unwrap();
        let env = |key: &str| (key == "PATH").then(|| dir.path().as_os_str().to_owned());
        let quoted = format!(" \"{}\" ", manual.display());
        assert_eq!(locate_with(&quoted, "yt-dlp", env), Some(manual.clone()));
        std::fs::remove_file(&manual).unwrap();
        assert_eq!(locate_with(&quoted, "yt-dlp", env), None);
        assert_eq!(locate_with("", "yt-dlp", env), Some(automatic));
    }

    #[cfg(windows)]
    #[test]
    fn windows_yt_dlp_falls_back_to_install_folders_only_after_path() {
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join(r"Programs\yt-dlp\yt-dlp.exe");
        let on_path = dir.path().join("yt-dlp.exe");
        std::fs::create_dir_all(local.parent().unwrap()).unwrap();
        std::fs::write(&local, []).unwrap();
        std::fs::write(&on_path, []).unwrap();
        std::fs::write(local.with_file_name("ffmpeg.exe"), []).unwrap();
        let env = |key: &str| (key == "LOCALAPPDATA").then(|| dir.path().as_os_str().to_owned());
        assert_eq!(locate_with("", "yt-dlp", env), Some(local));
        assert_eq!(locate_with("", "ffmpeg", env), None);
        let both = |key: &str| (key == "PATH").then(|| dir.path().as_os_str().to_owned()).or_else(|| env(key));
        assert_eq!(locate_with("", "yt-dlp", both), Some(on_path));
    }

    #[cfg(windows)]
    #[test]
    fn ffmpeg_respects_manual_and_path_choices_before_windows_installs() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join(r"Programs\FFmpeg\bin");
        std::fs::create_dir_all(&bin).unwrap();
        let local = bin.join("ffmpeg.exe");
        let probe = bin.join("ffprobe.exe");
        let on_path = dir.path().join("ffmpeg.exe");
        for file in [&local, &probe, &on_path] {
            std::fs::write(file, []).unwrap();
        }
        let env = |key: &str| (key == "LOCALAPPDATA").then(|| dir.path().as_os_str().to_owned());
        assert_eq!(locate_with("", "ffmpeg", env), Some(local.clone()));
        assert_eq!(locate_with("", "ffprobe", env), Some(probe));
        let both = |key: &str| (key == "PATH").then(|| dir.path().as_os_str().to_owned()).or_else(|| env(key));
        assert_eq!(locate_with("", "ffmpeg", both), Some(on_path));
        assert_eq!(locate_with(local.to_str().unwrap(), "ffmpeg", both), Some(local.clone()));
        std::fs::remove_file(&local).unwrap();
        assert_eq!(locate_with(local.to_str().unwrap(), "ffmpeg", both), None);
    }

    #[cfg(windows)]
    #[test]
    fn winget_finds_the_latest_complete_ffmpeg_binary_without_a_path_entry() {
        let dir = tempfile::tempdir().unwrap();
        let packages = dir.path().join(r"Microsoft\WinGet\Packages");
        let package = packages.join("Gyan.FFmpeg_Microsoft.Winget.Source_8wekyb3d8bbwe");
        let env = |key: &str| (key == "LOCALAPPDATA").then(|| dir.path().as_os_str().to_owned());
        for bin in [packages.join(r"Other\ffmpeg-99-full_build\bin"), package.join(r"ffmpeg-nightly-full_build\bin")] {
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::write(bin.join("ffmpeg.exe"), []).unwrap();
        }
        assert_eq!(locate_with("", "ffmpeg", env), None);
        std::fs::create_dir_all(package.join(r"ffmpeg-9.0-full_build\bin")).unwrap();
        for version in ["8.9", "8.10.1"] {
            let bin = package.join(format!("ffmpeg-{version}-full_build")).join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::write(bin.join("ffmpeg.exe"), []).unwrap();
        }
        assert_eq!(locate_with("", "ffmpeg", env), Some(package.join(r"ffmpeg-8.10.1-full_build\bin\ffmpeg.exe")));
        assert_eq!(locate_with("", "ffprobe", env), None);
    }
}
