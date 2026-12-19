//! Where stream downloads keep their parts until they are joined: the
//! "Temporary directory" (Options > Save to), or next to the file.

use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::io;
use tempfile::TempPath;

static PARTS_ROOT: RwLock<Option<PathBuf>> = RwLock::new(None);

/// Sets the temporary directory (None keeps parts next to their file).
pub fn set_parts_root(root: Option<PathBuf>) {
    if let Ok(mut guard) = PARTS_ROOT.write() {
        *guard = root.filter(|r| !r.as_os_str().is_empty());
    }
}

/// The folder for the parts of `output` (`suffix` such as ".hls_parts").
/// A download that already keeps its parts next to the file goes on there.
pub fn parts_dir(output: &Path, suffix: &str) -> PathBuf {
    let mut name = output.as_os_str().to_os_string();
    name.push(suffix);
    let beside = PathBuf::from(name);
    let root = PARTS_ROOT.read().ok().and_then(|g| g.clone());
    match root {
        Some(root) if !beside.exists() => {
            use sha2::{Digest, Sha256};
            let hash = Sha256::digest(output.to_string_lossy().as_bytes());
            let tag: String = hash.iter().take(4).map(|b| format!("{:02x}", b)).collect();
            let file = output.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_else(|| "download".to_string());
            root.join(format!("{}.{}{}", file, tag, suffix))
        }
        _ => beside,
    }
}

/// Assemble beside the final file, even when the parts are on a different
/// drive. Cancelling or failing a mux drops this file without damaging a
/// previously completed download.
pub(crate) fn stage(output: &Path) -> io::Result<TempPath> {
    let parent = output.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    Ok(tempfile::Builder::new().prefix(".klippo-").suffix(".tmp").tempfile_in(parent)?.into_temp_path())
}

/// Only the original name is eligible for an explicit overwrite. A change
/// of container can introduce a collision after the download has started.
pub(crate) fn publish(staged: TempPath, original: &Path, wanted: &Path) -> io::Result<PathBuf> {
    if wanted == original {
        staged.persist(original).map_err(|e| e.error)?;
        return Ok(original.to_path_buf());
    }
    publish_new(staged, wanted)
}

/// Recordings and chapter exports always create new files, even if the
/// originally free name was taken while the transfer was in progress.
pub(crate) fn publish_new(mut staged: TempPath, wanted: &Path) -> io::Result<PathBuf> {
    for _ in 0..16 {
        let path = super::http::unique_path(wanted, |p| p.exists() || super::resume::ResumeManager::state_path_for(p).exists());
        if super::resume::ResumeManager::state_path_for(&path).exists() {
            break;
        }
        match staged.persist_noclobber(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => staged = e.path,
            Err(e) => return Err(e.error),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "Choose another name for the finished stream."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changing_the_container_preserves_other_files_and_resume_records() {
        use std::fs;
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("clip.mp4");
        let wanted = original.with_extension("webm");
        fs::write(&original, b"old video").unwrap();
        fs::write(&wanted, b"other file").unwrap();
        let second = dir.path().join("clip (2).webm");
        fs::write(super::super::resume::ResumeManager::state_path_for(&second), b"paused").unwrap();
        let staged = stage(&original).unwrap();
        fs::write(&staged, b"new video").unwrap();
        let actual = publish(staged, &original, &wanted).unwrap();
        assert_eq!(actual, dir.path().join("clip (3).webm"));
        assert_eq!(fs::read(actual).unwrap(), b"new video");
        assert_eq!(fs::read(original).unwrap(), b"old video");
        assert_eq!(fs::read(wanted).unwrap(), b"other file");
        assert!(!second.exists());
    }

    #[test]
    fn failed_assembly_never_truncates_the_selected_output() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("clip.ts");
        std::fs::write(&original, b"complete").unwrap();
        let staged = stage(&original).unwrap();
        std::fs::write(&staged, b"partial").unwrap();
        drop(staged);
        assert_eq!(std::fs::read(original).unwrap(), b"complete");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn parts_go_to_the_temporary_directory() {
        let out = Path::new("C:/Downloads/Video/clip.mp4");
        set_parts_root(None);
        assert_eq!(parts_dir(out, ".hls_parts"), PathBuf::from("C:/Downloads/Video/clip.mp4.hls_parts"));
        set_parts_root(Some(PathBuf::from("D:/Temp")));
        let p = parts_dir(out, ".hls_parts");
        assert!(p.starts_with("D:/Temp") && p.to_string_lossy().ends_with(".hls_parts"), "{}", p.display());
        assert_eq!(p, parts_dir(out, ".hls_parts"), "the same file always maps to the same folder");
        set_parts_root(None);
    }
}
