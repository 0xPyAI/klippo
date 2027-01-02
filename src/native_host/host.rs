//! Chrome / Edge / Firefox native messaging host and its registration.
//!
//! The browser starts `klippo.exe` with the extension origin as an argument
//! and talks over stdin/stdout with 32-bit length-prefixed JSON messages.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::core::youtube::YoutubeSpec;
use crate::gui::ipc::{deliver_or_launch, IpcMessage};
use crate::gui::state::{app_data_dir, load_settings};

pub use crate::profile::HOST_NAME;
use crate::profile::BROWSER_KEYS;
/// ID of the extension in the `extension/chromium` folder (fixed by its manifest key).
pub const BUNDLED_EXTENSION_ID: &str = "hkfpllhmbmikkeobmbnggbjloggpibef";
pub const FIREFOX_EXTENSION_ID: &str = "klippo@klippo.local";

pub fn extension_build() -> u32 {
    env!("KLIPPO_EXTENSION_BUILD").parse().expect("validated by build.rs")
}
/// The IDs that the Chrome Web Store and Edge Add-ons give the extension.
/// Add each one after its first upload (extension/STORE.md): the host
/// manifest then allows it next to the bundled ID. (Firefox keeps
/// FIREFOX_EXTENSION_ID in every store.)
pub const STORE_EXTENSION_IDS: &[&str] = &[];

/// The native messaging host name.
fn host_names() -> impl Iterator<Item = &'static str> {
    std::iter::once(HOST_NAME)
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct ExtensionRequest {
    pub media: crate::core::video::Media,
    pub browser_info: Option<crate::gui::ipc::BrowserInfo>,
    pub browser_activity: Option<crate::gui::ipc::BrowserActivity>,
    pub site_edit: Option<crate::core::video::presets::SiteEdit>,
    pub private: bool,
    pub action: Option<String>,
    pub url: String,
    pub cookies: Option<String>,
    pub referer: Option<String>,
    pub user_agent: Option<String>,
    #[serde(alias = "filename")]
    pub suggested_filename: Option<String>,
    pub file_size: Option<u64>,
    pub mime: Option<String>,
    /// Sent by "Download with Klippo" and the video button: skip the file-type filter.
    pub force: bool,
    /// "hls" when the video button sends a playlist, "youtube" with `youtube`.
    pub media_type: Option<String>,
    /// YouTube stream session recorded from the web player.
    pub youtube: Option<YoutubeSpec>,
    /// Separate audio of the video (HLS audio playlist or DASH-style audio file).
    pub audio_url: Option<String>,
    /// "batch": the links of a page ("Download all links").
    pub urls: Vec<String>,
    /// The browser's own proxy (scheme://host:port), tried after download errors.
    pub browser_proxy: Option<String>,
    /// A download that a form started: the POST body (base64) and its Content-Type.
    pub post_data: Option<String>,
    pub post_type: Option<String>,
    /// "adopt": the completed file saved by the browser.
    pub path: Option<String>,
    /// The master playlist of an HLS quality (its audio languages and subtitles).
    pub master_url: Option<String>,
    /// DRM metadata from the page's player or manifest.
    pub drm: Option<crate::core::drm::DrmInfo>,
}

#[derive(Debug, Serialize)]
pub struct ExtensionResponse {
    pub status: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extension_build: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub imported: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site_presets: Option<std::collections::BTreeMap<String, crate::core::video::presets::SitePreset>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_types: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exceptions: Option<String>,
    /// Special keys and context menu items for the extension.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keys: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub menu: Option<serde_json::Value>,
    /// The download panels (web players, selected links).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub panel: Option<serde_json::Value>,
    /// Whether to take files that a page fetches itself (off by default; a web
    /// app such as webmail also fetches files it does not mean to download).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture_fetched: Option<bool>,
    /// Whether the extension sends clicked magnet links to Klippo.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub magnet: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_quality: Option<crate::core::video::Quality>,
    /// The background script uses this order to estimate the selected audio.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_languages: Option<Vec<String>>,
    /// Whether Klippo has content keys or a Widevine device for protected streams.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drm: Option<bool>,
}

