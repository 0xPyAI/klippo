//! Windows-account-protected snapshots of settings and non-private history.
//! A preview owns the exact decoded snapshot that will be applied.
use chrono::Local;
use eframe::egui::{self, Context};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use super::{
    privacy,
    queues::MAIN_QUEUE,
    state::{self, AppSettings, Category, CategoryFilter, DownloadItem, DownloadStatus, HashState, KlippoApp},
    system,
    video::job::Job,
    views::{
        dialog_ui::{note, primary_button},
        dialog_window,
    },
};

const EXT: &str = "klippobackup";
const MAX_BYTES: u64 = 128 * 1024 * 1024;
const FORMAT: &str = "Klippo profile";
const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct Profile {
    format: String,
    version: u32,
    created: i64,
    settings: AppSettings,
    downloads: Vec<DownloadItem>,
}

impl Profile {
    fn snapshot(settings: &AppSettings, items: &[DownloadItem]) -> Self {
        let mut profile = Self {
            format: FORMAT.into(),
            version: VERSION,
            created: Local::now().timestamp(),
            settings: state::settings_for_disk(settings).into_owned(),
            downloads: state::history(items).into_iter().cloned().collect(),
        };
        for item in &mut profile.downloads {
            if item.status == DownloadStatus::Verifying {
                item.status = DownloadStatus::Blocked;
                item.error_message = Some("Verification was interrupted. Check the file again.".into());
            } else if item.status.is_active() {
                item.status = DownloadStatus::Paused;
            }
            item.speed_bps = 0.;
            item.eta_seconds = None;
            item.segments.clear();
        }
        profile
    }

    fn validate(&mut self) -> Result<(), String> {
        if self.format != FORMAT || self.version != VERSION || chrono::DateTime::from_timestamp(self.created, 0).is_none() {
            return Err("Unsupported Klippo backup version or format.".into());
        }
        self.settings.ensure_main_queue();
        let mut queues = HashSet::new();
        if self.settings.queues.iter().any(|q| !queues.insert(q.id) || q.id == u32::MAX)
            || !self.settings.font_scale.is_finite()
            || !(0.5..=3.).contains(&self.settings.font_scale)
        {
            return Err("The backup contains invalid settings.".into());
        }
        let mut ids = HashSet::new();
        for item in &mut self.downloads {
            if !ids.insert(item.id)
                || item.id == u64::MAX
                || item.status.is_active()
                || item.private
                || item.filename.is_empty()
                || item.save_path.file_name().is_none()
                || item.save_path.components().any(|c| c == std::path::Component::ParentDir)
                || item.queue.is_some_and(|q| !queues.contains(&q))
                || item.schedule.is_some_and(|s| !item.can_schedule() || item.queue.is_some() || s.local().is_none())
            {
                return Err("The backup contains an invalid download entry.".into());
            }
            item.media.normalize();
            item.legacy_in_queue = false;
        }
        Ok(())
    }

    fn read(path: &Path) -> Result<Self, String> {
        let file = fs::File::open(path).map_err(|e| format!("Cannot open the backup. {e}"))?;
        let mut data = String::new();
        file.take(MAX_BYTES + 1).read_to_string(&mut data).map_err(|_| "The backup could not be read.")?;
        if data.len() as u64 > MAX_BYTES {
            return Err("This backup exceeds the 128 MiB limit.".into());
        }
        let json = privacy::decode_backup(data)
            .map_err(|_| "Cannot unlock this file. Choose an intact Klippo backup from this Windows account.")?;
        let mut profile: Self = serde_json::from_str(&json).map_err(|_| "The backup contents are invalid.")?;
        profile.validate()?;
        Ok(profile)
    }

    fn write(&mut self, path: &Path) -> Result<(), String> {
        if !cfg!(windows) {
            return Err("Protected backups require Windows.".into());
        }
        self.validate()?;
        let protected = encode(self)?;
        if protected.len() as u64 > MAX_BYTES {
            return Err("Backup exceeds the 128 MiB limit.".into());
        }
        let folder = path.parent().ok_or("Choose a backup folder.")?;
        let staged = stage(folder, protected.as_bytes()).map_err(|e| format!("Cannot write backup. {e}"))?;
        // Check the stored bytes, including account protection, before publishing.
        Self::read(staged.path())?;
        staged.persist_noclobber(path).map_err(|e| format!("Choose an unused backup name. {}", e.error))?;
        Ok(())
    }

    fn disable_timers(&mut self) {
        for queue in &mut self.settings.queues {
            queue.start_enabled = false;
            queue.repeat_enabled = false;
            queue.start_on_startup = false;
        }
        for item in &mut self.downloads {
            if item.schedule.is_some() {
                item.schedule_start(None);
            }
        }
    }
}

