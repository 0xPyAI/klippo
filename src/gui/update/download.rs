//! GitHub release assets. Never execute a filename or redirect supplied by a generic download.
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use eframe::egui;
use reqwest::redirect::Policy;
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;

use super::{is_newer, PreparedInstaller, CURRENT, RELEASES_PAGE};
use crate::core::RequestOptions;
use crate::gui::system;

const MAX_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    pub(super) version: String,
    pub(crate) size: u64,
    pub(super) digest: [u8; 32],
}

impl Package {
    pub(super) fn from_release(data: &serde_json::Value, version: &str) -> Option<Self> {
        if data["tag_name"] != format!("v{version}")
            || data["draft"] != false
            || data["prerelease"] != false
            || version.split('.').count() != 3
        {
            return None;
        }
        let filename = format!("Klippo-{version}-windows-x64.msi");
        let mut assets = data["assets"].as_array()?.iter().filter(|a| a["name"] == filename);
        let asset = assets.next()?;
        let size = asset["size"].as_u64()?;
        if assets.next().is_some() || asset["state"] != "uploaded" || !(1..=MAX_BYTES).contains(&size) {
            return None;
        }
        let digest = sha256_digest(asset["digest"].as_str()?)?;
        let package = Self { version: version.into(), size, digest };
        (asset["browser_download_url"] == package.url()).then_some(package)
    }

    pub(super) fn url(&self) -> String {
        let version = &self.version;
        format!("{RELEASES_PAGE}/download/v{version}/Klippo-{version}-windows-x64.msi")
    }

    fn verify(&self, bytes: &[u8]) -> Result<(), String> {
        if self.size != bytes.len() as u64 {
            return Err("The update download was incomplete. Please retry.".into());
        }
        if Sha256::digest(bytes)[..] != self.digest {
            return Err("The update failed its SHA-256 check. The download was discarded.".into());
        }
        Ok(())
    }
}

#[derive(Default)]
pub(crate) enum Transfer {
    #[default]
    Idle,
    Fetching(Download),
    Failed(String),
    Ready(PreparedInstaller),
    Approved(PreparedInstaller),
}

pub(crate) struct Download {
    received: Arc<AtomicU64>,
    result: Receiver<Result<PreparedInstaller, String>>,
    // Dropping the sender interrupts even a stalled request or a pending connection.
    _cancel: oneshot::Sender<()>,
}

impl Download {
    pub(crate) fn progress(&self) -> u64 {
        self.received.load(Ordering::Relaxed)
    }
}

impl Transfer {
    pub(crate) fn in_progress(&self) -> bool {
        matches!(self, Self::Fetching(_) | Self::Ready(_) | Self::Approved(_))
    }

    pub(super) fn approve(&mut self) -> bool {
        match std::mem::take(self) {
            Self::Ready(file) => {
                *self = Self::Approved(file);
                true
            }
            state => {
                *self = state;
                false
            }
        }
    }

    pub(super) fn revoke(&mut self) {
        *self = match std::mem::take(self) {
            Self::Approved(file) => Self::Ready(file),
            state => state,
        };
    }

    /// Closing the app with a download in progress or a ready update discards it.
    pub(super) fn into_approved(self) -> Option<PreparedInstaller> {
        match self {
            Self::Approved(file) => Some(file),
            _ => None,
        }
    }

    pub(super) fn poll(&self) -> Option<Result<PreparedInstaller, String>> {
        let Self::Fetching(job) = self else { return None };
        match job.result.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err("The download stopped. Please retry.".into())),
        }
    }
}

pub(super) fn sha256_digest(value: &str) -> Option<[u8; 32]> {
    let hex = value.strip_prefix("sha256:")?;
    if hex.len() != 64 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut digest = [0; 32];
    for (i, byte) in digest.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(digest)
}

