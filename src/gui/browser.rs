//! Browser-managed transfers stay outside the queue. Stage imports off the UI
//! thread, keep the original until the destination is recorded, then acknowledge.
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant, SystemTime};

use super::ipc::{BrowserActivity, BrowserProgress, IpcMessage, OperationReceipt};
use super::state::{format_bytes, format_duration, Category, DownloadKind, DownloadStatus, KlippoApp, NewDownload, StartMode};
use super::theme;
use crate::core::http;
use eframe::egui::{self, RichText};

#[derive(Default)]
pub(super) struct BrowserTransfers {
    live: BTreeMap<String, (Instant, BrowserActivity)>,
    imports: Vec<PendingImport>,
}

impl BrowserTransfers {
    pub(super) fn importing(&self) -> bool {
        !self.imports.is_empty()
    }

    pub(super) fn reserved(&self, path: &Path) -> bool {
        self.imports.iter().any(|item| item.job.target == path)
    }

    pub(super) fn update(&mut self, mut activity: BrowserActivity) {
        let key = &activity.instance;
        if key.is_empty() || key.len() > 64 || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return;
        }
        if activity.files.is_empty() {
            self.live.remove(key);
            return;
        }
        if self.live.len() >= 24 && !self.live.contains_key(key) {
            return;
        }
        activity.files.truncate(64);
        activity.browser = crate::core::video::clean_text(&activity.browser, 24);
        for f in &mut activity.files {
            f.filename = if f.private { "Private download".into() } else { crate::core::video::clean_text(&f.filename, 128) };
            f.total = f.total.filter(|&n| n > 0 && n >= f.received);
        }
        self.live.insert(key.clone(), (Instant::now(), activity));
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui) {
        self.live.retain(|_, (when, _)| when.elapsed() < Duration::from_secs(12));
        if self.live.is_empty() && self.imports.is_empty() {
            return;
        }
        let look = theme::current(ui.ctx());
        ui.add_space(5.);
        egui::Frame::none().fill(look.page_bg).rounding(8.).inner_margin(10.).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 5.;
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Browser downloads").strong());
                ui.colored_label(look.text_secondary, "Pause or resume in your browser");
            });
            egui::ScrollArea::vertical().id_salt("browser_transfers").max_height(118.).show(ui, |ui| {
                for (_, group) in self.live.values() {
                    for file in &group.files {
                        let name = if file.filename.is_empty() { "Saving file" } else { &file.filename };
                        ui.add(egui::Label::new(format!("{}  ·  {}", group.browser, name)).truncate());
                        ui.colored_label(look.text_secondary, progress_text(file));
                        if let Some(total) = file.total {
                            let (bar, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 4.), egui::Sense::hover());
                            super::views::controls::progress_track(
                                ui.painter(),
                                bar,
                                file.received as f32 / total as f32,
                                look.accent,
                                look.progress_bg,
                            );
                        }
                    }
                }
                for task in &self.imports {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        let name = if task.job.new.private { "private file" } else { &task.job.new.filename };
                        ui.add(egui::Label::new(format!("Importing {name}")).truncate());
                    });
                }
            });
        });
        ui.add_space(6.);
    }
}

fn progress_text(file: &BrowserProgress) -> String {
    let mut text = format_bytes(file.received);
    if let Some(total) = file.total.filter(|n| *n > 0) {
        text.push_str(&format!(" of {}  ·  {:.1}%", format_bytes(total), 100. * file.received as f64 / total as f64));
    }
    if file.paused {
        text.push_str("  ·  Paused");
    } else if file.speed > 0 {
        text.push_str(&format!("  ·  {}/s", format_bytes(file.speed)));
        if let Some(total) = file.total {
            let secs = total.saturating_sub(file.received).div_ceil(file.speed);
            text.push_str(&format!("  ·  {} left", format_duration(secs)));
        }
    }
    text
}

struct ImportJob {
    new: NewDownload,
    source: PathBuf,
    target: PathBuf,
    expected: Option<u64>,
}

struct PendingImport {
    job: ImportJob,
    receipt: OperationReceipt,
    rx: Receiver<Result<StagedFile, String>>,
}

// Keep a handle open while the import is in flight. A name, size and timestamp
// alone cannot distinguish a replacement from the file we actually staged.
#[derive(PartialEq, Eq)]
struct Stamp {
    handle: same_file::Handle,
    size: u64,
    modified: SystemTime,
}

fn stamp(path: &Path) -> Result<Stamp, String> {
    if !fs::symlink_metadata(path).map_err(|e| e.to_string())?.is_file() {
        return Err("The browser's file is unavailable.".into());
    }
    let handle = same_file::Handle::from_path(path).map_err(|e| e.to_string())?;
    let meta = handle.as_file().metadata().map_err(|e| e.to_string())?;
    Ok(Stamp { handle, size: meta.len(), modified: meta.modified().map_err(|e| e.to_string())? })
}

