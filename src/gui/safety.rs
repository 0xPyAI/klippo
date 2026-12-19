//! Completion checks run off the UI thread. A result is valid only for this
//! download attempt, path, file version and set of checks.
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::SystemTime;

use super::state::{AppSettings, DownloadItem, DownloadStatus, HashAlgo, HashState, KlippoApp};
use super::{manager, system};
use crate::core::video::integrity::{Check, Mode};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Plan {
    path: PathBuf,
    hash: Option<(HashAlgo, String)>,
    scanner: Option<(String, String)>,
    video: Option<Check>,
}

impl Plan {
    fn for_item(item: &DownloadItem, settings: &AppSettings, manual: bool) -> Self {
        let expected = item.expected_hash.trim();
        let mode = match settings.video.integrity {
            Mode::Off if manual => Mode::Quick,
            mode => mode,
        };
        Self {
            path: item.save_path.clone(),
            hash: (!expected.is_empty()).then(|| (item.hash_algo, expected.to_ascii_lowercase())),
            scanner: settings.antivirus_scan.then(|| (settings.antivirus_path.clone(), settings.antivirus_args.clone())),
            video: (mode != Mode::Off && item.checkable_video()).then(|| Check {
                mode,
                ffmpeg: settings.video.ffmpeg.clone(),
                duration: item.media.duration,
                audio: if item.youtube.is_some() || item.audio_url.is_some() { Some(true) } else { item.media.expects_audio },
            }),
        }
    }

    fn stamp(&self) -> Result<(u64, SystemTime), String> {
        let data = std::fs::metadata(&self.path).map_err(|e| format!("Cannot find the downloaded file. {e}"))?;
        Ok((data.len(), data.modified().map_err(|e| e.to_string())?))
    }

    fn run(&self) -> Result<Passed, String> {
        let stamp = self.stamp()?;
        let mut digest = None;
        if let Some((algo, expected)) = &self.hash {
            let actual = manager::hash_file(&self.path, *algo).map_err(|e| format!("Cannot verify the file. {e}"))?;
            if actual != *expected {
                return Err(format!("{} checksum mismatch. File kept closed.", algo.label()));
            }
            digest = Some(actual);
        }
        if let Some((scanner, arguments)) = &self.scanner {
            system::scan_file(scanner, arguments, &self.path).map_err(|e| format!("Antivirus check failed. {e}"))?;
        }
        let video = if let Some(check) = &self.video {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
            Some(runtime.block_on(check.run(&self.path)).map_err(|reason| format!("Video check failed. {reason}"))?)
        } else {
            None
        };
        Ok(Passed { digest, stamp, video })
    }
}

struct Passed {
    digest: Option<String>,
    stamp: (u64, SystemTime),
    video: Option<String>,
}

pub(super) struct Verification {
    plan: Plan,
    rx: Receiver<Result<Passed, String>>,
    open: bool,
    manual: bool,
}

impl DownloadItem {
    pub(crate) fn checkable_video(&self) -> bool {
        self.is_video() && self.kind != super::state::DownloadKind::Torrent && self.media.selected_chapters() <= 1
            && !matches!(self.save_path.extension().and_then(|s| s.to_str()).unwrap_or_default().to_ascii_lowercase().as_str(),
                "m4a" | "mp3" | "aac" | "ogg" | "flac" | "wav" | "opus")
    }
}

impl KlippoApp {
    /// Returns true if this file must wait for a result.
    pub(super) fn check_before_open(&mut self, id: u64) -> bool {
        self.schedule_checks(id, false)
    }

    pub(crate) fn check_saved_video(&mut self, id: u64) {
        if self.item(id).is_some_and(|d| d.status == DownloadStatus::Completed && d.checkable_video()) {
            self.schedule_checks(id, true);
        }
    }

