//! Clear only Klippo-owned state. Never follow destinations from the download list.
use std::fs;
use std::io::{self, ErrorKind};
use std::os::windows::fs::MetadataExt;
use std::path::Path;

use crate::profile::HOST_NAME;

const REPARSE_POINT: u32 = 0x400;

pub(crate) fn check_root(root: &Path) -> io::Result<()> {
    if !root.is_absolute() || root.file_name().is_none_or(|name| name != "Klippo") {
        return Err(io::Error::other("Unexpected Klippo profile path"));
    }
    match fs::symlink_metadata(root) {
        Ok(m) if m.is_dir() && m.file_attributes() & REPARSE_POINT == 0 => Ok(()),
        Ok(_) => Err(io::Error::other("Refusing a redirected Klippo folder")),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn state_file(name: &str) -> bool {
    if let Some(staged) = name.strip_suffix(".protecting") {
        if let Some((snapshot, nonce)) = staged.rsplit_once('.') {
            if nonce.len() == 16 && nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
                let name = [".bak", ".bad", ".tmp"]
                    .iter()
                    .find_map(|suffix| snapshot.strip_suffix(suffix))
                    .unwrap_or(snapshot);
                return matches!(name, "downloads.json" | "settings.json");
            }
        }
    }
    let base = [".bak", ".bad", ".tmp", ".protecting"]
        .iter()
        .find_map(|s| name.strip_suffix(s))
        .unwrap_or(name);
    matches!(
        base,
        "downloads.json" | "settings.json" | "instance.json" | "torrent-dht.json"
    )
}

#[derive(Clone, Copy)]
enum Folder {
    Profile,
    Backup,
    NativeHost,
    Torrents,
    Temp,
}

fn clear_folder(dir: &Path, folder: Folder) -> io::Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let mut result = Ok(());
    // A locked cache file must not prevent removal of history or saved credentials.
    for entry in entries {
        result = result.and(entry.and_then(|entry| clear_entry(entry, folder)));
    }
    result?;
    // Someone can choose a download destination inside the profile. Keep unknown files.
    match fs::remove_dir(dir) {
        Err(e) if matches!(e.kind(), ErrorKind::DirectoryNotEmpty | ErrorKind::NotFound) => Ok(()),
        result => result,
    }
}

fn clear_entry(entry: fs::DirEntry, folder: Folder) -> io::Result<()> {
    let meta = entry.metadata()?;
    if meta.file_attributes() & REPARSE_POINT != 0 {
        // A junction, cloud placeholder or symbolic link may point outside this profile.
        return Ok(());
    }
    let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
    let path = entry.path();
    if meta.is_dir() {
        match (folder, name.as_str()) {
            (Folder::Profile, "temp") => clear_folder(&path, Folder::Temp)?,
            (Folder::Profile, "native-host") => clear_folder(&path, Folder::NativeHost)?,
            (Folder::Profile, "torrents") => clear_folder(&path, Folder::Torrents)?,
            (Folder::Profile, n) if n.starts_with("backup-") => clear_folder(&path, Folder::Backup)?,
            (Folder::Temp, n) if [".hls_parts", ".yt_parts", ".torrent_parts"].iter().any(|s| n.ends_with(s)) => {
                fs::remove_dir_all(path)?;
            }
            _ => {}
        }
        return Ok(());
    }
    let owned = match folder {
        Folder::Profile | Folder::Backup => state_file(&name),
        Folder::NativeHost => name == format!("{HOST_NAME}.json") || name == format!("{HOST_NAME}.moz.json"),
        Folder::Torrents => name
            .strip_suffix(".torrent")
            .is_some_and(|h| h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit())),
        Folder::Temp => name.ends_with(".tmp") || name.ends_with(".part") || crate::profile::is_update_installer(&name),
    };
    if owned {
        fs::remove_file(path)?;
    }
    Ok(())
}

pub(crate) fn clear(root: &Path) -> io::Result<()> {
    check_root(root)?;
    clear_folder(root, Folder::Profile)
}
