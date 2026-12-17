//! Per-user MSI checks and the optional cleanup after a successful uninstall.
#![cfg(windows)]

mod files;
#[path = "../../src/profile.rs"]
mod profile;
mod registry;
#[cfg(test)]
mod tests;

use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::ptr::null_mut;
use windows_sys::core::w;
use windows_sys::Win32::Foundation::{ERROR_INSTALL_FAILURE, ERROR_SUCCESS};
use windows_sys::Win32::Globalization::lstrlenW;
use windows_sys::Win32::System::ApplicationInstallationAndServicing::{
    MsiEvaluateConditionW, MsiGetPropertyW, MsiSetPropertyW, MSICONDITION_TRUE, MSIHANDLE,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::UI::Shell::{FOLDERID_RoamingAppData, SHGetKnownFolderPath, KF_FLAG_DONT_VERIFY};

use profile::InstanceLock;

fn profile_dir() -> io::Result<PathBuf> {
    // Resolve the current user's known folder, never an installer argument, a download
    // destination, a value read from settings, or the current working directory.
    let mut path = null_mut();
    // SAFETY: the Shell allocates a terminated string for this call. Copy it before freeing it.
    unsafe {
        let result = SHGetKnownFolderPath(&FOLDERID_RoamingAppData, KF_FLAG_DONT_VERIFY as u32, null_mut(), &mut path);
        if result < 0 || path.is_null() {
            CoTaskMemFree(path.cast());
            return Err(io::Error::other("Cannot locate roaming app data"));
        }
        let directory = OsString::from_wide(std::slice::from_raw_parts(path, lstrlenW(path) as usize));
        CoTaskMemFree(path.cast());
        Ok(PathBuf::from(directory).join("Klippo"))
    }
}

fn open_profile() -> io::Result<(PathBuf, InstanceLock)> {
    let dir = profile_dir()?;
    files::check_root(&dir)?;
    let lock = InstanceLock::for_profile(&dir)
        .filter(|lock| !lock.handle.is_null())
        .ok_or_else(|| io::Error::other("Klippo is running"))?;
    Ok((dir, lock))
}

fn install_dir(session: MSIHANDLE) -> io::Result<PathBuf> {
    let mut buffer = vec![0u16; 32768];
    let mut size = buffer.len() as u32;
    // SAFETY: MSI is given the buffer capacity including the terminator.
    let result = unsafe { MsiGetPropertyW(session, w!("INSTALLFOLDER"), buffer.as_mut_ptr(), &mut size) };
    if result != ERROR_SUCCESS || size == 0 {
        return Err(io::Error::other("Cannot identify this installation"));
    }
    Ok(PathBuf::from(OsString::from_wide(&buffer[..size as usize])))
}

// Never unwind into Windows Installer.
fn set_flag(session: MSIHANDLE, key: windows_sys::core::PCWSTR, set: bool) -> u32 {
    // SAFETY: these two terminated strings remain live until MsiSetPropertyW returns.
    unsafe { MsiSetPropertyW(session, key, if set { w!("1") } else { w!("") }) }
}

/// Check the same per-user mutex as the running GUI, even when its window is hidden.
/// No profile files are read. If the mutex is unavailable, MSI still checks files in use.
#[no_mangle]
pub extern "system" fn CheckRunning(session: MSIHANDLE) -> u32 {
    let running = std::panic::catch_unwind(|| {
        profile_dir().is_ok_and(|dir| InstanceLock::for_profile(&dir).is_none())
    });
    set_flag(session, w!("KlippoRunning"), matches!(running, Ok(true)))
}

/// Block a destructive removal while Klippo could still write its history back.
#[no_mangle]
pub extern "system" fn CheckProfile(session: MSIHANDLE) -> u32 {
    let ready = matches!(std::panic::catch_unwind(open_profile), Ok(Ok(_)));
    set_flag(session, w!("KlippoProfileReady"), ready)
}

/// Only called from the full UI after ExecuteAction returned successfully.
#[no_mangle]
pub extern "system" fn ClearProfile(session: MSIHANDLE) -> u32 {
    // The private consent property is set only by the Uninstall button.
    let consent = w!("KlippoCleanupApproved = 1 AND KlippoDeleteData = 1 AND KlippoProfileReady = 1 AND UILevel = 5 AND REMOVE ~= \"ALL\" AND NOT (UPGRADINGPRODUCTCODE OR REINSTALL OR RESUME OR PATCH)");
    // SAFETY: Windows Installer supplies the session and the condition is a static string.
    if unsafe { MsiEvaluateConditionW(session, consent) } != MSICONDITION_TRUE {
        return ERROR_INSTALL_FAILURE;
    }
    let result = std::panic::catch_unwind(|| {
        let (dir, _lock) = open_profile()?;
        let exe = install_dir(session)?.join("klippo.exe");
        let registration = registry::remove_owned(&dir, &exe);
        files::clear(&dir)?;
        registration
    });
    set_flag(session, w!("KlippoCleanupFailed"), !matches!(result, Ok(Ok(()))))
}
