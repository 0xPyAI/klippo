use eframe::egui::{self, Context, RichText, Sense, Vec2};

use super::dialog_ui::{button, group_box, note, primary_button, right_buttons};
use super::dialog_window;
use crate::gui::state::{app_data_dir, format_bytes, KlippoApp};
use crate::gui::theme;
use crate::gui::update::{Transfer, UpdateStatus};

pub fn render_about_modal(app: &mut KlippoApp, ctx: &Context) {
    if !app.show_about_dialog {
        return;
    }
    let mut is_open = true;
    dialog_window("About Klippo", ctx, 396.0).id(egui::Id::new("about_dialog")).open(&mut is_open).resizable(false).show(ctx, |ui| {
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(48.0), Sense::hover());
            let logo = crate::gui::logo_texture(ui.ctx(), 48.0);
            ui.painter().image(logo.id(), rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
            ui.vertical(|ui| {
                ui.label(RichText::new("Klippo").font(theme::bold(22.0)));
                note(ui, concat!("Video download helper  ·  Version ", env!("CARGO_PKG_VERSION")));
            });
        });
        ui.add_space(8.0);
        group_box(ui, "Software updates", |ui| {
            update_controls(app, ctx, ui);
            ui.add_space(4.0);
            let weekly = ui
                .checkbox(&mut app.settings.check_updates_weekly, "Check for updates every week")
                .on_hover_text("Klippo asks GitHub (api.github.com) for the newest release. GitHub sees your IP address.");
            if weekly.changed() {
                app.save_settings_only();
            }
        });
        ui.add_space(6.0);
        ui.label("Klippo is free and open source. © Klippo authors.");
        ui.add_space(8.0);
        ui.separator();
        ui.horizontal(|ui| {
            if button(ui, true, "Data folder").on_hover_text(app_data_dir().display().to_string()).clicked() {
                let _ = open::that(app_data_dir());
            }
            if button(ui, true, "Help").on_hover_text("Open README.md").clicked() {
                if let Some(readme) =
                    std::env::current_exe().ok().and_then(|exe| exe.ancestors().map(|a| a.join("README.md")).find(|p| p.exists()))
                {
                    let _ = open::that(readme);
                }
            }
            right_buttons(ui, |ui| {
                if primary_button(ui, true, "Close").clicked() {
                    app.show_about_dialog = false;
                }
            });
        });
    });
    if !is_open {
        app.show_about_dialog = false;
    }
}

fn update_controls(app: &mut KlippoApp, ctx: &Context, ui: &mut egui::Ui) {
    let look = theme::current(ctx);
    match app.update_status.clone() {
        Some(UpdateStatus::Checking) => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Checking for updates…");
            });
        }
        Some(UpdateStatus::Available { version, page, installer }) => {
            ui.label(RichText::new(format!("Klippo {version} is available")).strong());
            let Some(package) = installer.filter(|_| cfg!(all(windows, target_arch = "x86_64"))) else {
                note(ui, "There is no verifiable Windows x64 installer for this release.");
                ui.horizontal(|ui| {
                    if button(ui, true, "Check again").clicked() {
                        app.check_for_update(ctx, false);
                    }
                    if ui.link("Release details").on_hover_text(&page).clicked() {
                        let _ = crate::gui::system::open_path(page);
                    }
                });
                return;
            };
            match &app.update_transfer {
                Transfer::Idle | Transfer::Failed(_) => {
                    if let Transfer::Failed(error) = &app.update_transfer {
                        ui.colored_label(look.danger, error);
                    }
                    let label = if matches!(app.update_transfer, Transfer::Idle) { "Download update" } else { "Retry download" };
                    note(ui, &format!("Windows x64  ·  {}  ·  You choose when to install.", format_bytes(package.size)));
                    ui.horizontal(|ui| {
                        if primary_button(ui, true, label).clicked() {
                            app.download_update(ctx);
                        }
                        if button(ui, true, "Check again").clicked() {
                            app.check_for_update(ctx, false);
                        }
                    });
                }
                Transfer::Fetching(job) => {
                    let bytes = job.progress();
                    let fraction = bytes as f32 / package.size as f32;
                    let text = if bytes == package.size {
                        "Verifying installer…".to_owned()
                    } else {
                        format!("{} of {}  ·  {:.0}%", format_bytes(bytes), format_bytes(package.size), fraction * 100.)
                    };
                    ui.add(egui::ProgressBar::new(fraction).desired_width(ui.available_width()).text(text));
                    ui.horizontal(|ui| {
                        if button(ui, true, "Cancel").clicked() {
                            app.update_transfer = Transfer::Idle;
                        }
                        note(ui, "You can close the About window.");
                    });
                }
                Transfer::Ready(_) => {
                    ui.colored_label(look.success, "Download complete. SHA-256 and package details match.");
                    note(ui, "Klippo will save your list and close. Select Finish in Windows Installer to reopen the app.");
                    let blocked = app.update_blocker();
                    if let Some(reason) = blocked {
                        ui.colored_label(look.warning, reason);
                    }
                    ui.horizontal(|ui| {
                        if primary_button(ui, blocked.is_none(), "Install update").clicked() {
                            app.install_update();
                        }
                        if button(ui, true, "Discard").on_hover_text("Remove the downloaded installer").clicked() {
                            app.update_transfer = Transfer::Idle;
                        }
                    });
                }
                Transfer::Approved(_) => {
                    ui.label("Closing Klippo to start Windows Installer…");
                }
            }
        }
        status => {
            if button(ui, true, "Check for updates").on_hover_text("Asks GitHub for the latest stable Klippo release").clicked() {
                app.check_for_update(ctx, false);
            }
            match status {
                Some(UpdateStatus::UpToDate) => {
                    ui.colored_label(look.success, "Klippo is up to date.");
                }
                Some(UpdateStatus::Failed(error)) => {
                    ui.colored_label(look.danger, format!("Could not check for updates. {error}"));
                }
                _ => {}
            }
        }
    }
}
