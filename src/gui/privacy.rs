//! User-scoped protection for the two profile files and their automatic backups.
//! The native host and GUI must read the same format. Never fall back to saving
//! plaintext when Windows fails to protect a record.
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

static LOCKED: AtomicBool = AtomicBool::new(false);
static SAVE_FAILED: AtomicBool = AtomicBool::new(false);

pub(super) fn locked() -> bool {
    LOCKED.load(Ordering::Relaxed)
}

pub(crate) fn warning() -> Option<&'static str> {
    if LOCKED.load(Ordering::Relaxed) {
        Some("Klippo could not unlock this profile. Reopen it under the original Windows account. Saving is paused.")
    } else if SAVE_FAILED.load(Ordering::Relaxed) {
        Some("Klippo could not save your protected profile. Check disk space and folder access.")
    } else {
        None
    }
}

pub(super) fn save(save: impl FnOnce() -> io::Result<()>) {
    if !LOCKED.load(Ordering::Relaxed) {
        SAVE_FAILED.store(save().is_err(), Ordering::Relaxed);
    }
}

#[cfg(windows)]
const HEADER: &str = "Klippo-DPAPI-v1:";

#[cfg(windows)]
fn transform(data: &[u8], encrypt: bool) -> io::Result<Vec<u8>> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB};
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len().try_into().map_err(|_| io::Error::other("Profile too large"))?,
        pbData: data.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB { cbData: 0, pbData: null_mut() };
    // SAFETY: Windows reads the live input only during this call. Both APIs allocate
    // a LocalAlloc result. Copy the indicated length and release it on this thread.
    unsafe {
        let ok = if encrypt {
            CryptProtectData(&input, null(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut output)
        } else {
            CryptUnprotectData(&input, null_mut(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut output)
        };
        if ok == 0 || output.pbData.is_null() {
            return Err(io::Error::last_os_error());
        }
        let result = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData.cast());
        Ok(result)
    }
}

#[cfg(windows)]
fn seal(data: &[u8]) -> io::Result<String> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    Ok(format!("{HEADER}{}", STANDARD.encode(transform(data, true)?)))
}

#[cfg(windows)]
pub(super) fn encode(json: &str) -> io::Result<String> {
    seal(json.as_bytes())
}

#[cfg(not(windows))]
pub(super) fn encode(json: &str) -> io::Result<String> {
    Ok(json.to_owned())
}

pub(super) fn decode(data: String) -> io::Result<String> {
    #[cfg(windows)]
    if let Some(encoded) = data.strip_prefix(HEADER) {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let bytes = STANDARD.decode(encoded).map_err(io::Error::other)?;
        return String::from_utf8(transform(&bytes, false)?).map_err(io::Error::other);
    }
    // Legacy 1.9.2 profiles.
    Ok(data)
}

pub(super) fn read(path: &std::path::Path) -> io::Result<String> {
    let data = std::fs::read_to_string(path)?;
    decode(data).inspect_err(|_| LOCKED.store(true, Ordering::Relaxed))
}

/// A damaged external backup must never lock the running profile. Legacy
/// plaintext is supported only for Klippo's own pre-1.9.3 profile files.
pub(super) fn decode_backup(data: String) -> io::Result<String> {
    #[cfg(windows)]
    if data.starts_with(HEADER) {
        return decode(data);
    }
    #[cfg(not(windows))]
    let _ = data;
    Err(io::Error::other("Select a protected Klippo backup created under this Windows account."))
}

/// Only the GUI, after obtaining its single-instance lock, migrates existing files.
/// Preserve damaged snapshots byte-for-byte inside the protected wrapper.
#[cfg(windows)]
pub(super) fn migrate(dir: &std::path::Path) -> io::Result<()> {
    use std::fs;
    use std::io::Write;
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    for name in ["settings.json", "downloads.json"] {
        for suffix in ["", ".bak", ".bad", ".tmp"] {
            let path = dir.join(format!("{name}{suffix}"));
            let meta = match fs::symlink_metadata(&path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                result => result?,
            };
            if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(io::Error::other("Unsafe profile file"));
            }
            let data = fs::read(&path)?;
            if data.is_empty() || data.starts_with(HEADER.as_bytes()) {
                continue;
            }
            let protected = seal(&data)?;
            // Keep any interrupted migration intact. A stale staging file must
            // not prevent future launches from protecting the original.
            let mut nonce = [0; 8];
            getrandom::fill(&mut nonce).map_err(|_| io::Error::other("Cannot stage a protected profile"))?;
            let temp = dir.join(format!("{name}{suffix}.{:016x}.protecting", u64::from_le_bytes(nonce)));
            let mut writer = fs::File::create_new(&temp)?;
            let written = writer.write_all(protected.as_bytes()).and_then(|_| writer.sync_all());
            drop(writer);
            if let Err(e) = written.and_then(|_| fs::rename(&temp, &path)) {
                let _ = fs::remove_file(temp);
                return Err(e);
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn upgrade(dir: &std::path::Path) {
    if migrate(dir).is_err() {
        LOCKED.store(true, Ordering::Relaxed);
    }
}

#[cfg(all(windows, test))]
mod tests {
    use super::*;

    #[test]
    fn profile_round_trip_and_legacy_migration_protect_backups() {
        let dir = tempfile::tempdir().unwrap();
        let interrupted = dir.path().join("settings.json.protecting");
        std::fs::write(&interrupted, "interrupted").unwrap();
        let sample = r#"{"password":"test-only secret","name":"日本語"}"#;
        for name in ["settings.json", "downloads.json.bak", "downloads.json.bad"] {
            std::fs::write(dir.path().join(name), sample).unwrap();
        }
        migrate(dir.path()).unwrap();
        migrate(dir.path()).unwrap();
        assert_eq!(std::fs::read_to_string(interrupted).unwrap(), "interrupted");
        for name in ["settings.json", "downloads.json.bak", "downloads.json.bad"] {
            let path = dir.path().join(name);
            let raw = std::fs::read_to_string(path).unwrap();
            assert!(raw.starts_with(HEADER) && !raw.contains("test-only"));
            assert_eq!(decode(raw).unwrap(), sample);
        }
        assert!(decode(format!("{HEADER}AAAA")).is_err());
        assert_eq!(decode(sample.into()).unwrap(), sample);
    }
}
