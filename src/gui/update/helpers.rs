//! Optional Windows video tools. The weekly check only updates programs that
//! the user has already installed here. A manual path always wins.
mod package;

use eframe::egui;
use package::Package;

use crate::core::video::tools::managed::Tool;
use crate::gui::{
    state::{app_data_dir, format_bytes, AppSettings, KlippoApp},
    system, theme,
    video::job::Job,
    views::{
        dialog_ui::{button, note, primary_button, right_buttons},
        dialog_window,
    },
};

const SUPPORTED: bool = cfg!(all(windows, target_arch = "x86_64"));

enum Phase {
    Idle,
    Checking(Job<Package>),
    Available(Package),
    Installing(Package, Job<tempfile::TempDir>),
    Current,
    Installed,
    Failed(String),
}

struct Row {
    tool: Tool,
    current: Option<String>,
    phase: Phase,
    automatic: bool,
}

fn manual_path(settings: &AppSettings, tool: Tool) -> bool {
    let path = match tool {
        Tool::YtDlp => &settings.video.extractor,
        Tool::Ffmpeg => &settings.video.ffmpeg,
    };
    !path.trim().trim_matches('"').is_empty()
}

impl Row {
    fn new(tool: Tool) -> Self {
        Self { tool, current: None, phase: Phase::Idle, automatic: false }
    }

    fn busy(&self) -> bool {
        matches!(self.phase, Phase::Checking(_) | Phase::Installing(_, _))
    }

    fn detect(&mut self) {
        self.current = self.tool.installed(&app_data_dir()).map(|i| i.version);
    }

    fn check(&mut self, app: &KlippoApp, ctx: &egui::Context, automatic: bool) {
        if !SUPPORTED || self.busy() {
            return;
        }
        self.detect();
        if automatic && (self.current.is_none() || manual_path(&app.settings, self.tool)) {
            return;
        }
        self.automatic = automatic;
        let tool = self.tool;
        self.phase = if system::test_log(&format!("check video tool {}", tool.label())) {
            Phase::Failed("Video tool checks are disabled in test mode.".into())
        } else {
            let options = app.page_request_options(&tool.api());
            Phase::Checking(Job::start(ctx, "tool-check", move |_| Package::latest(tool, options)))
        };
    }

    fn install(&mut self, app: &KlippoApp, ctx: &egui::Context, package: Package) {
        if !SUPPORTED || self.tool != package.tool || system::test_log(&format!("install video tool {}", self.tool.label())) {
            self.phase = Phase::Failed("The tool cannot be installed in this session.".into());
            return;
        }
        let profile = app_data_dir();
        let options = app.page_request_options(&package.url());
        let next = package.clone();
        let job = Job::start(ctx, "tool-install", move |progress| async move { next.fetch(&profile, &options, &progress).await });
        self.phase = Phase::Installing(package, job);
    }

    fn poll(&mut self, app: &mut KlippoApp, ctx: &egui::Context) {
        if self.automatic && self.busy() {
            let saved = app.settings_backup.as_ref().unwrap_or(&app.settings);
            if !saved.update_video_tools || manual_path(saved, self.tool) {
                self.phase = Phase::Idle;
                return;
            }
        }
        let profile = app_data_dir();
        match &self.phase {
            Phase::Checking(job) => {
                let Some(result) = job.poll() else { return };
                match result {
                    Err(error) => self.phase = Phase::Failed(error),
                    Ok(p) if self.current.as_ref().is_some_and(|v| !super::is_newer(&p.version, v)) => self.phase = Phase::Current,
                    Ok(p) if self.automatic => self.install(app, ctx, p),
                    Ok(p) => self.phase = Phase::Available(p),
                }
            }
            Phase::Installing(package, job) => {
                let Some(staged) = job.poll() else { return };
                let version = package.version.clone();
                // Cancellation simply drops the staged directory. Publish only
                // from this live controller, never from a detached worker.
                let result = staged.and_then(|staged| {
                    let current = self.tool.installed(&profile).map(|i| i.version);
                    if current != self.current || current.is_some_and(|v| !super::is_newer(&version, &v)) {
                        return Err("The installed version changed. Check again.".into());
                    }
                    self.tool.activate(&profile, &version, staged).map_err(|e| format!("Could not activate the new tool. {e}"))
                });
                match result {
                    Ok(()) => {
                        self.current = Some(version.clone());
                        self.phase = Phase::Installed;
                        app.set_status(format!("{} {version} installed.", self.tool.label()));
                        ctx.data_mut(|data| {
                            let revision = data.get_temp_mut_or_default::<u64>(egui::Id::new("video_tool_revision"));
                            *revision = revision.wrapping_add(1);
                        });
                    }
                    Err(e) => self.phase = Phase::Failed(e),
                }
            }
            _ => return,
        }
        if self.automatic && matches!(self.phase, Phase::Failed(_)) {
            app.set_status(format!("{} update failed. See Tasks > Video tools.", self.tool.label()));
        }
    }

