//! "Refresh download address" dialog (the list's context menu).

use eframe::egui::{self, Color32, Context, RichText};

use super::classic_ui::{button, right_buttons};
use super::dialog_window;
use crate::gui::refresh::NewAddress;
use crate::gui::state::KlippoApp;

pub fn render_refresh_modal(app: &mut KlippoApp, ctx: &Context) {
    let Some(refresh) = app.refresh.clone() else { return };
    let Some(item) = app.item(refresh.id).cloned() else {
        app.refresh = None;
        return;
    };
    let mut is_open = true;
    let mut cancel = false;
    let mut open_page = false;
    let mut use_typed = false;
    let mut agree = false;
    let mut typed = refresh.typed.clone();
    let page = item.referer.clone().filter(|r| r.starts_with("http://") || r.starts_with("https://"));

    dialog_window("Refresh download address", ctx, 460.0)
        .id(egui::Id::new("refresh_address_dialog"))
        .open(&mut is_open)
        .resizable(false)
        .show(ctx, |ui| {
            ui.set_width(460.0);
            ui.label(RichText::new(&item.filename).strong());
            ui.label(RichText::new(format!("Old address: {}", item.url)).size(11.0)).on_hover_text(&item.url);
            ui.add_space(6.0);
            ui.label(
                "A download link can stop working (it expired). Open the web page of the download and click the \
                 download link again: Klippo takes the new address and continues the download where it stopped.",
            );
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let hover = page.clone().unwrap_or_else(|| "Klippo does not know the web page of this download".to_string());
                open_page = button(ui, page.is_some(), "Open the web page").on_hover_text(hover).clicked();
            });
            ui.add_space(6.0);
            ui.label("Or paste the new address:");
            ui.horizontal(|ui| {
                let busy = refresh.checking.is_some() || refresh.mismatch.is_some();
                ui.add_enabled(!busy, egui::TextEdit::singleline(&mut typed).desired_width(360.0).hint_text("https://..."));
                use_typed = button(ui, !busy && !typed.trim().is_empty(), "Use").clicked();
            });
            ui.add_space(6.0);
            if let Some((_, address)) = &refresh.checking {
                ui.label(format!("Checking the new address: {}", short(&address.url)));
            } else if let Some((address, text)) = &refresh.mismatch {
                ui.label(RichText::new(text).color(Color32::from_rgb(179, 38, 30)));
                if let Some(name) = &address.filename {
                    ui.label(format!("The browser named the file \"{name}\"."));
                }
                ui.label("Use it anyway? The download then starts again from the beginning.");
                ui.horizontal(|ui| {
                    agree = button(ui, true, "Use it and start again").clicked();
                });
            } else {
                ui.label(RichText::new("Waiting for the new link from the browser...").italics());
            }
            if let Some(error) = &refresh.error {
                ui.label(RichText::new(error).color(Color32::from_rgb(179, 38, 30)));
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                right_buttons(ui, |ui| {
                    cancel = button(ui, true, "Cancel").clicked();
                });
            });
        });

    if cancel || !is_open {
        app.refresh = None;
        return;
    }
    if let Some(r) = app.refresh.as_mut() {
        r.typed = typed.clone();
    }
    if open_page {
        if let Some(page) = page {
            let _ = open::that(page);
        }
    }
    if use_typed {
        app.refresh_check(NewAddress::typed(&typed));
    }
    if agree {
        if let Some((address, _)) = refresh.mismatch {
            app.refresh_apply(address, true);
        }
    }
}

/// The start and the end of a long address.
fn short(url: &str) -> String {
    let chars: Vec<char> = url.chars().collect();
    if chars.len() <= 70 {
        return url.to_string();
    }
    let head: String = chars[..45].iter().collect();
    let tail: String = chars[chars.len() - 20..].iter().collect();
    format!("{head}...{tail}")
}
