//! Identifiers shared by the desktop app and the Windows uninstaller.
use std::path::Path;

pub const HOST_NAME: &str = "org.klippo.downloader";
pub(crate) const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
pub(crate) const RUN_VALUE: &str = "Klippo";

/// Only randomly named installers staged in Klippo's own Temp directory.
pub(crate) fn is_update_installer(name: &str) -> bool {
    name.strip_prefix("klippo-update-")
        .and_then(|n| n.strip_suffix(".msi"))
        .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Registry keys of the browsers' native messaging hosts (under HKCU).
pub(crate) const BROWSER_KEYS: [&str; 5] = [
    r"Software\Google\Chrome\NativeMessagingHosts",
    r"Software\Chromium\NativeMessagingHosts",
    r"Software\Microsoft\Edge\NativeMessagingHosts",
    r"Software\BraveSoftware\Brave-Browser\NativeMessagingHosts",
    r"Software\Mozilla\NativeMessagingHosts",
];

/// Makes sure that only one Klippo process becomes the main window: a named
/// Windows mutex that lives as long as this value. Without it, two starts at
/// the same moment (two browser downloads while Klippo is closed) both find no
/// running instance and both open the download list, and each overwrites the
/// list of the other.
pub struct InstanceLock {
    #[cfg(windows)]
    pub(crate) handle: windows_sys::Win32::Foundation::HANDLE,
}

impl InstanceLock {
    /// None when another process holds the lock.
    pub(crate) fn for_profile(dir: &Path) -> Option<Self> {
        // One lock for each data folder: a test or a portable copy with its
        // own folder does not collide with the installed program.
        use sha2::{Digest, Sha256};
        let folder = dir.to_string_lossy().to_lowercase();
        let id: String = Sha256::digest(folder.as_bytes())
            .iter()
            .take(8)
            .map(|b| format!("{:02x}", b))
            .collect();
        Self::acquire_named(&format!("Local\\Klippo-{}", id))
    }

    #[cfg(windows)]
    pub(crate) fn acquire_named(name: &str) -> Option<Self> {
        use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
        use windows_sys::Win32::System::Threading::CreateMutexW;
        let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        // SAFETY: `wide` ends with a zero, and the handle is closed one time (here or in `drop`).
        unsafe {
            let handle = CreateMutexW(std::ptr::null(), 0, wide.as_ptr());
            if !handle.is_null() && GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(handle);
                return None;
            }
            // No mutex from Windows (a null handle) must not keep the user out of the program.
            Some(Self { handle })
        }
    }

    #[cfg(not(windows))]
    pub(crate) fn acquire_named(_name: &str) -> Option<Self> {
        Some(Self {})
    }
}

#[cfg(windows)]
impl Drop for InstanceLock {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: the handle came from CreateMutexW and is closed only here.
            unsafe { windows_sys::Win32::Foundation::CloseHandle(self.handle) };
        }
    }
}
