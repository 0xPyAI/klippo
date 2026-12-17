//! Remove only this profile's native host entries and this installation's startup command.
use std::io;
use std::path::Path;

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{RegDeleteKeyValueW, RegDeleteKeyW, RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};

use crate::profile::{BROWSER_KEYS, HOST_NAME, RUN_KEY, RUN_VALUE};

fn matches_registration(value: &[u16], expected: &str) -> bool {
    String::from_utf16(value).is_ok_and(|v| v.trim_end_matches('\0').eq_ignore_ascii_case(expected))
}

fn remove_matching(key: &str, name: Option<&str>, expected: &str) -> io::Result<()> {
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<_>>();
    let key = wide(key);
    let value_name = name.map(wide);
    let name_ptr = value_name.as_ref().map_or(std::ptr::null(), |n| n.as_ptr());
    let mut value = vec![0u16; expected.encode_utf16().count() + 1];
    let mut bytes = (value.len() * size_of::<u16>()) as u32;
    // SAFETY: the strings are NUL-terminated, and the byte count matches the buffer.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name_ptr,
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            value.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    match result {
        // Longer values cannot match either. Another installation owns those entries.
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_MORE_DATA => return Ok(()),
        ERROR_SUCCESS => {}
        err => return Err(io::Error::from_raw_os_error(err as i32)),
    }
    if !matches_registration(&value, expected) {
        return Ok(());
    }
    // SAFETY: all parameters point into the live vectors above. The Run key is shared,
    // so remove only its named value. Each native messaging key belongs to this host.
    let result = unsafe {
        if name.is_some() {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name_ptr)
        } else {
            RegDeleteKeyW(HKEY_CURRENT_USER, key.as_ptr())
        }
    };
    match result {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(()),
        err => Err(io::Error::from_raw_os_error(err as i32)),
    }
}

#[test]
fn only_an_exact_registration_can_be_removed() {
    let matches = |value: &str, expected: &str| {
        let value: Vec<_> = value.encode_utf16().chain([0]).collect();
        matches_registration(&value, expected)
    };
    let startup = r#""C:\My Apps\Klippo\klippo.exe" --startup"#;
    assert!(matches(&startup.to_ascii_uppercase(), startup));
    assert!(!matches(r#""D:\Klippo\klippo.exe" --startup"#, startup));
    assert!(!matches(&format!("{startup} --other"), startup));
    let manifest = r"C:\Profile\Klippo\native-host\org.klippo.downloader.json";
    assert!(matches(manifest, manifest));
    assert!(!matches(r"D:\OtherProfile\org.klippo.downloader.json", manifest));
}

pub(crate) fn remove_owned(profile: &Path, exe: &Path) -> io::Result<()> {
    let mut result = remove_matching(
        RUN_KEY.trim_start_matches("HKCU\\"),
        Some(RUN_VALUE),
        &format!("\"{}\" --startup", exe.display()),
    );
    for key in BROWSER_KEYS {
        let suffix = if key.starts_with(r"Software\Mozilla\") {
            ".moz.json"
        } else {
            ".json"
        };
        let manifest = profile.join("native-host").join(format!("{HOST_NAME}{suffix}"));
        result = result.and(remove_matching(
            &format!(r"{key}\{HOST_NAME}"),
            None,
            &manifest.to_string_lossy(),
        ));
    }
    result
}