struct StagedFile {
    source: PathBuf,
    target: PathBuf,
    original: Stamp,
    copy: Option<Stamp>,
    rollback: bool,
}

impl StagedFile {
    fn destination(&self) -> &Stamp {
        self.copy.as_ref().unwrap_or(&self.original)
    }

    fn validate(&self) -> Result<(), String> {
        if stamp(&self.source)? != self.original || &stamp(&self.target)? != self.destination() {
            return Err("The saved file changed. Check your browser downloads.".into());
        }
        Ok(())
    }
}

impl Drop for StagedFile {
    fn drop(&mut self) {
        // Never discard a replacement file or the only remaining copy.
        if self.rollback
            && stamp(&self.source).is_ok_and(|s| s.handle == self.original.handle)
            && stamp(&self.target).is_ok_and(|s| s.handle == self.destination().handle)
        {
            let _ = fs::remove_file(&self.target);
        }
    }
}

fn stage(source: &Path, target: &Path, expected: Option<u64>) -> Result<StagedFile, String> {
    stage_using(source, target, expected, |a, b| fs::hard_link(a, b))
}

fn stage_using(
    source: &Path,
    target: &Path,
    expected: Option<u64>,
    link: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> Result<StagedFile, String> {
    let original = stamp(source)?;
    if expected.is_some_and(|size| size != original.size) {
        return Err("The saved size differs from the browser's completed download.".into());
    }
    if http::saved_webpage(source).map_err(|e| e.to_string())? {
        return Err(http::WEBPAGE_HELP.into());
    }
    let mut file = StagedFile { source: source.to_owned(), target: target.to_owned(), original, copy: None, rollback: false };
    if source == target {
        return Ok(file);
    }
    let folder = target.parent().ok_or("Missing destination folder.")?;
    fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    // A hard link preserves metadata on the same volume. On other drives,
    // publish a fully copied file only if we can still claim the name.
    if let Err(e) = link(source, target) {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            return Err("Another download took this name. Retry the import.".into());
        }
        let temp = tempfile::NamedTempFile::new_in(folder).map_err(|e| e.to_string())?;
        if fs::copy(source, temp.path()).map_err(|e| e.to_string())? != file.original.size {
            return Err("The browser's file changed while copying.".into());
        }
        temp.as_file().sync_all().map_err(|e| e.to_string())?;
        file.copy = Some(stamp(temp.path())?);
        temp.persist_noclobber(target).map_err(|e| e.error.to_string())?;
    }
    file.rollback = true;
    file.validate()?;
    Ok(file)
}

impl KlippoApp {
    fn prepare_import(&self, path: &Path, msg: &IpcMessage) -> Result<ImportJob, String> {
        if !path.is_absolute() || self.browser.imports.iter().any(|p| p.job.source == path) {
            return Err("The browser path is invalid or already being imported.".into());
        }
        let filename =
            path.file_name().map(|n| http::sanitize_filename(&n.to_string_lossy())).filter(|n| !n.is_empty()).ok_or("Missing filename.")?;
        let category = Category::from_filename(&filename);
        let dir = msg
            .dir
            .clone()
            .map(PathBuf::from)
            .unwrap_or_else(|| self.settings.media_directory(category, DownloadKind::Http, &msg.url, &Default::default()));
        let in_place =
            path.parent().is_some_and(|p| p == dir || (cfg!(windows) && p.to_string_lossy().eq_ignore_ascii_case(&dir.to_string_lossy())));
        let target = if in_place { path.to_owned() } else { self.new_item_path(&dir.join(&filename), DownloadKind::Http) };
        let new = NewDownload {
            private: msg.private,
            explicit_dir: true,
            url: msg.url.clone(),
            filename,
            dir,
            category,
            connections: 1,
            referer: msg.referer.clone(),
            ..Default::default()
        };
        Ok(ImportJob { new, source: path.to_owned(), target, expected: msg.adopt_size })
    }

    fn commit_import(&mut self, mut job: ImportJob, mut staged: StagedFile) -> Result<u64, String> {
        staged.validate()?;
        let private = job.new.private;
        job.new.total_size = Some(staged.original.size);
        let id = self.insert_item(job.new, StartMode::Later);
        let item = self.item_mut(id).unwrap();
        item.record_output(job.target.clone());
        // A crash after moving the file but before checking it must not auto-open it.
        item.status = DownloadStatus::Verifying;
        let mut commit = || -> Result<(), String> {
            if !private {
                self.save_downloads();
                if let Some(warning) = super::privacy::warning() {
                    return Err(warning.into());
                }
            }
            staged.validate()?;
            if job.source != job.target {
                fs::remove_file(&job.source).map_err(|e| e.to_string())?;
            }
            Ok(())
        };
        if let Err(e) = commit() {
            self.downloads.retain(|d| d.id != id);
            self.clear_selection();
            self.reveal_row = None;
            self.save_downloads();
            return Err(e);
        }
        staged.rollback = false;
        drop(staged);
        self.on_download_completed(id, job.target);
        Ok(id)
    }