impl ExtensionResponse {
    fn new(status: &str, message: impl Into<String>) -> Self {
        Self {
            status: status.to_string(), message: message.into(), file_types: None, exceptions: None,
            keys: None, menu: None, panel: None, capture_fetched: None, magnet: None,
            video_quality: None, audio_languages: None, drm: None, extension_build: None, imported: None, site_presets: None,
        }
    }
}

/// True when the browser launched us as a native messaging host.
pub fn is_native_host_invocation(args: &[String]) -> bool {
    args.iter().skip(1).any(|a| {
        a == "native-host"
            || a.starts_with("chrome-extension://")
            || a.starts_with("--parent-window")
            || host_names().any(|name| a.ends_with(&format!("{}.json", name)) || a.ends_with(&format!("{}.moz.json", name)))
            || a == FIREFOX_EXTENSION_ID
    })
}

fn read_message(stdin: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut len_bytes = [0u8; 4];
    match stdin.read_exact(&mut len_bytes) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let msg_len = u32::from_ne_bytes(len_bytes) as usize;
    if msg_len > 64 * 1024 * 1024 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "message too large"));
    }
    let mut buffer = vec![0u8; msg_len];
    stdin.read_exact(&mut buffer)?;
    Ok(Some(buffer))
}

fn write_message(stdout: &mut impl Write, resp: &ExtensionResponse) -> io::Result<()> {
    let json = serde_json::to_vec(resp)?;
    stdout.write_all(&(json.len() as u32).to_ne_bytes())?;
    stdout.write_all(&json)?;
    stdout.flush()
}