    fn show(&mut self, app: &KlippoApp, ui: &mut egui::Ui) {
        let look = theme::current(ui.ctx());
        let tool = self.tool;
        let label = tool.label();
        ui.push_id(label, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(label).font(theme::semibold(16.)));
                let current = self.current.as_ref().map_or_else(|| "No Klippo copy".to_owned(), |v| format!("Installed  ·  {v}"));
                note(ui, &current);
            });
            note(
                ui,
                match tool {
                    Tool::YtDlp => "Find formats and playlists  ·  yt-dlp/yt-dlp",
                    Tool::Ffmpeg => "Convert, preview and check videos  ·  Includes FFprobe  ·  GyanD/codexffmpeg",
                },
            );
            if manual_path(&app.settings, tool) {
                ui.colored_label(look.warning, "Your manual path stays active. Choose Auto in Video streams to use the Klippo copy.");
            }
            ui.horizontal_wrapped(|ui| {
                if let Phase::Available(p) = &self.phase {
                    let action = if self.current.is_some() { "Update" } else { "Install" };
                    let text = format!("{action} {}  ·  {}", p.version, format_bytes(p.size));
                    if primary_button(ui, true, &text).on_hover_text(p.url()).clicked() {
                        self.automatic = false;
                        self.install(app, ui.ctx(), p.clone());
                    }
                }
                match &self.phase {
                    Phase::Checking(_) => {
                        ui.spinner();
                        ui.label("Checking the latest release…");
                    }
                    Phase::Installing(package, job) => {
                        let bytes = job.done() as u64;
                        let caption = if bytes >= package.size {
                            "Verifying and preparing files…".to_string()
                        } else {
                            format!("{} of {}", format_bytes(bytes), format_bytes(package.size))
                        };
                        ui.add(egui::ProgressBar::new(bytes as f32 / package.size as f32).desired_width(290.).text(caption));
                    }
                    Phase::Current => {
                        ui.colored_label(look.success, "Up to date");
                    }
                    Phase::Installed => {
                        ui.colored_label(look.success, "Installed and verified");
                    }
                    _ => {}
                }
                if self.busy() {
                    if button(ui, true, "Cancel").clicked() {
                        self.phase = Phase::Idle;
                    }
                } else {
                    let action = if self.current.is_some() { "Check for updates" } else { "Find latest version" };
                    if button(ui, SUPPORTED, action).clicked() {
                        self.check(app, ui.ctx(), false);
                    }
                }
            });
            if let Phase::Failed(error) = &self.phase {
                ui.colored_label(look.danger, error);
            }
        });
    }
}

pub(crate) struct Manager {
    pub(crate) open: bool,
    shown: bool,
    rows: [Row; 2],
}

impl Default for Manager {
    fn default() -> Self {
        Self { open: false, shown: false, rows: Tool::ALL.map(Row::new) }
    }
}

impl Manager {
    pub(crate) fn busy(&self) -> bool {
        self.rows.iter().any(Row::busy)
    }
}

fn auto_due(settings: &AppSettings, now: u64) -> bool {
    settings.update_video_tools
        && (settings.video_tools_checked > now || now.saturating_sub(settings.video_tools_checked) >= super::CHECK_EVERY_SECS)
}

impl KlippoApp {
    pub(crate) fn video_tools_tick(&mut self, ctx: &egui::Context) {
        let now = super::unix_now();
        let due = SUPPORTED
            && self.settings_backup.is_none()
            && auto_due(&self.settings, now)
            && !self.helpers.busy()
            && !self.update_transfer.in_progress();
        if !due && !self.helpers.busy() {
            return;
        }
        let mut manager = std::mem::take(&mut self.helpers);
        if due {
            self.settings.video_tools_checked = now;
            self.save_downloads();
            for row in &mut manager.rows {
                row.check(self, ctx, true);
            }
        }
        for row in &mut manager.rows {
            row.poll(self, ctx);
        }
        self.helpers = manager;
    }
}

pub(crate) fn render(app: &mut KlippoApp, ctx: &egui::Context) {
    if !app.helpers.open {
        app.helpers.shown = false;
        return;
    }
    let mut manager = std::mem::take(&mut app.helpers);
    if !manager.shown {
        for row in &mut manager.rows {
            if !row.busy() {
                row.detect();
            }
        }
        manager.shown = true;
    }
    let mut open = true;
    dialog_window("Video tools", ctx, 512.).open(&mut open).show(ctx, |ui| {
        ui.set_width(512.);
        note(ui, "Install a private copy for Klippo. Your other installations and Windows PATH stay unchanged.");
        if !SUPPORTED {
            ui.colored_label(theme::current(ctx).warning, "Managed tools require Windows x64. Choose a local program in Video streams.");
        }
        for row in &mut manager.rows {
            ui.add_space(6.);
            ui.separator();
            row.show(app, ui);
        }
        ui.separator();
        if ui
            .add_enabled(SUPPORTED, egui::Checkbox::new(&mut app.settings.update_video_tools, "Automatically update Klippo copies weekly"))
            .changed()
        {
            app.settings.video_tools_checked = 0;
            if let Some(backup) = &mut app.settings_backup {
                backup.update_video_tools = app.settings.update_video_tools;
                backup.video_tools_checked = 0;
            }
            app.save_downloads();
        }
        note(ui, "Checks contact GitHub. Klippo verifies the published SHA-256 checksum before switching versions.");
        ui.horizontal(|ui| {
            if manager.busy() {
                note(ui, "Closing this window keeps the update running.");
            }
            right_buttons(ui, |ui| {
                if button(ui, true, "Close").clicked() {
                    manager.open = false;
                }
            });
        });
    });
    manager.open &= open;
    app.helpers = manager;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn automatic_updates_are_opt_in_and_at_most_weekly() {
        let mut settings: AppSettings = serde_json::from_str("{}").unwrap();
        let now = 1_797_000_000;
        assert!(!auto_due(&settings, now));
        settings.update_video_tools = true;
        assert!(auto_due(&settings, now));
        settings.video_tools_checked = now;
        assert!(!auto_due(&settings, now + super::super::CHECK_EVERY_SECS - 1));
        assert!(auto_due(&settings, now + super::super::CHECK_EVERY_SECS));
        settings.video.ffmpeg = "custom.exe".into();
        assert!(manual_path(&settings, Tool::Ffmpeg));
        assert!(!manual_path(&settings, Tool::YtDlp));
    }
}