    pub fn adopt_browser_file(&mut self, path: &Path, msg: &IpcMessage) -> Result<u64, String> {
        let job = self.prepare_import(path, msg)?;
        let file = stage(path, &job.target, job.expected)?;
        self.commit_import(job, file)
    }

    pub(super) fn begin_browser_import(&mut self, msg: IpcMessage, receipt: OperationReceipt) {
        let path = Path::new(msg.adopt_path.as_deref().unwrap_or_default());
        let job = match self.prepare_import(path, &msg) {
            Ok(job) => job,
            Err(e) => {
                self.set_status(e);
                receipt.finish(false);
                return;
            }
        };
        let (tx, rx) = mpsc::channel();
        let (source, target, expected) = (job.source.clone(), job.target.clone(), job.expected);
        let _ = std::thread::Builder::new().name("browser-import".into()).spawn(move || {
            let _ = tx.send(stage(&source, &target, expected));
        });
        self.browser.imports.push(PendingImport { job, receipt, rx });
    }

    pub(super) fn poll_browser_imports(&mut self) {
        for i in (0..self.browser.imports.len()).rev() {
            let staged = match self.browser.imports[i].rx.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => continue,
                Err(TryRecvError::Disconnected) => Err("The import worker stopped.".into()),
            };
            let task = self.browser.imports.swap_remove(i);
            let result = staged.and_then(|file| self.commit_import(task.job, file));
            task.receipt.finish(result.is_ok());
            if let Err(error) = result {
                self.set_status(format!("Browser import failed. {error} Retry from the extension."));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staged_files_preserve_the_original_on_failure() {
        let root = tempfile::tempdir().unwrap();
        let from = root.path().join("browser.zip");
        let to = root.path().join("Klippo/archive.zip");
        fs::write(&from, b"<html>Sign in</html>").unwrap();
        assert_eq!(stage(&from, &to, None).err().as_deref(), Some(http::WEBPAGE_HELP));
        assert!(!to.exists());
        fs::write(&from, b"example").unwrap();
        assert!(stage(&from, &to, Some(8)).is_err());
        assert!(!to.exists());
        let staged = stage(&from, &to, Some(7)).unwrap();
        assert_eq!(fs::read(&to).unwrap(), b"example");
        drop(staged);
        assert!(!to.exists());
        fs::write(&to, b"existing").unwrap();
        assert!(stage(&from, &to, None).is_err());
        assert_eq!(fs::read(&to).unwrap(), b"existing");
        drop(stage(&from, &from, Some(7)).unwrap());
        assert_eq!(fs::read(&from).unwrap(), b"example");
    }

    #[test]
    fn copy_fallback_stages_without_overwriting_and_rolls_back_safely() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("browser.zip");
        let target = root.path().join("Other/archive.zip");
        fs::write(&source, b"example").unwrap();
        let copy = || stage_using(&source, &target, Some(7), |_, _| Err(std::io::ErrorKind::CrossesDevices.into()));
        let staged = copy().unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"example");
        assert!(copy().is_err());
        drop(staged);
        assert!(!target.exists());
        assert_eq!(fs::read_dir(target.parent().unwrap()).unwrap().count(), 0);
        let staged = copy().unwrap();
        fs::rename(&target, target.with_extension("moved")).unwrap();
        fs::write(&target, b"changed").unwrap();
        assert!(staged.validate().is_err());
        drop(staged);
        assert_eq!(fs::read(&target).unwrap(), b"changed");
        assert_eq!(fs::read(&source).unwrap(), b"example");
    }

    #[test]
    fn a_lost_source_does_not_delete_the_only_copy() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("browser.zip");
        let target = root.path().join("archive.zip");
        fs::write(&source, b"example").unwrap();
        let staged = stage(&source, &target, None).unwrap();
        fs::remove_file(&source).unwrap();
        assert!(staged.validate().is_err());
        drop(staged);
        assert_eq!(fs::read(&target).unwrap(), b"example");
    }

    #[test]
    fn progress_is_transient_and_private_names_never_render() {
        let mut list = BrowserTransfers::default();
        let mut snapshot = BrowserActivity {
            instance: "test".into(),
            browser: "Brave".into(),
            files: vec![BrowserProgress {
                filename: "secret.mp4".into(),
                private: true,
                received: 512,
                total: Some(1024),
                speed: 128,
                paused: false,
            }],
        };
        list.update(snapshot.clone());
        let item = &list.live["test"].1.files[0];
        assert_eq!(item.filename, "Private download");
        let text = progress_text(item);
        assert!(text.contains("50.0%") && text.contains("/s") && text.contains("left"));
        snapshot.files[0].total = Some(10);
        snapshot.files[0].paused = true;
        list.update(snapshot.clone());
        let text = progress_text(&list.live["test"].1.files[0]);
        assert!(text.contains("Paused") && !text.contains('%') && !text.contains("/s"));
        snapshot.files.clear();
        list.update(snapshot);
        assert!(list.live.is_empty());
    }
}