fn trusted_redirect(url: &url::Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(url.host_str(), Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com"))
}

pub(super) fn release_client(options: &RequestOptions) -> Result<reqwest::Client, String> {
    let policy =
        Policy::custom(
            |attempt| {
                if attempt.previous().len() <= 3 && trusted_redirect(attempt.url()) {
                    attempt.follow()
                } else {
                    attempt.stop()
                }
            },
        );
    options.client_with_redirects(policy).map_err(|_| "Check the network proxy settings.".into())
}

async fn fetch(package: &Package, options: &RequestOptions, received: &AtomicU64, ctx: &egui::Context) -> Result<Vec<u8>, String> {
    let client = release_client(options)?;
    let response = client
        .get(package.url())
        .header("User-Agent", format!("Klippo/{CURRENT}"))
        .header("Accept-Encoding", "identity")
        .timeout(Duration::from_secs(300))
        .send()
        .await
        .map_err(|_| "Could not reach the update server. Check your connection and retry.")?;
    read_installer(response, package, received, ctx).await
}

async fn read_installer(
    mut response: reqwest::Response,
    package: &Package,
    received: &AtomicU64,
    ctx: &egui::Context,
) -> Result<Vec<u8>, String> {
    if response.status() != reqwest::StatusCode::OK {
        return Err(format!("Update server returned HTTP {}. Please retry later.", response.status().as_u16()));
    }
    if response.content_length().is_some_and(|length| length != package.size) {
        return Err("The installer size differs from the release. Check for updates again.".into());
    }
    // Never write a partial or unverified download to the user's disk.
    let mut bytes = Vec::with_capacity(package.size as usize);
    while let Some(chunk) = response.chunk().await.map_err(|_| "The download was interrupted. Please retry.")? {
        if chunk.len() > package.size as usize - bytes.len() {
            return Err("The installer is larger than expected. The download was discarded.".into());
        }
        bytes.extend_from_slice(&chunk);
        received.store(bytes.len() as u64, Ordering::Relaxed);
        ctx.request_repaint_of(egui::ViewportId::ROOT);
    }
    package.verify(&bytes)?;
    Ok(bytes)
}

pub(super) fn start(package: Package, options: RequestOptions, ctx: egui::Context) -> Transfer {
    if !is_newer(&package.version, CURRENT) || system::test_log(&format!("update download {}", package.url())) {
        return Transfer::Failed("Update download is unavailable in this session.".into());
    }
    let (send, result) = channel();
    let (cancel, cancelled) = oneshot::channel::<()>();
    let received = Arc::new(AtomicU64::new(0));
    let progress = Arc::clone(&received);
    let worker = std::thread::Builder::new().name("klippo-update-download".into()).spawn(move || {
        let task = async {
            tokio::select! {
                biased;
                _ = cancelled => Err("Download cancelled.".into()),
                result = fetch(&package, &options, &progress, &ctx) => PreparedInstaller::stage(&package, &result?),
            }
        };
        let response =
            tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string()).and_then(|rt| rt.block_on(task));
        let _ = send.send(response);
        ctx.request_repaint_of(egui::ViewportId::ROOT);
    });
    match worker {
        Ok(_) => Transfer::Fetching(Download { received, result, _cancel: cancel }),
        Err(e) => Transfer::Failed(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn release() -> Value {
        json!({
            "tag_name": "v9.9.9",
            "draft": false,
            "prerelease": false,
            "html_url": "https://github.com/0xPyAI/klippo/releases/tag/v9.9.9",
            "assets": [{
                "name": "Klippo-9.9.9-windows-x64.msi",
                "browser_download_url": "https://github.com/0xPyAI/klippo/releases/download/v9.9.9/Klippo-9.9.9-windows-x64.msi",
                "size": 5,
                "state": "uploaded",
                "digest": format!("sha256:{:x}", Sha256::digest(b"hello"))
            }]
        })
    }

    fn installable(data: &Value) -> bool {
        super::super::parse_release(&data.to_string()).ok().and_then(|(_, _, package)| package).is_some()
    }

    #[test]
    fn only_a_stable_release_with_one_matching_installer_can_be_downloaded() {
        let mut data = release();
        assert!(installable(&data));
        for (key, value) in [
            ("tag_name", json!("v9.9.9-beta")),
            ("tag_name", json!("v9.9.9/../malware")),
            ("html_url", json!("https://github.com/another/project/releases/tag/v9.9.9")),
            ("draft", json!(true)),
            ("prerelease", json!(true)),
            ("assets", json!([])),
        ] {
            let mut invalid = data.clone();
            invalid[key] = value;
            assert!(!installable(&invalid), "accepted invalid {key}");
        }
        for (key, value) in [
            ("name", json!("Klippo-9.9.8-windows-x64.msi")),
            ("name", json!("setup.exe")),
            ("browser_download_url", json!("https://github.com/another/project/releases/download/v9.9.9/installer.msi")),
            ("state", json!("starter")),
            ("digest", Value::Null),
            ("digest", json!("sha256:short")),
            ("digest", json!(format!("sha256:{}", "z".repeat(64)))),
            ("size", json!(MAX_BYTES + 1)),
            ("size", json!(0)),
        ] {
            let mut invalid = data.clone();
            invalid["assets"][0][key] = value;
            assert!(!installable(&invalid), "accepted invalid {key}");
        }
        let duplicate = data["assets"][0].clone();
        data["assets"].as_array_mut().unwrap().push(duplicate);
        assert!(!installable(&data));
    }

    #[test]
    fn redirects_are_limited_to_github_release_storage() {
        assert!(trusted_redirect(&url::Url::parse("https://release-assets.githubusercontent.com/path?signature=abc").unwrap()));
        for url in [
            "http://release-assets.githubusercontent.com/path",
            "https://objects.githubusercontent.com.attacker.invalid/path",
            "https://example.org@objects.githubusercontent.com/path",
            "https://release-assets.githubusercontent.com:8443/path",
            "https://127.0.0.1/path",
        ] {
            assert!(!trusted_redirect(&url::Url::parse(url).unwrap()));
        }
    }

    #[tokio::test]
    async fn download_checks_status_length_and_sha256() {
        let package = Package::from_release(&release(), "9.9.9").unwrap();
        let ctx = egui::Context::default();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        for (code, body, valid) in [
            ("200 OK", "hello", true),
            ("200 OK", "HELLO", false),
            ("200 OK", "hell", false),
            ("200 OK", "hello!", false),
            ("404 Not Found", "hello", false),
        ] {
            let url = super::super::tests::serve_once(code, body);
            let response = client.get(url).header("User-Agent", "Klippo/test").send().await.unwrap();
            let progress = AtomicU64::new(0);
            let result = read_installer(response, &package, &progress, &ctx).await;
            assert_eq!(result.is_ok(), valid);
            if valid {
                assert_eq!(progress.load(Ordering::Relaxed), 5);
                assert_eq!(result.unwrap(), b"hello");
            }
        }
    }

    #[test]
    fn cancelling_a_download_closes_its_worker_channel() {
        let (cancel, mut receiver) = oneshot::channel();
        let (_, result) = channel();
        let job = Download { received: Arc::new(AtomicU64::new(0)), result, _cancel: cancel };
        let pending = Transfer::Fetching(job);
        assert!(pending.in_progress());
        drop(pending);
        assert_eq!(receiver.try_recv(), Err(oneshot::error::TryRecvError::Closed));
    }
}
