//! Update checks are opt-in. Only a click in Klippo can download or launch an installer.

mod download;
pub(super) mod helpers;
mod installer;

use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eframe::egui;
use reqwest::redirect::Policy;

use crate::core::RequestOptions;
use crate::gui::state::KlippoApp;
use crate::gui::system;
use download::Package;
pub(crate) use download::Transfer;
pub(crate) use installer::PreparedInstaller;

pub const LATEST_RELEASE: &str = "https://api.github.com/repos/0xPyAI/klippo/releases/latest";
const RELEASES_PAGE: &str = "https://github.com/0xPyAI/klippo/releases";
const CURRENT: &str = env!("CARGO_PKG_VERSION");
pub const CHECK_EVERY_SECS: u64 = 7 * 24 * 3600;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateStatus {
    Checking,
    UpToDate,
    Available { version: String, page: String, installer: Option<Package> },
    Failed(String),
}

/// The numbers of a version: "v1.10.0" gives [1, 10, 0]. A suffix ("-beta") is ignored.
pub fn version_numbers(text: &str) -> Option<Vec<u64>> {
    let core = text.trim().trim_start_matches(['v', 'V']).split(['-', '+', ' ']).next()?;
    let numbers: Option<Vec<u64>> = core.split('.').map(|p| p.parse().ok()).collect();
    numbers.filter(|n| !n.is_empty())
}

/// True when `latest` is a higher version than `current` ("1.8" is the same as "1.8.0").
pub fn is_newer(latest: &str, current: &str) -> bool {
    match (version_numbers(latest), version_numbers(current)) {
        (Some(mut a), Some(mut b)) => {
            let n = a.len().max(b.len());
            a.resize(n, 0);
            b.resize(n, 0);
            a > b
        }
        _ => false,
    }
}

/// Only stable numeric tags can be used to construct an installer name or URL.
fn parse_release(json: &str) -> Result<(String, String, Option<Package>), String> {
    let data: serde_json::Value = serde_json::from_str(json).map_err(|_| "GitHub returned invalid release information.")?;
    if ["draft", "prerelease"].iter().any(|key| data.get(key).is_some_and(|v| v.as_bool() != Some(false))) {
        return Err("The release is not marked as stable.".into());
    }
    let tag = data["tag_name"].as_str().ok_or("The release has no version.")?;
    let version = tag.strip_prefix('v').unwrap_or(tag);
    if version.len() > 32 || !version.bytes().all(|c| c.is_ascii_digit() || c == b'.') || version_numbers(version).is_none() {
        return Err("The release has an invalid version.".into());
    }
    let page = format!("{RELEASES_PAGE}/tag/{tag}");
    if data["html_url"].as_str() != Some(&page) {
        return Ok((version.to_owned(), RELEASES_PAGE.to_owned(), None));
    }
    let installer = Package::from_release(&data, version);
    Ok((version.to_owned(), page, installer))
}

pub fn read_release(json: &str) -> Result<(String, String), String> {
    parse_release(json).map(|(version, page, _)| (version, page))
}

async fn release_json(url: &str, current: &str, options: &RequestOptions, product: &str) -> Result<String, String> {
    let client = options.client_with_redirects(Policy::none()).map_err(|_| "Check the network proxy settings.")?;
    let mut resp = client
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", format!("Klippo/{current}"))
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| if e.is_timeout() { "GitHub did not answer in 20 seconds.".to_owned() } else { e.without_url().to_string() })?;
    match resp.status().as_u16() {
        200 => {}
        404 => return Err(format!("No release of {product} is published yet")),
        403 | 429 => return Err("GitHub temporarily refused the check. Please try again later.".into()),
        code => return Err(format!("GitHub answered with HTTP {code}.")),
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|_| "Could not read the release information.")? {
        if bytes.len() + chunk.len() > 2 * 1024 * 1024 {
            return Err("The release information was too large.".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes).map_err(|_| "The release information was not valid text.".into())
}

/// Blocking entry point used by the background check and its loopback tests.
pub fn check(url: &str, current: &str, options: &RequestOptions) -> UpdateStatus {
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())
        .and_then(|rt| rt.block_on(release_json(url, current, options, "Klippo")))
        .and_then(|json| parse_release(&json));
    match result {
        Ok((version, page, installer)) if is_newer(&version, current) => UpdateStatus::Available { version, page, installer },
        Ok(_) => UpdateStatus::UpToDate,
        Err(e) => UpdateStatus::Failed(e),
    }
}