    fn schedule_checks(&mut self, id: u64, manual: bool) -> bool {
        let Some(item) = self.item(id) else { return true };
        let plan = Plan::for_item(item, &self.settings, manual);
        if plan.hash.is_none() && plan.scanner.is_none() && plan.video.is_none() {
            return false;
        }
        let work = plan.clone();
        let (tx, rx) = mpsc::channel();
        if let Some(item) = self.item_mut(id) {
            item.status = DownloadStatus::Verifying;
            item.verified = None;
            item.video_check = None;
        }
        if plan.hash.is_some() {
            self.file_hashes.insert(id, HashState::Computing);
        }
        self.verifications.insert(id, Verification { plan, rx, open: self.settings.open_file_on_completion, manual });
        // A spawn failure disconnects the channel. Polling then blocks automatic opening.
        let _ = std::thread::Builder::new().name("klippo-verify".into()).spawn(move || {
            let _ = tx.send(work.run());
        });
        self.save_downloads();
        true
    }

    pub(super) fn check_results(&mut self) {
        let done: Vec<_> = self
            .verifications
            .iter()
            .filter_map(|(&id, job)| {
                let result = match job.rx.try_recv() {
                    Err(TryRecvError::Empty) => return None,
                    Err(TryRecvError::Disconnected) => Err("Verification stopped. Retry to check the file.".into()),
                    Ok(result) => result,
                };
                Some((id, result))
            })
            .collect();
        for (id, result) in done {
            let Some(job) = self.verifications.remove(&id) else { continue };
            let Some(item) = self.item(id).filter(|d| d.status == DownloadStatus::Verifying) else { continue };
            let current = Plan::for_item(item, &self.settings, job.manual);
            let result = result.and_then(|passed| {
                if job.plan != current || current.stamp()? != passed.stamp {
                    return Err("The file or verification settings changed. Check the file again.".into());
                }
                Ok(passed)
            });
            match result {
                Ok(passed) => {
                    if let Some(hash) = passed.digest {
                        self.file_hashes.insert(id, HashState::Done(hash));
                        self.item_mut(id).unwrap().verified = Some(true);
                    }
                    if let Some(report) = passed.video {
                        self.item_mut(id).unwrap().video_check = Some(report.clone());
                        self.set_status(report);
                    }
                    if job.manual {
                        self.item_mut(id).unwrap().status = DownloadStatus::Completed;
                        self.save_downloads();
                    } else {
                        self.finish_checked_file(id, job.open);
                    }
                }
                Err(reason) => {
                    if job.plan.hash.is_some() {
                        self.file_hashes.insert(id, HashState::Failed(reason.clone()));
                    }
                    let item = self.item_mut(id).unwrap();
                    item.status = DownloadStatus::Blocked;
                    if reason.starts_with("Video check failed") {
                        item.video_check = Some(reason.clone());
                    }
                    item.error_message = Some(reason.clone());
                    if reason.contains("checksum mismatch") {
                        item.verified = Some(false);
                    }
                    self.set_status(reason);
                    self.save_downloads();
                }
            }
        }
    }

    pub(crate) fn retry_checks(&mut self, id: u64) {
        let Some(item) = self.item_mut(id).filter(|d| d.status == DownloadStatus::Blocked) else { return };
        item.error_message = None;
        if !self.check_before_open(id) {
            // Removing a failed check must not silently launch the file.
            self.finish_checked_file(id, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_require_matching_content_and_a_successful_scanner() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("video.mp4");
        std::fs::write(&path, b"abc").unwrap();
        let mut plan = Plan { path, hash: Some((HashAlgo::Crc32, "352441c2".into())), scanner: None, video: None };
        assert_eq!(plan.run().unwrap().digest.as_deref(), Some("352441c2"));
        plan.hash = Some((HashAlgo::Crc32, "ffffffff".into()));
        assert!(plan.run().is_err());
        plan.hash = None;
        plan.scanner = Some((String::new(), String::new()));
        assert!(plan.run().is_err());
        plan.scanner = Some((dir.path().join("absent.exe").display().to_string(), "%1".into()));
        assert!(plan.run().is_err());
        plan.scanner = None;
        let result = plan.run().unwrap();
        std::fs::write(&plan.path, b"changed").unwrap();
        assert_ne!(result.stamp, plan.stamp().unwrap());
    }
}
