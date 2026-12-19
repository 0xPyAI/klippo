//! Helpers are opt-in local programs. Never resolve an executable relative to a
//! download directory or use a shell to interpret a media name.
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::Command;

pub fn locate(configured: &str, name: &str) -> Option<PathBuf> {
    let configured = configured.trim().trim_matches('"');
    let executable = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let valid =
        |p: &PathBuf| p.is_absolute() && (!cfg!(windows) || p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))) && p.is_file();
    if !configured.is_empty() {
        let p = PathBuf::from(configured);
        return valid(&p).then_some(p);
    }
    std::env::split_paths(&std::env::var_os("PATH")?).filter(|p| p.is_absolute()).map(|dir| dir.join(&executable)).find(valid)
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
}
