//! Hold the verified MSI read-only until Windows Installer takes over.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};

use super::download::Package;
use crate::gui::{state::app_data_dir, system};
use crate::profile::is_update_installer;

pub(crate) struct PreparedInstaller {
    path: PathBuf,
    lock: Option<File>,
    handed_off: bool,
}

impl Drop for PreparedInstaller {
    fn drop(&mut self) {
        drop(self.lock.take());
        if !self.handed_off {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn private_directory(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    let redirected = {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    };
    #[cfg(not(windows))]
    let redirected = meta.is_symlink();
    if !path.is_absolute() || !meta.is_dir() || redirected {
        return Err(io::Error::other("Cannot use the Klippo update folder."));
    }
    Ok(())
}

fn staging_dir(create: bool) -> io::Result<PathBuf> {
    let root = app_data_dir();
    private_directory(&root)?;
    let dir = root.join("Temp");
    if create {
        match fs::create_dir(&dir) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            result => result?,
        }
    }
    private_directory(&dir)?;
    Ok(dir)
}

/// An installer handed to msiexec must survive this process. Avoid touching a
/// recent handoff if the browser restarts Klippo during an update.
pub(super) fn cleanup_old_updates() {
    let Ok(entries) = staging_dir(false).and_then(fs::read_dir) else { return };
    for entry in entries.flatten() {
        if !is_update_installer(&entry.file_name().to_string_lossy()) {
            continue;
        }
        let Ok(info) = entry.metadata() else { continue };
        if info.is_file() && info.modified().ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > Duration::from_secs(86400)) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

impl PreparedInstaller {
    pub(super) fn stage(package: &Package, bytes: &[u8]) -> Result<Self, String> {
        let dir = staging_dir(true).map_err(|e| format!("Cannot use the update folder. {e}"))?;
        Self::write_and_check(&dir, package, bytes).map_err(|e| format!("Could not prepare the update. {e}"))
    }

    fn write_and_check(dir: &Path, package: &Package, bytes: &[u8]) -> io::Result<Self> {
        let mut id = [0u8; 16];
        getrandom::fill(&mut id).map_err(|_| io::Error::other("Cannot create an update filename."))?;
        let path = dir.join(format!("klippo-update-{:032x}.msi", u128::from_ne_bytes(id)));
        let mut create = OpenOptions::new();
        create.write(true).create_new(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            create.share_mode(0);
        }
        let mut writer = create.open(&path)?;
        let mut staged = Self { path, lock: None, handed_off: false };
        let written = writer.write_all(bytes).and_then(|_| writer.sync_all());
        drop(writer);
        written?;

        let mut read = OpenOptions::new();
        read.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};
            read.share_mode(FILE_SHARE_READ).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let mut guard = read.open(&staged.path)?;
        let mut hash = Sha256::new();
        if guard.metadata()?.len() != package.size
            || io::copy(&mut guard, &mut hash)? != package.size
            || hash.finalize()[..] != package.digest
        {
            return Err(io::Error::other("The saved installer failed its SHA-256 check."));
        }
        staged.lock = Some(guard);
        #[cfg(windows)]
        windows::check_product(&staged.path, &package.version)?;
        Ok(staged)
    }

    /// Invoked only after the GUI has shut down and released the instance mutex.
    pub(crate) fn launch(mut self) -> io::Result<()> {
        if system::test_log("update launch") {
            return Ok(());
        }
        #[cfg(windows)]
        {
            windows::launch(&self.path)?;
            self.handed_off = true;
            Ok(())
        }
        #[cfg(not(windows))]
        Err(io::Error::other("This installer requires Windows x64."))
    }
}

#[cfg(windows)]
mod windows {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::process::Command;
    use std::ptr::null_mut;

    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::Globalization::lstrlenW;
    use windows_sys::Win32::System::ApplicationInstallationAndServicing::{
        MsiCloseHandle, MsiDatabaseOpenViewW, MsiOpenDatabaseW, MsiRecordGetStringW, MsiViewExecute, MsiViewFetch, MSIDBOPEN_READONLY,
        MSIHANDLE,
    };
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{FOLDERID_System, SHGetKnownFolderPath};

    use super::*;

    struct Handle(MSIHANDLE);

    impl Drop for Handle {
        fn drop(&mut self) {
            if self.0 != 0 {
                // SAFETY: each handle is owned by one wrapper on this thread.
                unsafe { MsiCloseHandle(self.0) };
            }
        }
    }

    fn checked(status: u32) -> io::Result<()> {
        if status == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(status as i32))
        }
    }