/// Handles one request from the extension.
pub fn handle_request(req: ExtensionRequest) -> ExtensionResponse {
    if req.action.as_deref() == Some("ping") {
        return ExtensionResponse {
            extension_build: Some(extension_build()),
            ..ExtensionResponse::new("ok", format!("Klippo {}", env!("CARGO_PKG_VERSION")))
        };
    }
    if req.action.as_deref() == Some("browser-progress") {
        let idle = req.browser_activity.as_ref().is_some_and(|report| report.files.is_empty());
        if let Some(mut report) = req.browser_activity {
            report.files.truncate(64);
            for file in &mut report.files {
                file.filename = if file.private { String::new() } else { crate::core::video::clean_text(&file.filename, 128) };
            }
            crate::gui::ipc::notify_browser_activity(report);
        }
        return ExtensionResponse::new("ok", if idle { "idle" } else { "progress" });
    }
    if req.action.as_deref() == Some("site-preset") {
        let Some(edit) = req.site_edit.filter(|edit| !req.private && edit.valid()) else {
            return ExtensionResponse::new("error", "Check the site and audio languages.");
        };
        let change = IpcMessage { from_browser: true, site_edit: Some(edit), ..Default::default() };
        return if deliver_or_launch(&change) {
            ExtensionResponse::new("ok", "Preset saved")
        } else {
            ExtensionResponse::new("error", "Could not save. Close Klippo settings and check the desktop version.")
        };
    }
    let action = req.action.as_deref().unwrap_or("download");
    // Older extensions cancel the browser transfer on "ok". Leave it in the
    // browser instead, while still accepting check-capture and adopt messages.
    if action == "download" && crate::core::http::flaticon_icon(&req.url).is_some() {
        return ExtensionResponse::new("ignored", crate::core::http::FLATICON_HELP);
    }
    let settings = load_settings();
    match action {
        "config" => ExtensionResponse {
            extension_build: Some(extension_build()),
            file_types: Some(settings.file_types_extensions.clone()),
            exceptions: Some(settings.exceptions_servers.clone()),
            keys: Some(serde_json::json!({
                "prevent": { "enabled": settings.keys_prevent_enabled, "alt": settings.keys_prevent[0], "shift": settings.keys_prevent[1], "ctrl": settings.keys_prevent[2] },
                "force": { "enabled": settings.keys_force_enabled, "alt": settings.keys_force[0], "shift": settings.keys_force[1], "ctrl": settings.keys_force[2], "ins": settings.keys_force[3] },
                "check_click": settings.keys_check_click,
                "skip_web": settings.keys_skip_web,
            })),
            menu: Some(serde_json::json!({
                "download": settings.browser_menu[0],
                "last_video": settings.browser_menu[1],
                "videos": settings.browser_menu[2],
                "all_links": settings.browser_menu[3],
            })),
            panel: Some(settings.panel.to_json()),
            capture_fetched: Some(settings.capture_fetched_files),
            magnet: Some(settings.torrent_capture_magnets),
            video_quality: Some(settings.video.quality),
            audio_languages: Some(settings.audio_langs()),
            site_presets: Some(settings.video.sites.clone()),
            drm: Some(crate::core::drm::credentials_available(&settings.video, &app_data_dir())),
            ..ExtensionResponse::new("ok", "config")
        },
        "batch" => {
            let urls: Vec<String> = req.urls.iter().map(|u| u.trim().to_string()).filter(|u| u.starts_with("http://") || u.starts_with("https://") || u.starts_with("ftp://")).collect();
            if urls.is_empty() {
                return ExtensionResponse::new("ignored", "no links");
            }
            let msg = IpcMessage { batch_urls: urls, from_browser: true, private: req.private, ..Default::default() };
            if deliver_or_launch(&msg) {
                ExtensionResponse::new("ok", "Links handed to Klippo")
            } else {
                ExtensionResponse::new("error", "Klippo could not be started")
            }
        }
        "download" => {
            let youtube = req.youtube.filter(|y| !y.sabr_url.is_empty() && !y.template.is_empty());
            let mut url = req.url.trim().to_string();
            if let Some(ref y) = youtube {
                if url.is_empty() {
                    url = y.watch_url();
                }
            }
            let magnet = crate::core::torrent::is_magnet(&url);
            if !(url.starts_with("http://") || url.starts_with("https://") || magnet) {
                return ExtensionResponse::new("ignored", "unsupported address");
            }
            // A magnet link has no file type: only the exceptions for its page count.
            let captured = if magnet {
                settings.torrent_capture_magnets && !req.referer.as_deref().is_some_and(|r| settings.is_exception(r))
            } else {
                settings.should_capture(&url, req.suggested_filename.as_deref(), req.mime.as_deref())
            };
            if !req.force && !captured {
                return ExtensionResponse::new("ignored", "file type or site is not captured");
            }
            let mut media = req.media;
            media.live &= req.media_type.as_deref() == Some("hls");
            // A page may suggest chapter boundaries, never choose output files.
            for chapter in &mut media.chapters {
                chapter.selected = false;
            }
            media.normalize();
            let msg = IpcMessage {
                media,
                url,
                filename: req.suggested_filename.filter(|f| !f.trim().is_empty()),
                referer: req.referer.filter(|r| !r.is_empty()),
                cookies: req.cookies.filter(|c| !c.is_empty()),
                private: req.private,
                user_agent: req.user_agent,
                from_browser: true,
                browser_size: req.file_size.filter(|&n| n > 0),
                hls: req.media_type.as_deref() == Some("hls"),
                youtube,
                audio_url: req.audio_url.filter(|a| a.starts_with("http://") || a.starts_with("https://")),
                browser_proxy: req.browser_proxy.filter(|p| ["http://", "https://", "socks5://", "socks5h://", "socks4://"].iter().any(|s| p.starts_with(s))),
                post_data: req.post_data.filter(|d| !d.is_empty()),
                post_type: req.post_type,
                master_url: req.master_url.filter(|m| m.starts_with("http://") || m.starts_with("https://")),
                drm: req.drm.as_ref().and_then(crate::core::drm::sanitize),
                ..Default::default()
            };
            if deliver_or_launch(&msg) {
                ExtensionResponse::new("ok", "Download handed to Klippo")
            } else {
                ExtensionResponse::new("error", "Klippo could not be started")
            }
        }
        "check-capture" | "adopt" => {
            let url = req.url.trim().to_string();
            // A data: address names no site: the page's address counts for the exceptions.
            let site = if url.starts_with("data:") { req.referer.clone().unwrap_or_default() } else { url.clone() };
            if !req.force && !settings.should_capture(&site, req.suggested_filename.as_deref(), req.mime.as_deref()) {
                return ExtensionResponse::new("ignored", "file type or site is not captured");
            }
            if req.action.as_deref() == Some("check-capture") {
                return ExtensionResponse::new("ok", "capture enabled");
            }
            let Some(path) = req.path.filter(|p| std::path::Path::new(p).is_file()) else {
                return ExtensionResponse::new("error", "the browser's file is not there");
            };
            if crate::core::http::saved_webpage(Path::new(&path)).unwrap_or(false) {
                return ExtensionResponse::new("webpage", crate::core::http::WEBPAGE_HELP);
            }
            let msg = IpcMessage {
                url,
                filename: req.suggested_filename.filter(|f| !f.trim().is_empty()),
                referer: req.referer.filter(|r| !r.is_empty()),
                from_browser: true,
                adopt_path: Some(path),
                adopt_size: req.file_size,
                private: req.private,
                ..Default::default()
            };
            if deliver_or_launch(&msg) {
                ExtensionResponse { imported: Some(true), ..ExtensionResponse::new("ok", "File imported into Klippo") }
            } else {
                ExtensionResponse::new("error", "Import not confirmed. Check Klippo and the browser's downloads.")
            }
        }
        other => ExtensionResponse::new("error", format!("unknown action {}", other)),
    }
}

