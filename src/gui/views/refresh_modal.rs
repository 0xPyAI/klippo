//! Resolve a new video session or validate a replacement file link.
use eframe::egui::{self, Context, RichText};

use super::dialog_ui::{button, note, page_header, primary_button, right_buttons};
use super::dialog_window;
use crate::gui::{
    refresh::{self, NewAddress},
    state::{DownloadKind, KlippoApp},
    theme,
};

pub fn render_refresh_modal(app: &mut KlippoApp, ctx: &Context) {
    let Some(id) = app.refresh.as_ref().map(|r| r.id) else {
        return;
    };
    let Some(item) = app.item(id).filter(|i| refresh::refreshable(i)) else {
        app.refresh = None;
        return;
    };
    let page = refresh::page_for(item);
    let youtube = item.kind == DownloadKind::Youtube;
    let stream = item.kind == DownloadKind::Hls;
    let private = item.private;
    let filename = item.filename.clone();
    let is_video = stream || youtube || !item.media.is_empty();
    let problem = item.error_message.as_deref() == Some(crate::core::video::resume::CHANGED);
    let flaticon = crate::core::http::flaticon_icon(&item.url).is_some();
    let browser_file = item.error_message.as_deref().is_some_and(refresh::browser_error);
    let Some(r) = app.refresh.as_mut() else {
        return;
    };
    r.poll();
    let mut open = true;
    let mut cancel = false;
    let mut lookup = None;
    let mut address = None;
    let mut agree = None;
    let look = theme::current(ctx);

    let dialog = dialog_window("Refresh download address", ctx, 512.).id(egui::Id::new("refresh_address_dialog")).open(&mut open);
    dialog.show(ctx, |ui| {
        ui.set_width(512.);
        ui.spacing_mut().item_spacing.y = 8.;
        page_header(ui, crate::gui::icons::PageIcon::Web, if is_video { "Refresh video link" } else { "Refresh download link" });
        ui.add(egui::Label::new(RichText::new(&filename).font(theme::semibold(14.))).truncate()).on_hover_text(&filename);
        if let Some((replacement, reason)) = &r.mismatch {
            ui.colored_label(look.warning, reason);
            if !replacement.label().is_empty() {
                note(ui, &replacement.label());
            }
            ui.label("Start over with this link? Klippo will discard the saved parts and keep the original filename.");
            ui.horizontal(|ui| {
                if button(ui, true, "Use link and start over").clicked() {
                    agree = Some(replacement.clone());
                }
            });
            if ui.link("Choose another link").clicked() {
                r.mismatch = None;
                r.error = None;
                r.restart = false;
            }
        } else {
            let busy = r.busy();
            if flaticon {
                ui.label(crate::core::http::FLATICON_HELP);
                note(ui, "Capture the file again with the updated Klippo extension. The import creates a separate entry.");
            } else if youtube {
                ui.label("Play this video again. Use the Klippo button and choose the original quality and audio.");
            } else if stream {
                ui.label("Recheck the page, paste a new playlist link, or capture this video with the Klippo button.");
            } else if browser_file {
                ui.label("Use the final download button on the original page. Enable Always finish in browser in the Klippo extension to import the completed file.");
                note(ui, "A browser import creates a separate entry. To resume this entry, paste a fresh direct file link below.");
            } else {
                ui.label("Get a new link from the original page or paste it below. Klippo will check the file before resuming.");
            }
            if private {
                note(ui, "Use a private browser window for this download.");
            }
            if let Some(page) = &page {
                ui.horizontal(|ui| {
                    if !flaticon && !youtube && is_video && button(ui, !busy, "Check source again").clicked() {
                        lookup = Some(page.clone());
                    }
                    if private {
                        if button(ui, true, "Copy page link").clicked() {
                            ui.ctx().copy_text(page.clone());
                        }
                    } else if button(ui, true, "Open source page").on_hover_text(page).clicked() {
                        let _ = open::that(page);
                    }
                });
            }
            if !flaticon && !youtube {
                ui.horizontal(|ui| {
                    let hint = if stream { "New video page or playlist URL" } else { "New file link" };
                    let input = ui.add_enabled(
                        !busy,
                        egui::TextEdit::singleline(&mut r.typed).margin(theme::EDIT_MARGIN).desired_width(365.).hint_text(hint),
                    );
                    if input.changed() {
                        r.error = None;
                        r.choices.clear();
                    }
                    let valid = crate::core::video::web_url(&r.typed).is_some();
                    let click = primary_button(ui, !busy && valid, if stream { "Find formats" } else { "Check link" }).clicked();
                    if click || (!busy && valid && input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                        if stream {
                            lookup = Some(r.typed.trim().to_string());
                        } else {
                            address = Some(NewAddress::typed(&r.typed));
                        }
                    }
                });
            }
            if busy {
                ctx.request_repaint_after(std::time::Duration::from_millis(150));
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Checking the source…");
                });
            } else if !r.choices.is_empty() {
                ui.label("Select the original video and format");
                egui::ScrollArea::vertical().max_height(136.).show(ui, |ui| {
                    for (i, choice) in r.choices.iter().enumerate() {
                        if ui
                            .add(egui::Button::new(choice.label()).selected(r.selected == i).truncate())
                            .on_hover_text(choice.label())
                            .clicked()
                        {
                            r.selected = i;
                        }
                    }
                });
                if primary_button(ui, true, "Use selected format").clicked() {
                    address = r.choices.get(r.selected).cloned();
                }
            } else if !flaticon {
                note(ui, "Waiting for a matching link from the browser…");
            }
            if problem {
                ui.colored_label(look.warning, "The saved parts could not be matched. Try the original format or select Start over.");
            }
            if let Some(error) = &r.error {
                ui.colored_label(look.danger, error);
            }
            if !flaticon {
                ui.add_enabled(!busy, egui::Checkbox::new(&mut r.restart, "Start over with the new link (asks first)"));
            }
        }
        ui.separator();
        ui.horizontal(|ui| right_buttons(ui, |ui| cancel = button(ui, true, "Cancel").clicked()));
        cancel |= ui.input(|i| i.key_pressed(egui::Key::Escape));
    });
    if cancel || !open {
        app.refresh = None;
    } else if let Some(address) = agree {
        app.refresh_apply(address, true);
    } else if let Some(page) = lookup {
        app.lookup_video(page, ctx);
    } else if let Some(address) = address {
        app.refresh_check(address);
    }
}
