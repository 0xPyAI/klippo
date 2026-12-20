//! Fetch a fixed project and asset, stream it to an anonymous temporary file,
//! then verify the entire package before opening the archive or writing a tool.
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::core::{video::tools::managed::Tool, RequestOptions};
use crate::gui::update::{download, release_json, CURRENT};

const MAX_PROGRAM: u64 = 384 * 1024 * 1024;
const INVALID: &str = "The publisher did not provide a matching stable Windows package and SHA-256 checksum.";
const DAMAGED: &str = "The package is incomplete or the SHA-256 checksum does not match. Check for updates again.";

impl Tool {
    fn repo(self) -> &'static str {
        match self {
            Self::YtDlp => "yt-dlp/yt-dlp",
            Self::Ffmpeg => "GyanD/codexffmpeg",
        }
    }

    pub(super) fn api(self) -> String {
        format!("https://api.github.com/repos/{}/releases/latest", self.repo())
    }

    fn asset(self, version: &str) -> String {
        match self {
            Self::YtDlp => "yt-dlp.exe".into(),
            Self::Ffmpeg => format!("ffmpeg-{version}-essentials_build.zip"),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Package {
    pub(super) tool: Tool,
    pub(super) version: String,
    pub(super) size: u64,
    digest: [u8; 32],
}

impl Package {
    fn parse(tool: Tool, text: &str) -> Option<Self> {
        let data: serde_json::Value = serde_json::from_str(text).ok()?;
        let version = data["tag_name"].as_str()?;
        if data["draft"] != false
            || data["prerelease"] != false
            || !tool.valid_version(version)
            || data["html_url"] != format!("https://github.com/{}/releases/tag/{version}", tool.repo())
        {
            return None;
        }
        let filename = tool.asset(version);
        let mut matches = data["assets"].as_array()?.iter().filter(|a| a["name"] == filename);
        let asset = matches.next()?;
        let size = asset["size"].as_u64()?;
        let max = match tool {
            Tool::YtDlp => 96 * 1024 * 1024,
            Tool::Ffmpeg => 256 * 1024 * 1024,
        };
        if matches.next().is_some() || asset["state"] != "uploaded" || !(1..=max).contains(&size) {
            return None;
        }
        let digest = download::sha256_digest(asset["digest"].as_str()?)?;
        let package = Self { tool, version: version.to_owned(), size, digest };
        (asset["browser_download_url"] == package.url()).then_some(package)
    }

    pub(super) fn url(&self) -> String {
        format!("https://github.com/{}/releases/download/{}/{}", self.tool.repo(), self.version, self.tool.asset(&self.version))
    }

    pub(super) async fn latest(tool: Tool, options: RequestOptions) -> Result<Self, String> {
        let text = release_json(&tool.api(), CURRENT, &options, tool.label()).await?;
        Self::parse(tool, &text).ok_or_else(|| INVALID.into())
    }

    pub(super) async fn fetch(
        &self,
        profile: &Path,
        options: &RequestOptions,
        received: &AtomicUsize,
    ) -> Result<tempfile::TempDir, String> {
        let response = download::release_client(options)?
            .get(self.url())
            .header("User-Agent", format!("Klippo/{CURRENT}"))
            .header("Accept-Encoding", "identity")
            .timeout(Duration::from_secs(900))
            .send()
            .await
            .map_err(|_| "Could not reach the publisher. Check the connection and retry.")?;
        self.stage(profile, response, received).await
    }

    async fn stage(&self, profile: &Path, mut response: reqwest::Response, received: &AtomicUsize) -> Result<tempfile::TempDir, String> {
        if response.status() != reqwest::StatusCode::OK {
            return Err(format!("The publisher returned HTTP {}. Try again later.", response.status().as_u16()));
        }
        if response.content_length().is_some_and(|n| n != self.size) {
            return Err(DAMAGED.into());
        }
        let mut temp = tempfile::tempfile().map_err(|_| "Could not create a temporary download file.")?;
        let mut hash = Sha256::new();
        let mut total = 0;
        while let Some(chunk) = response.chunk().await.map_err(|_| "The download was interrupted. Please retry.")? {
            total += chunk.len() as u64;
            if total > self.size {
                return Err(DAMAGED.into());
            }
            temp.write_all(&chunk).map_err(|_| "Could not save the download. Check the available disk space.")?;
            hash.update(&chunk);
            received.store(total as usize, Ordering::Relaxed);
        }
        if total != self.size || hash.finalize()[..] != self.digest {
            return Err(DAMAGED.into());
        }
        self.unpack(profile, temp).map_err(|e| format!("Could not prepare {}. {e}", self.tool.label()))
    }

    fn unpack(&self, profile: &Path, mut file: File) -> io::Result<tempfile::TempDir> {
        let staging = self.tool.stage(profile)?;
        file.rewind()?;
        match self.tool {
            Tool::YtDlp => write_program(file, self.size, &staging.path().join("yt-dlp.exe"))?,
            Tool::Ffmpeg => {
                let mut archive = zip::ZipArchive::new(file)?;
                for name in self.tool.files() {
                    // Neither the output directory nor the filename comes from the ZIP.
                    let expected = format!("ffmpeg-{}-essentials_build/bin/{name}", self.version);
                    let entry = archive.by_name(&expected)?;
                    if !entry.is_file() || entry.is_symlink() || entry.encrypted() {
                        return Err(io::Error::other("Unexpected FFmpeg archive entry."));
                    }
                    let size = entry.size();
                    write_program(entry, size, &staging.path().join(name))?;
                }
            }
        }
        Ok(staging)
    }
}

fn write_program(source: impl Read, size: u64, path: &Path) -> io::Result<()> {
    let invalid = || io::Error::other("Expected a Windows x64 program.");
    if !(64..=MAX_PROGRAM).contains(&size) {
        return Err(invalid());
    }
    let mut file = File::options().read(true).write(true).create_new(true).open(path)?;
    if io::copy(&mut source.take(size + 1), &mut file)? != size {
        return Err(invalid());
    }
    file.sync_all()?;
    file.rewind()?;
    let mut dos = [0; 64];
    file.read_exact(&mut dos)?;
    let offset = u32::from_le_bytes(dos[60..].try_into().unwrap()) as u64;
    if dos[..2] != *b"MZ" || offset < 64 || offset + 24 > size {
        return Err(invalid());
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut signature = [0; 6];
    file.read_exact(&mut signature)?;
    if signature != *b"PE\0\0\x64\x86" {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn release(tool: Tool, content: &[u8]) -> Value {
        let version = if tool == Tool::YtDlp { "2026.10.02" } else { "8.1" };
        let filename = tool.asset(version);
        let base = format!("https://github.com/{}/releases", tool.repo());
        json!({
            "tag_name":version, "html_url":format!("{base}/tag/{version}"), "draft":false, "prerelease":false,
            "assets":[{"name":filename, "size":content.len(), "state":"uploaded",
                       "digest":format!("sha256:{:x}", Sha256::digest(content)),
                       "browser_download_url":format!("{base}/download/{version}/{filename}")}]
        })
    }

    #[test]
    fn reject_ambiguous_unsigned_or_untrusted_releases() {
        for tool in Tool::ALL {
            let release = release(tool, b"example");
            assert!(Package::parse(tool, &release.to_string()).is_some());
            for (key, value) in [
                ("name", json!("other.exe")),
                ("size", json!(0)),
                ("size", json!(500_000_000)),
                ("digest", Value::Null),
                ("digest", json!("sha256:bad")),
                ("state", json!("new")),
                ("browser_download_url", json!("https://example.org/yt-dlp.exe")),
            ] {
                let mut bad = release.clone();
                bad["assets"][0][key] = value;
                assert!(Package::parse(tool, &bad.to_string()).is_none(), "{key}");
            }
            for (key, value) in [
                ("tag_name", json!("../latest")),
                ("html_url", json!("https://example.org")),
                ("prerelease", json!(true)),
                ("draft", json!(true)),
            ] {
                let mut bad = release.clone();
                bad[key] = value;
                assert!(Package::parse(tool, &bad.to_string()).is_none(), "{key}");
            }
            let mut duplicate = release.clone();
            duplicate["assets"].as_array_mut().unwrap().push(release["assets"][0].clone());
            assert!(Package::parse(tool, &duplicate.to_string()).is_none());
        }
    }

    fn stub() -> Vec<u8> {
        // Header-only fixture. No program is run by the installer or tests.
        let mut bytes = vec![0; 128];
        bytes[..2].copy_from_slice(b"MZ");
        bytes[60] = 64;
        bytes[64..70].copy_from_slice(b"PE\0\0\x64\x86");
        bytes
    }

    fn archive(include_probe: bool) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        for name in [
            "ffmpeg-8.1-essentials_build/bin/ffmpeg.exe",
            "../../escape.exe",
            "ffmpeg-8.1-essentials_build/bin/ffplay.exe",
            "ffmpeg-8.1-essentials_build/bin/ffprobe.exe",
        ] {
            if !include_probe && name.ends_with("ffprobe.exe") {
                continue;
            }
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(&stub()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    async fn response(body: Vec<u8>) -> reqwest::Response {
        use std::net::TcpListener;
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            let _ = stream.read(&mut [0; 4096]).unwrap();
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
            stream.write_all(&body).unwrap();
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        client.get(url).send().await.unwrap()
    }

    #[tokio::test]
    async fn verify_before_install_and_extract_only_the_expected_files() {
        for tool in Tool::ALL {
            let data = if tool == Tool::YtDlp { stub() } else { archive(true) };
            let package = Package::parse(tool, &release(tool, &data).to_string()).unwrap();
            let root = tempfile::tempdir().unwrap();
            let progress = AtomicUsize::new(0);
            let mut corrupt = data.clone();
            corrupt[0] ^= 1;
            assert!(package.stage(root.path(), response(corrupt).await, &progress).await.is_err());
            assert!(package.stage(root.path(), response(vec![0]).await, &progress).await.is_err());
            assert!(!root.path().join("Tools").exists());
            let staged = package.stage(root.path(), response(data).await, &progress).await.unwrap();
            assert_eq!(progress.load(Ordering::Relaxed) as u64, package.size);
            assert_eq!(staged.path().read_dir().unwrap().count(), tool.files().len());
            assert!(!root.path().join("Tools/escape.exe").exists());
            assert!(tool.installed(root.path()).is_none());
            tool.activate(root.path(), &package.version, staged).unwrap();
            assert_eq!(tool.installed(root.path()).unwrap().version, package.version);
        }
    }

    #[tokio::test]
    async fn invalid_windows_binary_or_missing_probe_never_activates() {
        for (tool, data) in [(Tool::Ffmpeg, archive(false)), (Tool::YtDlp, vec![0; 128])] {
            let root = tempfile::tempdir().unwrap();
            let package = Package::parse(tool, &release(tool, &data).to_string()).unwrap();
            assert!(package.stage(root.path(), response(data).await, &AtomicUsize::new(0)).await.is_err());
            assert!(tool.installed(root.path()).is_none());
        }
    }
}
