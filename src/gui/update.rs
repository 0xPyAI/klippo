//! Help > About > "Check for Update": asks GitHub which Klippo release is the
//! newest. Klippo installs nothing itself; it shows the release page.
//!
//! The weekly check is off by default: each check shows the computer's IP
//! address to GitHub.

use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eframe::egui;

use crate::core::RequestOptions;
use crate::gui::state::KlippoApp;
use crate::gui::system;

/// GitHub's answer for the newest release (drafts and pre-releases are never "latest").
pub const LATEST_RELEASE: &str = "https://api.github.com/repos/0xPyAI/klippo/releases/latest";
/// The release list, when the answer has no page address.
const RELEASES_PAGE: &str = "https://github.com/0xPyAI/klippo/releases";
/// The weekly check runs at most once in this time.
pub const CHECK_EVERY_SECS: u64 = 7 * 24 * 3600;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateStatus {
    Checking,
    UpToDate,
    Available { version: String, page: String },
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

/// The version and the page address in GitHub's answer for a release.
pub fn read_release(json: &str) -> Result<(String, String), String> {
    let value: serde_json::Value = serde_json::from_str(json).map_err(|_| "GitHub sent an answer that Klippo cannot read".to_string())?;
    let tag = value.get("tag_name").and_then(|t| t.as_str()).ok_or("The answer from GitHub has no version")?;
    if version_numbers(tag).is_none() {
        return Err(format!("\"{tag}\" is not a version number"));
    }
    // Only a GitHub page is opened, never another address from the answer.
    let page = value.get("html_url").and_then(|u| u.as_str()).filter(|u| u.starts_with("https://github.com/")).unwrap_or(RELEASES_PAGE);
    Ok((tag.trim().trim_start_matches(['v', 'V']).to_string(), page.to_string()))
}

/// Asks `url` for the newest release and compares it with `current`. This
/// blocks for up to 20 seconds: run it on its own thread.
pub fn check(url: &str, current: &str, options: &RequestOptions) -> UpdateStatus {
    let ask = async {
        let client = options.build_client().map_err(|e| e.to_string())?;
        let resp = client
            .get(url)
            .header("Accept", "application/vnd.github+json")
            .header("User-Agent", format!("Klippo/{current}"))
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .map_err(|e| if e.is_timeout() { "GitHub did not answer in 20 seconds".to_string() } else { e.to_string() })?;
        match resp.status().as_u16() {
            200 => resp.text().await.map_err(|e| e.to_string()),
            404 => Err("No release of Klippo is published yet".to_string()),
            403 | 429 => Err("GitHub refused the question for now (too many checks); try again later".to_string()),
            code => Err(format!("GitHub answered with HTTP {code}")),
        }
    };
    let text = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt.block_on(ask),
        Err(e) => Err(e.to_string()),
    };
    match text.and_then(|t| read_release(&t)) {
        Ok((version, page)) if is_newer(&version, current) => UpdateStatus::Available { version, page },
        Ok(_) => UpdateStatus::UpToDate,
        Err(e) => UpdateStatus::Failed(e),
    }
}

/// Runs `check` on its own thread; the answer comes through the receiver.
fn start(url: String, options: RequestOptions, ctx: egui::Context) -> Receiver<UpdateStatus> {
    let (tx, rx) = channel();
    let spawned = std::thread::Builder::new().name("klippo-update-check".to_string()).spawn(move || {
        let _ = tx.send(check(&url, env!("CARGO_PKG_VERSION"), &options));
        ctx.request_repaint();
    });
    if let Err(e) = spawned {
        let (tx, rx) = channel();
        let _ = tx.send(UpdateStatus::Failed(e.to_string()));
        return rx;
    }
    rx
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl KlippoApp {
    /// Starts a check: the About dialog's button, or the weekly check.
    pub fn check_for_update(&mut self, ctx: &egui::Context, automatic: bool) {
        if self.update_rx.is_some() {
            return; // a check is running
        }
        self.update_auto = automatic;
        if system::test_log(&format!("update check {LATEST_RELEASE}")) {
            self.update_status = Some(UpdateStatus::Failed("Test mode: Klippo does not contact GitHub".to_string()));
            return;
        }
        let options = self.page_request_options(LATEST_RELEASE);
        self.update_rx = Some(start(LATEST_RELEASE.to_string(), options, ctx.clone()));
        self.update_status = Some(UpdateStatus::Checking);
    }

    /// Each frame: starts the weekly check when it is due, and takes the answer of a check.
    pub fn update_check_tick(&mut self, ctx: &egui::Context) {
        if self.settings.check_updates_weekly && self.update_rx.is_none() {
            let now = unix_now();
            if now.saturating_sub(self.settings.last_update_check) >= CHECK_EVERY_SECS {
                self.settings.last_update_check = now;
                self.save_settings_only();
                self.check_for_update(ctx, true);
            }
        }
        let Some(rx) = &self.update_rx else { return };
        let Ok(status) = rx.try_recv() else { return };
        self.update_rx = None;
        if self.update_auto {
            if let UpdateStatus::Available { version, .. } = &status {
                let body = "Open Help > About Klippo to get it.";
                self.os_notify(&format!("Klippo {version} is available"), body, false);
                self.set_status(format!("Klippo {version} is available: Help > About Klippo"));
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
    fn serve_once(status: &str, body: &str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/repos/0xPyAI/klippo/releases/latest", listener.local_addr().unwrap());
        let reply = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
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
        assert_eq!(status, UpdateStatus::Available { version: "9.9.9".to_string(), page: "https://github.com/0xPyAI/klippo/releases/tag/v9.9.9".to_string() });
    }

    #[test]
    fn a_check_says_when_klippo_is_new() {
        let status = check(&serve_once("200 OK", r#"{"tag_name":"v1.8.0","html_url":"https://github.com/x"}"#), "1.8.0", &RequestOptions::default());
        assert_eq!(status, UpdateStatus::UpToDate);
    }

    #[test]
    fn a_check_reports_a_missing_release() {
        let status = check(&serve_once("404 Not Found", r#"{"message":"Not Found"}"#), "1.8.0", &RequestOptions::default());
        assert_eq!(status, UpdateStatus::Failed("No release of Klippo is published yet".to_string()));
    }
}
