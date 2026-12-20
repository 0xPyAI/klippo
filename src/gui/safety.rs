//! Completion checks run off the UI thread. A result is valid only for this
//! download attempt, path, file version and set of checks.
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{atomic::{AtomicBool, Ordering}, Arc};
use tokio::sync::oneshot;
use std::time::SystemTime;

use super::state::{AppSettings, DownloadItem, DownloadStatus, HashAlgo, HashState, KlippoApp};
use super::{manager, system};
use crate::core::video::integrity::{Candidate, Check, Mode, Repair};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Automatic,
    Verify,
    Repair,
}

fn file_stamp(path: &std::path::Path) -> Result<(u64, SystemTime), String> {
    let data = std::fs::metadata(path).map_err(|e| format!("Cannot find the downloaded file. {e}"))?;
    Ok((data.len(), data.modified().map_err(|e| e.to_string())?))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Plan {
    path: PathBuf,
    hash: Option<(HashAlgo, String)>,
    scanner: Option<(String, String)>,
    video: Option<Check>,
    repair: Repair,
}

impl Plan {
    fn for_item(item: &DownloadItem, settings: &AppSettings, action: Action) -> Self {
        let expected = item.expected_hash.trim();
        let mode = match (action, settings.video.integrity) {
            (Action::Repair, _) => Mode::Full,
            (Action::Verify, Mode::Off) => Mode::Quick,
            (_, mode) => mode,
        };
        Self {
            path: item.save_path.clone(),
            hash: (!expected.is_empty()).then(|| (item.hash_algo, expected.to_ascii_lowercase())),
            scanner: settings.antivirus_scan.then(|| (settings.antivirus_path.clone(), settings.antivirus_args.clone())),
            repair: match action {
                Action::Verify => Repair::Off,
                Action::Repair => Repair::Automatic,
                Action::Automatic => settings.video.repair,
            },
            video: (mode != Mode::Off && item.checkable_video()).then(|| Check {
                mode,
                ffmpeg: settings.video.ffmpeg.clone(),
                duration: item.media.duration,
                audio: if item.youtube.is_some() || item.audio_url.is_some() { Some(true) } else { item.media.expects_audio },
            }),
        }
    }

    fn stamp(&self) -> Result<(u64, SystemTime), String> {
        file_stamp(&self.path)
    }

    #[cfg(test)]
    fn run(&self) -> Result<Passed, String> {
        let (_cancel, stopped) = oneshot::channel();
        self.run_until_stopped(&AtomicBool::new(false), stopped)
    }

    fn run_until_stopped(&self, repairing: &AtomicBool, mut stopped: oneshot::Receiver<()>) -> Result<Passed, String> {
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
        let mut repaired = None;
        let video = if let Some(check) = &self.video {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
            let playback = runtime.block_on(async {
                tokio::select! {
                    biased;
                    _ = &mut stopped => None,
                    result = check.run(&self.path) => Some(result),
                }
            }).ok_or("Playback check stopped.")?;
            match playback {
                Ok(report) => Some(report),
                Err(reason) if self.hash.is_none() && self.repair != Repair::Off => {
                    repairing.store(true, Ordering::Relaxed);
                    let candidate = runtime.block_on(async {
                        tokio::select! {
                            biased;
                            _ = stopped => Err("Repair stopped.".into()),
                            result = check.recover(&self.path, self.repair) => result,
                        }
                    })
                        .map_err(|e| format!("Video check failed. {reason} Repair unsuccessful. {e} Original kept."))?;
                    let candidate_stamp = file_stamp(&candidate.file)?;
                    if let Some((scanner, arguments)) = &self.scanner {
                        system::scan_file(scanner, arguments, &candidate.file).map_err(|e| format!("Repaired file failed antivirus checks. {e}"))?;
                    }
                    let report = candidate.report();
                    repaired = Some((candidate, candidate_stamp));
                    Some(report)
                }
                Err(reason) => return Err(format!("Video check failed. {reason}")),
            }
        } else {
            None
        };
        Ok(Passed { digest, stamp, video, repaired })
    }
}

struct Passed {
    digest: Option<String>,
    stamp: (u64, SystemTime),
    video: Option<String>,
    repaired: Option<(Candidate, (u64, SystemTime))>,
}

pub(super) struct Verification {
    plan: Plan,
    // Dropping the job stops the local helpers and discards unpublished output.
    _cancel: oneshot::Sender<()>,
    repairing: Arc<AtomicBool>,
    rx: Receiver<Result<Passed, String>>,
    open: bool,
    action: Action,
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
        self.schedule_checks(id, Action::Automatic)
    }

    pub(crate) fn check_saved_video(&mut self, id: u64) {
        if self.item(id).is_some_and(|d| d.status == DownloadStatus::Completed && d.checkable_video()) {
            self.schedule_checks(id, Action::Verify);
        }
    }

    pub(crate) fn repair_saved_video(&mut self, id: u64) {
        if !Check::available(&self.settings.video.ffmpeg) {
            self.set_status("Repair requires FFmpeg and FFprobe. Choose FFmpeg in Settings > Downloads > Video streams.");
            return;
        }
        if self.item(id).is_some_and(|d| matches!(d.status, DownloadStatus::Completed | DownloadStatus::Blocked)
            && d.checkable_video() && d.expected_hash.trim().is_empty()) && !self.converting_item(id) {
            self.schedule_checks(id, Action::Repair);
            self.set_status("Checking playback and making a repaired copy if needed…");
        }
    }

    pub(crate) fn stop_repair(&mut self, id: u64) {
        if !self.item(id).is_some_and(|d| d.repairing && d.status == DownloadStatus::Verifying) {
            return;
        }
        self.verifications.remove(&id);
        let item = self.item_mut(id).unwrap();
        item.repairing = false;
        item.status = DownloadStatus::Blocked;
        let message = "Repair stopped. Original kept. Check it again before opening.";
        item.error_message = Some(message.into());
        item.video_check = Some(message.into());
        self.set_status(message);
        self.save_downloads();
    }

    fn schedule_checks(&mut self, id: u64, action: Action) -> bool {
        let Some(item) = self.item(id) else { return true };
        let plan = Plan::for_item(item, &self.settings, action);
        if plan.hash.is_none() && plan.scanner.is_none() && plan.video.is_none() {
            return false;
        }
        let work = plan.clone();
        let (tx, rx) = mpsc::channel();
        let (cancel, stopped) = oneshot::channel();
        let repairing = Arc::new(AtomicBool::new(action == Action::Repair));
        if let Some(item) = self.item_mut(id) {
            item.status = DownloadStatus::Verifying;
            item.repairing = action == Action::Repair;
            item.verified = None;
            item.video_check = None;
        }
        if plan.hash.is_some() {
            self.file_hashes.insert(id, HashState::Computing);
        }
        self.verifications.insert(id, Verification {
            plan, rx, open: self.settings.open_file_on_completion, action, _cancel: cancel, repairing: repairing.clone(),
        });
        // A spawn failure disconnects the channel. Polling then blocks automatic opening.
        let _ = std::thread::Builder::new().name("klippo-verify".into()).spawn(move || {
            let _ = tx.send(work.run_until_stopped(&repairing, stopped));
        });
        self.save_downloads();
        true
    }

    pub(super) fn check_results(&mut self) {
        if self.verifications.is_empty() { return; }
        for item in self.downloads.iter_mut().filter(|d| d.status == DownloadStatus::Verifying && !d.repairing) {
            item.repairing = self.verifications.get(&item.id).is_some_and(|job| job.repairing.load(Ordering::Relaxed));
        }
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
            let Some(item) = self.item_mut(id).filter(|d| d.status == DownloadStatus::Verifying) else { continue };
            item.repairing = false;
            let item = self.item(id).unwrap();
            let current = Plan::for_item(item, &self.settings, job.action);
            let result = result.and_then(|mut passed| {
                if job.plan != current || current.stamp()? != passed.stamp {
                    return Err("The file or verification settings changed. Check the file again.".into());
                }
                if let Some((candidate, stamp)) = passed.repaired.take() {
                    if file_stamp(&candidate.file)? != stamp {
                        return Err("The repaired copy changed during verification. Original kept.".into());
                    }
                    let target = self.new_item_path(&Candidate::target(&current.path), self.item(id).unwrap().kind);
                    candidate.file.persist_noclobber(&target).map_err(|e| format!("Could not save the repaired copy. {e}"))?;
                    let item = self.item_mut(id).unwrap();
                    item.repaired_from = Some(current.path.clone());
                    item.record_output(target);
                    item.segments.clear();
                    item.error_message = None;
                    self.file_hashes.remove(&id);
                    self.covers.remove(id);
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
                    if job.action != Action::Automatic {
                        let item = self.item_mut(id).unwrap();
                        item.status = DownloadStatus::Completed;
                        item.error_message = None;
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
        let mut plan = Plan { path, hash: Some((HashAlgo::Crc32, "352441c2".into())), scanner: None, video: None, repair: Repair::Automatic };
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
