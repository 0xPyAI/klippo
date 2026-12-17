use eframe::egui::{self, Context, RichText, Sense, Vec2};

use super::dialog_window;
use super::classic_ui::{button, group_box};
use crate::gui::state::{app_data_dir, KlippoApp};
use crate::gui::update::UpdateStatus;

const NOTICE: &str = "Klippo is an independent download manager modeled on the look and behavior of \
                      a classic download manager. It is not made by Tonec FZE and contains none of its code or images.";

/// Laid out like a classic download manager's "About" dialog.
pub fn render_about_modal(app: &mut KlippoApp, ctx: &Context) {
    if !app.show_about_dialog {
        return;
    }
    let mut is_open = true;
    dialog_window("About Klippo", ctx, 348.0)
        .id(egui::Id::new("about_dialog"))
        .open(&mut is_open)
        .resizable(false)
        .show(ctx, |ui| {
            ui.set_width(348.0);
            ui.set_max_width(348.0);
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(44.0), Sense::hover());
                let logo = crate::gui::logo_texture(ui.ctx(), 44.0);
                ui.painter().image(logo.id(), rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
                ui.vertical(|ui| {
                    ui.label(RichText::new("Klippo").size(22.0));
                    ui.label(format!("Version: {}", env!("CARGO_PKG_VERSION")));
                });
            });
            ui.vertical_centered(|ui| {
                let checking = matches!(app.update_status, Some(UpdateStatus::Checking));
                if button(ui, !checking, "Check for Update").on_hover_text("Asks GitHub for the newest Klippo release").clicked() {
                    app.check_for_update(ctx, false);
                }
                match app.update_status.clone() {
                    Some(UpdateStatus::Checking) => {
                        ui.label("Asking GitHub for the newest version...");
                    }
                    Some(UpdateStatus::UpToDate) => {
                        ui.label(format!("Klippo {} is the newest version.", env!("CARGO_PKG_VERSION")));
                    }
                    Some(UpdateStatus::Available { version, page }) => {
                        ui.label(RichText::new(format!("Klippo {version} is available.")).strong());
                        if ui.link("Open the download page").on_hover_text(&page).clicked() {
                            let _ = open::that(&page);
                        }
                    }
                    Some(UpdateStatus::Failed(error)) => {
                        ui.label(RichText::new(format!("Klippo could not check: {error}")).color(egui::Color32::from_rgb(179, 38, 30)));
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
            group_box(ui, "This product is licensed to:", |ui| {
                ui.label("Everyone: free and open-source software");
                ui.add_space(30.0);
            });
            ui.add_space(6.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::ScrollArea::vertical().max_height(80.0).show(ui, |ui| ui.label(NOTICE));
            });
            ui.add_space(4.0);
            egui::Grid::new("about_links").num_columns(2).spacing([40.0, 4.0]).show(ui, |ui| {
                ui.label("Data folder:");
                if ui.link("Open").on_hover_text(app_data_dir().display().to_string()).clicked() {
                    let _ = open::that(app_data_dir());
                }
                ui.end_row();
                ui.label("Help:");
                if ui.link("README.md").clicked() {
                    if let Some(readme) = std::env::current_exe().ok().and_then(|exe| exe.ancestors().map(|a| a.join("README.md")).find(|p| p.exists())) {
                        let _ = open::that(readme);
                    }
                }
                ui.end_row();
            });
            ui.add_space(4.0);
            ui.label("Copyright © Klippo authors.");
            ui.add_space(6.0);
            ui.vertical_centered(|ui| {
                if button(ui, true, "Close").clicked() {
                    app.show_about_dialog = false;
                }
            });
        });
    if !is_open {
        app.show_about_dialog = false;
    }
}