/// Keeps the browser's pipes out of processes we start (the GUI), so the
/// browser sees the pipes close when this host exits.
fn make_stdio_private() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
        use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
        for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            let handle = GetStdHandle(which);
            if !handle.is_null() {
                SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}

pub fn run_native_host() -> io::Result<()> {
    make_stdio_private();
    let browser = std::env::args().skip(1).any(|arg| arg.starts_with("chrome-extension://") || arg == FIREFOX_EXTENSION_ID);
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();

    while let Some(buffer) = read_message(&mut stdin)? {
        let resp = match serde_json::from_slice::<ExtensionRequest>(&buffer) {
            Ok(req) => {
                if browser && (req.action.as_deref() == Some("ping") || (req.action.as_deref() == Some("config") && req.browser_info.is_some())) {
                    crate::gui::ipc::notify_browser_ping(req.browser_info.clone());
                }
                handle_request(req)
            }
            Err(e) => ExtensionResponse::new("error", format!("bad request: {}", e)),
        };
        write_message(&mut stdout, &resp)?;
    }
    Ok(())
}

/// Which browser families to register the host for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BrowserTargets {
    /// Chrome, and Chromium-based browsers that read Chrome's registry key (Opera, Vivaldi).
    pub chromium: bool,
    pub edge: bool,
    pub brave: bool,
    pub firefox: bool,
}

impl BrowserTargets {
    pub fn all() -> Self {
        Self { chromium: true, edge: true, brave: true, firefox: true }
    }

    fn keys(self) -> impl Iterator<Item = (&'static str, &'static str, bool)> {
        [
            (self.chromium, BROWSER_KEYS[0], "Chrome", false),
            (self.chromium, BROWSER_KEYS[1], "Chromium", false),
            (self.edge, BROWSER_KEYS[2], "Edge", false),
            (self.brave, BROWSER_KEYS[3], "Brave", false),
            (self.firefox, BROWSER_KEYS[4], "Firefox", true),
        ]
        .into_iter()
        .filter_map(|(selected, key, label, firefox)| selected.then_some((key, label, firefox)))
    }
}

fn chrome_origins(extension_ids: &[String]) -> Vec<String> {
    let mut ids: Vec<String> = extension_ids
        .iter()
        .map(|s| s.trim().trim_start_matches("chrome-extension://").trim_end_matches('/').to_string())
        .filter(|s| s.len() == 32 && s.chars().all(|c| ('a'..='p').contains(&c)))
        .collect();
    for known in std::iter::once(BUNDLED_EXTENSION_ID).chain(STORE_EXTENSION_IDS.iter().copied()) {
        if !ids.iter().any(|i| i == known) {
            ids.push(known.to_string());
        }
    }
    ids.iter().map(|id| format!("chrome-extension://{}/", id)).collect()
}