fn start(options: RequestOptions, ctx: egui::Context) -> std::io::Result<Receiver<UpdateStatus>> {
    let (tx, rx) = channel();
    std::thread::Builder::new().name("klippo-update-check".into()).spawn(move || {
        let _ = tx.send(check(LATEST_RELEASE, CURRENT, &options));
        ctx.request_repaint_of(egui::ViewportId::ROOT);
    })?;
    Ok(rx)
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl KlippoApp {
    pub fn check_for_update(&mut self, ctx: &egui::Context, automatic: bool) {
        if self.update_rx.is_some() || self.update_transfer.in_progress() {
            return;
        }
        self.update_auto = automatic;
        self.update_transfer = Transfer::Idle;
        if system::test_log(&format!("update check {LATEST_RELEASE}")) {
            self.update_status = Some(UpdateStatus::Failed("Test mode: Klippo does not contact GitHub".into()));
            return;
        }
        match start(self.page_request_options(LATEST_RELEASE), ctx.clone()) {
            Ok(rx) => {
                self.update_rx = Some(rx);
                self.update_status = Some(UpdateStatus::Checking);
            }
            Err(e) => self.update_status = Some(UpdateStatus::Failed(e.to_string())),
        }
    }

    pub(crate) fn download_update(&mut self, ctx: &egui::Context) {
        let Some(UpdateStatus::Available { installer: Some(package), .. }) = &self.update_status else { return };
        if self.update_transfer.in_progress() || !is_newer(&package.version, CURRENT) {
            return;
        }
        let options = self.page_request_options(&package.url());
        self.update_transfer = download::start(package.clone(), options, ctx.clone());
    }

    pub(crate) fn update_blocker(&self) -> Option<&'static str> {
        if self.downloads.iter().any(|d| d.status.is_active()) || self.any_queue_running() {
            Some("Finish or pause active downloads and stop running queues before installing.")
        } else if self.helpers.busy() {
            Some("Finish or cancel the video tool update before installing.")
        } else if self.converting() || self.preview.is_some() {
            Some("Finish the media conversion and close the video preview before installing.")
        } else if self.site_grabber.running() {
            Some("Finish or stop Site Grabber before installing.")
        } else if self.show_options_dialog || self.add.open || self.batch.open || !self.pending_adds.is_empty() {
            Some("Finish adding downloads and close Settings before installing.")
        } else {
            None
        }
    }

    pub(crate) fn install_update(&mut self) {
        if self.update_blocker().is_some() || self.install_tx.is_none() {
            return;
        }
        if system::test_log("update install") {
            return;
        }
        if self.update_transfer.approve() {
            self.pending_exit = true;
        }
    }

    /// A browser or scheduler may have started a download since the user clicked Install.
    pub(crate) fn cancel_update_exit_if_busy(&mut self) -> bool {
        if matches!(self.update_transfer, Transfer::Approved(_)) && self.update_blocker().is_some() {
            self.update_transfer.revoke();
            self.pending_exit = false;
            self.exit_requested = false;
            self.show_about_dialog = true;
            return true;
        }
        false
    }

    /// The outer GUI runner receives an installer only after an approved, normal shutdown.
    pub(crate) fn hand_off_update(&mut self) {
        let approved = std::mem::take(&mut self.update_transfer).into_approved();
        if let (Some(installer), Some(tx)) = (approved, self.install_tx.take()) {
            let _ = tx.send(installer);
        }
    }

    pub fn update_check_tick(&mut self, ctx: &egui::Context) {
        if self.frame_count == 1 {
            installer::cleanup_old_updates();
        }
        if let Some(result) = self.update_transfer.poll() {
            self.update_transfer = match result {
                Ok(file) => {
                    self.set_status("Klippo update ready. Open Help > About Klippo to install.");
                    Transfer::Ready(file)
                }
                Err(error) => Transfer::Failed(error),
            };
        }
        if self.settings.check_updates_weekly && self.update_rx.is_none() && matches!(self.update_transfer, Transfer::Idle) {
            let now = unix_now();
            if now.saturating_sub(self.settings.last_update_check) >= CHECK_EVERY_SECS {
                self.settings.last_update_check = now;
                self.save_settings_only();
                self.check_for_update(ctx, true);
            }
        }
        let Some(rx) = &self.update_rx else { return };
        let status = match rx.try_recv() {
            Ok(status) => status,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => UpdateStatus::Failed("The update check stopped. Please try again.".into()),
        };
        self.update_rx = None;
        if self.update_auto {
            if let UpdateStatus::Available { version, .. } = &status {
                self.os_notify(&format!("Klippo {version} is available"), "Choose Help > About Klippo to download it.", false);
                self.set_status(format!("Klippo {version} is available in Help > About Klippo"));
            }
        }
        self.update_status = Some(status);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn versions_compare_by_their_numbers() {
        assert_eq!(version_numbers("v1.10.0"), Some(vec![1, 10, 0]));
        assert_eq!(version_numbers("2.0.0-beta.1"), Some(vec![2, 0, 0]));
        assert_eq!(version_numbers("release"), None);
        assert!(is_newer("1.9.0", "1.8.0"));
        assert!(is_newer("v1.10.0", "1.9.9"), "10 is more than 9, not less");
        assert!(is_newer("1.8.1", "1.8"));
        assert!(!is_newer("1.8", "1.8.0"));
        assert!(!is_newer("1.8.0", "1.8.0"));
        assert!(!is_newer("1.7.9", "1.8.0"));
        assert!(!is_newer("nightly", "1.8.0"));
    }

    #[test]
    fn the_answer_gives_the_version_and_a_github_page() {
        let json = r#"{"tag_name":"v1.9.0","html_url":"https://github.com/0xPyAI/klippo/releases/tag/v1.9.0","name":"Klippo 1.9.0"}"#;
        assert_eq!(read_release(json).unwrap(), ("1.9.0".to_string(), "https://github.com/0xPyAI/klippo/releases/tag/v1.9.0".to_string()));
        let elsewhere = r#"{"tag_name":"1.9.0","html_url":"https://example.com/download.exe"}"#;
        assert_eq!(read_release(elsewhere).unwrap().1, RELEASES_PAGE, "only GitHub pages are opened");
        assert!(read_release(r#"{"message":"Not Found"}"#).is_err());
        assert!(read_release("<html>").is_err());
    }

    /// A server on this computer that answers one request with `status` and `body`.
    pub(super) fn serve_once(status: &str, body: &str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/repos/0xPyAI/klippo/releases/latest", listener.local_addr().unwrap());
        let reply = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut request = [0u8; 4096];
                let n = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..n]).to_lowercase();
                assert!(request.contains("user-agent: klippo/"), "GitHub wants a User-Agent");
                let _ = stream.write_all(reply.as_bytes());
            }
        });
        url
    }

    #[test]
    fn a_check_finds_a_new_release() {
        let body = r#"{"tag_name":"v9.9.9","html_url":"https://github.com/0xPyAI/klippo/releases/tag/v9.9.9"}"#;
        let status = check(&serve_once("200 OK", body), "1.8.0", &RequestOptions::default());
        assert_eq!(
            status,
            UpdateStatus::Available {
                version: "9.9.9".to_string(),
                page: "https://github.com/0xPyAI/klippo/releases/tag/v9.9.9".to_string(),
                installer: None
            }
        );
    }

    #[test]
    fn a_check_says_when_klippo_is_new() {
        let status =
            check(&serve_once("200 OK", r#"{"tag_name":"v1.8.0","html_url":"https://github.com/x"}"#), "1.8.0", &RequestOptions::default());
        assert_eq!(status, UpdateStatus::UpToDate);
    }

    #[test]
    fn a_check_reports_a_missing_release() {
        let status = check(&serve_once("404 Not Found", r#"{"message":"Not Found"}"#), "1.8.0", &RequestOptions::default());
        assert_eq!(status, UpdateStatus::Failed("No release of Klippo is published yet".to_string()));
    }
}