fn encode<T: Serialize>(value: &T) -> Result<String, String> {
    let text = serde_json::to_string(value).map_err(|e| format!("Cannot serialize profile. {e}"))?;
    privacy::encode(&text).map_err(|e| format!("Cannot protect profile. {e}"))
}

fn stage(folder: &Path, bytes: &[u8]) -> io::Result<tempfile::NamedTempFile> {
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    Ok(file)
}

/// Stage both replacements before touching either live file. A locked second
/// target rolls the first one back, including the initially absent case.
fn install_pair(folder: &Path, settings: &[u8], history: &[u8]) -> io::Result<()> {
    let first = folder.join("settings.json");
    let second = folder.join("downloads.json");
    let old = match fs::read(&first) {
        Ok(bytes) => Some(stage(folder, &bytes)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let options = stage(folder, settings)?;
    let downloads = stage(folder, history)?;
    options.persist(&first).map_err(|e| e.error)?;
    if let Err(error) = downloads.persist(&second) {
        if let Some(previous) = old {
            previous.persist(&first).map_err(|e| io::Error::other(format!("Settings rollback failed. {}", e.error)))?;
        } else {
            fs::remove_file(first)?;
        }
        return Err(error.error);
    }
    Ok(())
}

fn filename(prefix: &str) -> String {
    format!("{prefix}-{}.{}", Local::now().format("%Y-%m-%d-%H%M%S-%3f"), EXT)
}

impl KlippoApp {
    fn restore_blocker(&self) -> Option<&'static str> {
        if privacy::locked() {
            Some("This profile is locked. Reopen Klippo under the original Windows account.")
        } else if self.downloads.iter().any(|i| i.status.is_active())
            || self.any_queue_running()
            || self.browser.importing()
            || !self.sync_checks.is_empty()
            || !self.verifications.is_empty()
            || self.file_hashes.values().any(|s| matches!(s, HashState::Computing))
        {
            Some("Pause transfers, stop queues and finish file checks or browser imports before restoring.")
        } else if self.helpers.busy() {
            Some("Finish or cancel video tool updates before restoring.")
        } else if self.converting() || self.site_grabber.running() || self.preview.is_some() || self.refresh.is_some() {
            Some("Finish media work and close previews and link refresh before restoring.")
        } else if self.settings_backup.is_some()
            || self.show_options_dialog
            || self.add.open
            || self.batch.open
            || !self.pending_adds.is_empty()
            || self.new_category.is_some()
            || self.show_scheduler_dialog
            || self.show_speed_limiter_dialog
            || self.show_file_properties_dialog.is_some()
            || self.delete_confirm.is_some()
            || self.login_prompt.is_some()
        {
            Some("Close download and settings editors before restoring.")
        } else {
            None
        }
    }

    fn restore_profile(&mut self, mut profile: Profile, arm: bool, ctx: &Context) -> Result<PathBuf, String> {
        if let Some(reason) = self.restore_blocker() {
            return Err(reason.into());
        }
        profile.validate()?;
        if !arm {
            profile.disable_timers();
        }
        // Never change Windows login behaviour as a side effect of a restore.
        profile.settings.launch_on_startup = system::is_launch_on_startup();
        let mut next_id = self.next_id;
        for item in &mut profile.downloads {
            // Late events (for example, a paused worker) must not target an
            // imported row. Keep the current session's private rows and IDs.
            item.id = next_id;
            next_id = next_id.checked_add(1).ok_or("Download ID limit reached.")?;
        }
        let dir = state::app_data_dir();
        let recovery = dir.join("Backups");
        fs::create_dir_all(&recovery).map_err(|e| format!("Cannot create a recovery folder. {e}"))?;
        let path = recovery.join(filename("Before-restore"));
        Profile::snapshot(&self.settings, &self.downloads).write(&path)?;
        let settings = encode(&profile.settings)?;
        let downloads = encode(&profile.downloads)?;
        install_pair(&dir, settings.as_bytes(), downloads.as_bytes())
            .map_err(|e| format!("Restore failed. {e} Your recovery copy is at {}", path.display()))?;

        self.settings = profile.settings;
        self.downloads.retain(|item| item.private);
        self.downloads.extend(profile.downloads);
        self.next_id = next_id;
        self.selection.clear();
        self.selected_id = None;
        self.reveal_row = None;
        self.selected_category = CategoryFilter::All;
        self.status_filter = None;
        self.library_query.clear();
        self.search_query.clear();
        self.progress_windows.clear();
        self.progress_front = None;
        self.show_complete_dialog = None;
        self.schedule_dialog = None;
        self.duplicates = None;
        self.covers.clear();
        self.file_hashes.clear();
        self.queue_did_work.clear();
        self.queue_last_start.clear();
        self.queue_skip.clear();
        self.helpers = Default::default();
        self.recovery = Default::default();
        self.retry_not_before.clear();
        self.sync_fresh.clear();
        self.sync_tally.clear();
        self.scheduler_queue = MAIN_QUEUE;
        self.scheduler_last_minute = None;
        self.power_checked = None;
        self.limit_dialog = None;
        self.limit_ignored_until = None;
        self.statistics = Default::default();
        self.clipboard_watcher.set_enabled(self.settings.monitor_clipboard);
        self.clipboard_watcher.set_file_types(&self.settings.file_types_extensions);
        Category::set_user_categories(&self.settings.user_categories);
        Category::set_custom_types(&self.settings.category_types);
        crate::core::parts::set_parts_root(Some(self.settings.temp_dir.clone()));
        self.apply_speed_limit(true);
        self.apply_theme(ctx);
        Ok(path)
    }
}

#[derive(Default)]
pub(super) struct Dialog {
    work: Option<Job<Outcome>>,
    preview: Option<Box<Profile>>,
    arm: bool,
    confirmed: bool,
    message: Option<Result<String, String>>,
}

enum Outcome {
    Written(PathBuf),
    Preview(Box<Profile>),
}

pub(super) fn render(app: &mut KlippoApp, ctx: &Context) {
    let Some(mut dialog) = app.backup.take() else { return };
    if let Some(result) = dialog.work.as_ref().and_then(Job::poll) {
        dialog.work = None;
        match result {
            Ok(Outcome::Written(path)) => dialog.message = Some(Ok(format!("Backup saved to {}", path.display()))),
            Ok(Outcome::Preview(profile)) => dialog.preview = Some(profile),
            Err(error) => dialog.message = Some(Err(error)),
        }
    }
    let mut open = true;
    let mut restore = false;
    let mut close = false;
    dialog_window("Backup and restore", ctx, 516.).open(&mut open).show(ctx, |ui| {
        ui.set_width(516.);
        ui.strong("Settings and download history");
        note(ui, "Protected for this Windows account. Includes saved logins and links. Private entries, downloaded files and unfinished file parts stay out of the backup.");
        ui.separator();
        if dialog.work.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Checking the backup…");
            });
        } else if let Some(profile) = &dialog.preview {
            let date = chrono::DateTime::from_timestamp(profile.created, 0).unwrap().with_timezone(&Local);
            ui.label(format!("Saved {}  ·  {} downloads  ·  {} queues", date.format("%d %b %Y %H:%M"), profile.downloads.len(), profile.settings.queues.len()));
            let count = app.downloads.iter().filter(|d| !d.private).count();
            ui.label(format!("This will replace your settings and {count} current history entries. Files on disk and private rows will stay in place."));
            note(ui, "A recovery backup is saved first. Restored transfers start paused. Review saved paths and only restore your own backups.");
            let timers = profile.downloads.iter().any(|d| d.schedule.is_some())
                || profile.settings.queues.iter().any(|q| q.start_enabled || q.repeat_enabled || q.start_on_startup);
            if timers {
                ui.checkbox(&mut dialog.arm, "Restore scheduled starts and queue timers");
                note(ui, "Missed starts may run immediately when enabled. Leave unchecked to clear individual starts and disable automatic queues.");
            }
            ui.checkbox(&mut dialog.confirmed, "Replace my current settings and history");
            let blocked = app.restore_blocker();
            if let Some(message) = blocked { note(ui, message); }
            ui.horizontal(|ui| {
                if primary_button(ui, dialog.confirmed && blocked.is_none(), "Restore backup").clicked() {
                    restore = true;
                }
                if ui.button("Cancel").clicked() {
                    dialog.preview = None;
                    dialog.confirmed = false;
                    dialog.arm = false;
                }
            });
        } else {
            let count = app.downloads.iter().filter(|d| !d.private).count();
            ui.label(format!("{count} history entries  ·  {} queues", app.settings.queues.len()));
            if let Some(reason) = privacy::warning() { note(ui, reason); }
            if app.settings_backup.is_some() { note(ui, "Finish editing Settings before creating a backup."); }
            ui.horizontal(|ui| {
                if primary_button(ui, !privacy::locked() && app.settings_backup.is_none(), "Create backup…").clicked() {
                    if let Some(mut path) = rfd::FileDialog::new().add_filter("Klippo backup", &[EXT]).set_file_name(filename("Klippo")).save_file() {
                        if !path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case(EXT)) { path.set_extension(EXT); }
                        let mut snapshot = Profile::snapshot(&app.settings, &app.downloads);
                        dialog.message = None;
                        dialog.work = Some(Job::start(ctx, "backup", move |_| async move {
                            snapshot.write(&path)?;
                            Ok(Outcome::Written(path))
                        }));
                    }
                }
                if ui.button("Choose backup…").clicked() {
                    if let Some(path) = rfd::FileDialog::new().add_filter("Klippo backup", &[EXT]).pick_file() {
                        dialog.message = None;
                        dialog.arm = false;
                        dialog.confirmed = false;
                        dialog.work = Some(Job::start(ctx, "preview-backup", move |_| async move {
                            Profile::read(&path).map(Box::new).map(Outcome::Preview)
                        }));
                    }
                }
                let folder = state::app_data_dir().join("Backups");
                if folder.is_dir() && ui.button("Recovery copies").clicked() {
                    system::open_file(&folder);
                }
            });
        }
        if let Some(result) = &dialog.message {
            let look = super::theme::current(ui.ctx());
            let (message, color) = match result { Ok(s) => (s, look.success), Err(s) => (s, look.danger) };
            ui.add(egui::Label::new(egui::RichText::new(message).color(color)).wrap().selectable(true));
        }
        if dialog.preview.is_none() && dialog.work.is_none() && ui.button("Close").clicked() { close = true; }
    });
    if restore {
        if let Some(profile) = dialog.preview.take() {
            dialog.message = Some(
                app.restore_profile(*profile, dialog.arm, ctx)
                    .map(|path| format!("Settings and history restored. Recovery copy saved to {}", path.display())),
            );
        }
    }
    if open && !close || dialog.work.is_some() {
        app.backup = Some(dialog);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::schedule::Schedule;

    fn item(id: u64) -> DownloadItem {
        serde_json::from_value(serde_json::json!({
            "id":id,"url":"https://media.example.org/clip.mp4","filename":"clip.mp4","save_path":"clip.mp4","category":"Video",
            "status":"Downloading","downloaded_bytes":99,"speed_bps":5.,"date_added":"","resumable":true,"connections":2,"segments":[]
        }))
        .unwrap()
    }

    #[test]
    fn snapshots_exclude_private_rows_and_unsaved_passwords_and_suspend_transfers() {
        let settings = AppSettings { dialup_save_pass: false, dialup_pass: "do-not-back-up".into(), ..Default::default() };
        let mut secret = item(2);
        secret.private = true;
        let mut pending = item(3);
        pending.status = DownloadStatus::Verifying;
        let mut profile = Profile::snapshot(&settings, &[item(1), secret, pending]);
        profile.validate().unwrap();
        assert_eq!(profile.downloads.len(), 2);
        assert_eq!(profile.downloads[0].status, DownloadStatus::Paused);
        assert_eq!(profile.downloads[1].status, DownloadStatus::Blocked);
        assert!(profile.settings.dialup_pass.is_empty());
        assert_eq!(settings.dialup_pass, "do-not-back-up");
        profile.downloads[0].schedule = Some(Schedule { at: 3000, wake: true });
        profile.settings.queues[0].start_enabled = true;
        profile.disable_timers();
        assert!(profile.downloads[0].schedule.is_none());
        assert!(!profile.settings.queues[0].start_enabled);
        profile.downloads[0].id = 3;
        assert!(profile.validate().is_err());
        profile.downloads[0].id = 1;
        profile.version += 1;
        assert!(profile.validate().is_err());
    }

    #[test]
    fn pair_restore_handles_a_locked_second_target() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let settings = dir.join("settings.json");
        let list = dir.join("downloads.json");
        fs::create_dir(&list).unwrap();
        assert!(install_pair(dir, b"updated", b"history").is_err());
        assert!(!settings.exists());
        fs::write(&settings, b"original").unwrap();
        assert!(install_pair(dir, b"updated", b"history").is_err());
        assert_eq!(fs::read(&settings).unwrap(), b"original");
        fs::remove_dir(&list).unwrap();
        fs::write(&list, b"before").unwrap();
        install_pair(dir, b"updated", b"history").unwrap();
        assert_eq!(fs::read(&settings).unwrap(), b"updated");
        assert_eq!(fs::read(&list).unwrap(), b"history");
    }

    #[cfg(windows)]
    #[test]
    fn protected_backup_round_trip_rejects_damage_and_plaintext_without_locking_profile() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("Klippo.klippobackup");
        let mut profile = Profile::snapshot(&AppSettings::default(), &[item(1)]);
        profile.write(&path).unwrap();
        assert!(profile.write(&path).is_err());
        let mut bytes = fs::read_to_string(&path).unwrap();
        assert!(!bytes.contains("media.example.org"));
        let restored = Profile::read(&path).unwrap();
        assert_eq!(restored.downloads[0].url, profile.downloads[0].url);
        assert_eq!(restored.settings.max_connections, profile.settings.max_connections);
        let before = privacy::locked();
        bytes.truncate(bytes.len() - 8);
        fs::write(&path, bytes).unwrap();
        assert!(Profile::read(&path).is_err());
        fs::write(&path, serde_json::to_string(&profile).unwrap()).unwrap();
        assert!(Profile::read(&path).is_err());
        assert_eq!(privacy::locked(), before);
    }
}