/// Windows registration and a successful connection from the extension are separate checks.
#[derive(Default, Debug)]
pub struct Registration {
    pub ready: Vec<&'static str>,
    pub missing: Vec<&'static str>,
}

fn valid_manifest(path: &Path, exe: &Path, allowed: &str, expected: &[String]) -> bool {
    let Ok(file) = std::fs::read(path) else { return false };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&file) else { return false };
    value["name"] == HOST_NAME
        && value["type"] == "stdio"
        && value["path"].as_str().is_some_and(|p| p.eq_ignore_ascii_case(&exe.to_string_lossy()))
        && value[allowed].as_array().is_some_and(|entries| expected.iter().all(|id| entries.iter().any(|item| item == id)))
}

#[cfg(windows)]
fn registry_matches(key: &str, manifest: &Path) -> bool {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
    let key: Vec<u16> = format!(r"{key}\{HOST_NAME}").encode_utf16().chain([0]).collect();
    let expected = manifest.to_string_lossy();
    let mut value = vec![0u16; expected.encode_utf16().count() + 1];
    let mut bytes = (value.len() * size_of::<u16>()) as u32;
    // SAFETY: the key is NUL-terminated, a null name selects the default value,
    // and bytes is the capacity of the writable UTF-16 buffer in bytes.
    let result = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), std::ptr::null(), RRF_RT_REG_SZ, std::ptr::null_mut(), value.as_mut_ptr().cast(), &mut bytes)
    };
    result == 0 && String::from_utf16_lossy(&value).trim_end_matches('\0').eq_ignore_ascii_case(&expected)
}

#[cfg(not(windows))]
fn registry_matches(_: &str, _: &Path) -> bool {
    false
}

fn inspect_registration(
    dir: &Path, exe: &Path, ids: &[String], targets: BrowserTargets, registered: impl Fn(&str, &Path) -> bool,
) -> Registration {
    let chrome = dir.join(format!("{HOST_NAME}.json"));
    let moz = dir.join(format!("{HOST_NAME}.moz.json"));
    let chrome_ok = valid_manifest(&chrome, exe, "allowed_origins", &chrome_origins(ids));
    let moz_ok = valid_manifest(&moz, exe, "allowed_extensions", &[FIREFOX_EXTENSION_ID.to_owned()]);
    let mut result = Registration::default();
    for (key, browser, firefox) in targets.keys() {
        let (manifest, valid) = if firefox { (&moz, moz_ok) } else { (&chrome, chrome_ok) };
        if valid && registered(key, manifest) {
            result.ready.push(browser);
        } else {
            result.missing.push(browser);
        }
    }
    result
}

pub fn registration(extension_ids: &[String], targets: BrowserTargets) -> Registration {
    let Ok(exe) = std::env::current_exe() else {
        return Registration { ready: vec![], missing: targets.keys().map(|(_, label, _)| label).collect() };
    };
    inspect_registration(&host_dir(), &exe, extension_ids, targets, registry_matches)
}

fn host_dir() -> PathBuf {
    app_data_dir().join("native-host")
}

fn reg(args: &[&str]) -> bool {
    let mut cmd = Command::new("reg");
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd.output().map(|o| o.status.success()).unwrap_or(false)
}

