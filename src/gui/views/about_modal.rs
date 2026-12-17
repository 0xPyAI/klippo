use eframe::egui::{self, Context, RichText, Sense, Vec2};

use super::dialog_ui::{button, group_box, note, primary_button, right_buttons};
use super::dialog_window;
use crate::gui::state::{app_data_dir, KlippoApp};
use crate::gui::theme;
use crate::gui::update::UpdateStatus;

pub fn render_about_modal(app: &mut KlippoApp, ctx: &Context) {
    if !app.show_about_dialog {
        return;
    }
    let mut is_open = true;
    dialog_window("About Klippo", ctx, 396.0).id(egui::Id::new("about_dialog")).open(&mut is_open).resizable(false).show(ctx, |ui| {
        let look = theme::current(ctx);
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
            let checking = matches!(app.update_status, Some(UpdateStatus::Checking));
            if button(ui, !checking, "Check for updates").on_hover_text("Asks GitHub for the newest Klippo release").clicked() {
                app.check_for_update(ctx, false);
            }
            match app.update_status.clone() {
                Some(UpdateStatus::Checking) => {
                    ui.label("Checking GitHub for updates…");
                }
                Some(UpdateStatus::UpToDate) => {
                    ui.colored_label(look.success, "Klippo is up to date.");
                }
                Some(UpdateStatus::Available { version, page }) => {
                    ui.label(RichText::new(format!("Klippo {version} is available.")).strong());
                    if ui.link("Open the download page").on_hover_text(&page).clicked() {
                        let _ = open::that(&page);
                    }
                }
                Some(UpdateStatus::Failed(error)) => {
                    ui.colored_label(look.danger, format!("Could not check for updates. {error}"));
                }
                None => {}
            }
            let weekly = ui
                .checkbox(&mut app.settings.check_updates_weekly, "Check for updates every week")
                .on_hover_text("Klippo asks GitHub (api.github.com) for the newest release. GitHub sees your IP address.");
            if weekly.changed() {
                app.save_settings_only();
            }
        });
        ui.add_space(6.0);
        ui.label("Klippo is free and open source. © Klippo authors.");
        note(ui, "Klippo is an independent project with no affiliation to Tonec FZE. It uses none of Tonec's code or images.");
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