    /// Inspect only the Property table. Never open an installation session or run actions.
    pub(super) fn check_product(path: &Path, version: &str) -> io::Result<()> {
        let path = path.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
        let mut db = Handle(0);
        // SAFETY: the path is terminated and db receives a new read-only handle.
        checked(unsafe { MsiOpenDatabaseW(path.as_ptr(), MSIDBOPEN_READONLY, &mut db.0) })?;
        for (name, expected) in [
            ("ProductName", "Klippo"),
            ("ProductVersion", version),
            ("UpgradeCode", "{568DF531-4727-4631-8CE1-E9AC26B6462E}"),
            ("REBOOT", "ReallySuppress"),
        ] {
            let query = format!("SELECT `Value` FROM `Property` WHERE `Property`='{name}'").encode_utf16().chain([0]).collect::<Vec<_>>();
            let mut view = Handle(0);
            let mut row = Handle(0);
            let mut value = [0_u16; 128];
            let mut len = value.len() as u32;
            // SAFETY: query contains only fixed column names, the handles outlive
            // the calls and the buffer length is in UTF-16 code units.
            unsafe {
                checked(MsiDatabaseOpenViewW(db.0, query.as_ptr(), &mut view.0))?;
                checked(MsiViewExecute(view.0, 0))?;
                checked(MsiViewFetch(view.0, &mut row.0))?;
                checked(MsiRecordGetStringW(row.0, 1, value.as_mut_ptr(), &mut len))?;
            }
            if !value[..len as usize].iter().copied().eq(expected.encode_utf16()) {
                return Err(io::Error::other("The installer does not match this Klippo release."));
            }
        }
        Ok(())
    }

    fn system_folder() -> io::Result<PathBuf> {
        let mut folder = null_mut();
        // SAFETY: the Shell allocates a terminated string. Copy it before freeing it.
        unsafe {
            let hr = SHGetKnownFolderPath(&FOLDERID_System, 0, null_mut(), &mut folder);
            if hr < 0 || folder.is_null() {
                CoTaskMemFree(folder.cast());
                return Err(io::Error::other("Cannot locate Windows Installer."));
            }
            let dir = OsString::from_wide(std::slice::from_raw_parts(folder, lstrlenW(folder) as usize));
            CoTaskMemFree(folder.cast());
            Ok(PathBuf::from(dir))
        }
    }

    pub(super) fn launch(path: &Path) -> io::Result<()> {
        let dir = system_folder()?;
        Command::new(dir.join("msiexec.exe"))
            .current_dir(dir)
            .arg("/i")
            .arg(path)
            .args(["/qf", "/norestart", "KLIPPO_FROM_APP=1", "WIXUI_EXITDIALOGOPTIONALCHECKBOX=1"])
            .spawn()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::update::Transfer;

    #[test]
    fn only_an_explicit_and_still_valid_install_request_survives_exit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("handoff-test");
        let staged =
            || Transfer::Ready(PreparedInstaller { lock: Some(File::create_new(&path).unwrap()), path: path.clone(), handed_off: false });
        assert!(staged().into_approved().is_none(), "ordinary exit discards the download");
        assert!(!path.exists());
        let mut busy = staged();
        assert!(busy.approve());
        busy.revoke();
        assert!(matches!(busy, Transfer::Ready(_)));
        assert!(busy.into_approved().is_none(), "new activity revokes permission");
        assert!(!path.exists());
        let mut confirmed = staged();
        assert!(confirmed.approve());
        assert!(!confirmed.approve());
        let prepared = confirmed.into_approved().unwrap();
        assert!(path.exists());
        drop(prepared);
        assert!(!path.exists());
    }

    #[test]
    fn a_bad_hash_leaves_no_installer_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let package = Package { version: "9.9.9".into(), size: 5, digest: [0; 32] };
        assert!(PreparedInstaller::write_and_check(dir.path(), &package, b"hello").is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[cfg(windows)]
    #[test]
    fn a_valid_digest_does_not_make_an_arbitrary_file_a_klippo_installer() {
        let dir = tempfile::tempdir().unwrap();
        let package = Package { version: "9.9.9".into(), size: 5, digest: Sha256::digest(b"hello").into() };
        assert!(PreparedInstaller::write_and_check(dir.path(), &package, b"hello").is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