/// Writes the host manifests and registry keys. Returns a short report.
pub fn register_native_host_for(extension_ids: &[String], targets: BrowserTargets) -> io::Result<String> {
    if targets.keys().next().is_none() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Select at least one browser."));
    }
    let current_exe = std::env::current_exe()?;
    let dir = host_dir();
    std::fs::create_dir_all(&dir)?;

    let origins = chrome_origins(extension_ids);
    let firefox_ids: Vec<&str> = vec![FIREFOX_EXTENSION_ID];

    let mut ok = Vec::new();
    let mut failed = Vec::new();
    for name in host_names() {
        let chrome_manifest = dir.join(format!("{}.json", name));
        let manifest = serde_json::json!({
            "name": name,
            "description": "Klippo download manager integration",
            "path": current_exe.to_string_lossy(),
            "type": "stdio",
            "allowed_origins": origins,
        });
        std::fs::write(&chrome_manifest, serde_json::to_string_pretty(&manifest)?)?;

        let moz_manifest = dir.join(format!("{}.moz.json", name));
        let manifest = serde_json::json!({
            "name": name,
            "description": "Klippo download manager integration",
            "path": current_exe.to_string_lossy(),
            "type": "stdio",
            "allowed_extensions": firefox_ids,
        });
        std::fs::write(&moz_manifest, serde_json::to_string_pretty(&manifest)?)?;

        for (key, browser, firefox) in targets.keys() {
            let manifest = if firefox { &moz_manifest } else { &chrome_manifest };
            let full = format!("HKCU\\{}\\{}", key, name);
            let value = manifest.to_string_lossy().to_string();
            let done = reg(&["add", &full, "/ve", "/t", "REG_SZ", "/d", &value, "/f"]);
            // The report names each browser once, for the new name.
            if name == HOST_NAME {
                if done {
                    ok.push(browser);
                } else {
                    failed.push(browser);
                }
            }
        }
    }

    if !failed.is_empty() {
        return Err(io::Error::other(format!("Could not register {}", failed.join(", "))));
    }
    Ok(format!("Registered for {}", ok.join(", ")))
}

/// True if at least one browser can find this program's host manifest.
pub fn is_registered() -> bool {
    !registration(&[], BrowserTargets::all()).ready.is_empty()
}

/// CLI `install-host`: every browser, with the IDs saved in the settings.
pub fn register_native_host() -> io::Result<()> {
    let settings = load_settings();
    let report = register_native_host_for(&settings.extension_ids, BrowserTargets::all())?;
    println!("{}", report);
    println!("Manifests: {}", host_dir().display());
    if let Some(dir) = extension_dir() {
        println!("Load the extension from: {}", dir.join("chromium").display());
    }
    Ok(())
}

pub fn unregister_native_host() -> io::Result<()> {
    for key in BROWSER_KEYS {
        for name in host_names() {
            let full = format!("HKCU\\{}\\{}", key, name);
            if reg(&["delete", &full, "/f"]) {
                println!("Removed {}", full);
            }
        }
    }
    let _ = std::fs::remove_dir_all(host_dir());
    Ok(())
}

/// The `extension` folder shipped next to the program (or in the source tree).
pub fn extension_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.ancestors()
        .skip(1)
        .take(4)
        .map(|dir| dir.join("extension"))
        .find(|dir| dir.join("chromium").join("manifest.json").exists())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brave_needs_its_own_registry_key_and_a_matching_manifest() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let exe = dir.join("klippo.exe");
        let file = dir.join(format!("{HOST_NAME}.json"));
        let targets = BrowserTargets { brave: true, ..Default::default() };
        let check = |key: &str, path: &Path| key == BROWSER_KEYS[3] && path == file;
        let status = || inspect_registration(dir, &exe, &[], targets, check);
        assert_eq!(status().missing, ["Brave"]);
        let mut manifest = serde_json::json!({
            "name": HOST_NAME,
            "type": "stdio",
            "path": exe,
            "allowed_origins": chrome_origins(&[]),
        });
        let write = |m: &serde_json::Value| std::fs::write(&file, m.to_string()).unwrap();
        write(&manifest);
        assert_eq!(status().ready, ["Brave"]);
        assert_eq!(inspect_registration(dir, &exe, &[], targets, |_, _| false).missing, ["Brave"]);
        let all = inspect_registration(dir, &exe, &[], BrowserTargets::all(), check);
        assert_eq!(all.ready, ["Brave"]);
        assert_eq!(all.missing, ["Chrome", "Chromium", "Edge", "Firefox"]);
        let extra_id = "a".repeat(32);
        assert_eq!(inspect_registration(dir, &exe, &[extra_id], targets, check).missing, ["Brave"]);
        manifest["path"] = "old-copy.exe".into();
        write(&manifest);
        assert_eq!(status().missing, ["Brave"]);
        manifest["path"] = serde_json::json!(exe);
        manifest["allowed_origins"] = serde_json::json!([]);
        write(&manifest);
        assert_eq!(status().missing, ["Brave"]);
        std::fs::write(&file, "malformed").unwrap();
        assert_eq!(status().missing, ["Brave"]);
    }

    #[test]
    fn firefox_checks_its_own_manifest_and_extension_id() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let exe = dir.join("klippo.exe");
        let file = dir.join(format!("{HOST_NAME}.moz.json"));
        let targets = BrowserTargets { firefox: true, ..Default::default() };
        let status = || inspect_registration(dir, &exe, &[], targets, |key, path| key == BROWSER_KEYS[4] && path == file);
        for id in ["other", FIREFOX_EXTENSION_ID] {
            let manifest = serde_json::json!({
                "name": HOST_NAME, "type": "stdio", "path": exe, "allowed_extensions": [id],
            });
            std::fs::write(&file, manifest.to_string()).unwrap();
            assert_eq!(status().ready == ["Firefox"], id == FIREFOX_EXTENSION_ID);
        }
    }

    #[test]
    fn old_extensions_must_not_cancel_flaticon_downloads() {
        for action in [None, Some("download".into())] {
            let response = handle_request(ExtensionRequest {
                action, url: "https://www.flaticon.com/download/icon/12345678".into(), force: true, ..Default::default()
            });
            assert_eq!(response.status, "ignored");
            assert_eq!(response.message, crate::core::http::FLATICON_HELP);
        }
    }

    #[test]
    fn detects_browser_launch_arguments() {
        let chrome = vec!["klippo.exe".to_string(), format!("chrome-extension://{}/", BUNDLED_EXTENSION_ID), "--parent-window=0".to_string()];
        assert!(is_native_host_invocation(&chrome));
        let firefox = vec!["klippo.exe".to_string(), "C:\\x\\org.klippo.downloader.moz.json".to_string(), FIREFOX_EXTENSION_ID.to_string()];
        assert!(is_native_host_invocation(&firefox));
        let normal = vec!["klippo.exe".to_string(), "/d".to_string(), "https://a.com/x.zip".to_string()];
        assert!(!is_native_host_invocation(&normal));
    }

    #[test]
    fn video_button_request_fields() {
        let req: ExtensionRequest = serde_json::from_str(
            r#"{"action":"download","force":true,"url":"https://cdn.example/v/master","filename":"Talk","media_type":"hls","file_size":null}"#,
        )
        .unwrap();
        assert!(req.force);
        assert_eq!(req.media_type.as_deref(), Some("hls"));
        assert_eq!(req.suggested_filename.as_deref(), Some("Talk"));
    }

    #[test]
    fn language_estimates_survive_the_browser_message_and_queue_round_trip() {
        let req: ExtensionRequest = serde_json::from_str(r#"{
            "action":"download","media_type":"youtube","media":{"estimate":13000000},
            "youtube":{
                "video":{"itag":248,"mime":"video/webm","size":10000000},
                "audio":{"itag":251,"xtags":"pt","size":3000000},
                "audio_tracks":[
                    {"lang":"en","m4a":{"itag":140,"size":1000000},"download_estimate":null},
                    {"lang":"pt","opus":{"itag":251,"xtags":"pt","size":3000000},"download_estimate":13000000},
                    {"lang":"es","opus":{"itag":251,"xtags":"es","size":null},"download_estimate":12000000}
                ]
            }
        }"#).unwrap();
        let mut spec = req.youtube.unwrap();
        assert_eq!(spec.estimated_size(), req.media.estimate);
        assert!(!spec.use_audio_track(0), "AAC alone does not fit the WebM video");
        assert!(spec.use_audio_track(2));
        let saved = serde_json::to_vec(&spec).unwrap();
        let queued: YoutubeSpec = serde_json::from_slice(&saved).unwrap();
        assert_eq!(queued.audio_track_index(), Some(2));
        assert_eq!(queued.estimated_size(), Some(12_000_000));
        assert_eq!(queued.total_size(), None);
    }

    #[test]
    fn message_framing_round_trip() {
        let resp = ExtensionResponse::new("ok", "hi");
        let mut buf = Vec::new();
        write_message(&mut buf, &resp).unwrap();
        let mut cursor = std::io::Cursor::new(buf);
        let body = read_message(&mut cursor).unwrap().unwrap();
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["status"], "ok");
        assert!(read_message(&mut cursor).unwrap().is_none());
    }
}
