use eframe::egui::{self, Context, Sense, Stroke, Vec2};

use super::controls::{progress_track, status_color};
use super::dialog_ui::{button, list_view, note, primary_button, right_buttons, tab_page, tabs};
use super::dialog_window_offset;
use crate::gui::state::{format_bytes, DownloadKind, DownloadStatus, KlippoApp};
use crate::gui::{icons, theme};

enum ProgressAction {
    Preview(u64),
    Refresh(u64),
    Pause(u64),
    Resume(u64),
    Cancel(u64),
    StopRepair(u64),
    Hide(u64),
    SetLimit(u64, u64),
    /// "Remember the speed limit for this server".
    Remember(u64, bool),
}

/// One "Download progress" window per open download.
pub fn render_progress_windows(app: &mut KlippoApp, ctx: &Context) {
    let ids = app.progress_windows.clone();
    let mut actions: Vec<ProgressAction> = Vec::new();

    for (index, id) in ids.into_iter().enumerate() {
        let Some(item) = app.item(id) else {
            app.hide_progress_window(id);
            continue;
        };
        let frac = item.progress_fraction();
        let refresh_first = crate::gui::refresh::recommend_refresh(item);
        let title = if let Some(step) = item.chapter_progress() {
            format!("{step} · {}", item.filename)
        } else if item.total_size.is_some() {
            format!("{:.0}% {}", frac * 100.0, item.filename)
        } else {
            item.filename.clone()
        };

        let mut is_open = true;
        let limit_key = egui::Id::new(("progress_limit", id));
        // "Hide details" folds the connection list away.
        let details_key = egui::Id::new(("progress_details", id));
        let mut details: bool = ctx.data_mut(|d| *d.get_temp_mut_or_insert_with(details_key, || true));
        let mut limit_kbps: u64 = ctx.data_mut(|d| {
            *d.get_temp_mut_or_insert_with(limit_key, || if item.speed_limit_kbps > 0 { item.speed_limit_kbps } else { 512 })
        });
        let mut limit_on = item.speed_limit_kbps > 0;
        let server = crate::gui::state::server_of(&item.url);
        let mut remember = server.as_ref().is_some_and(|s| app.settings.server_speed_limits.contains_key(s));

        let tab_key = egui::Id::new(("progress_tab", id));
        let mut tab: u8 = ctx.data(|d| d.get_temp(tab_key)).unwrap_or(0);
        let mut show_complete = app.settings.show_complete_window;
        dialog_window_offset(title, ctx, index, 504.0)
            // The title changes every frame; a fixed id keeps position and size.
            .id(egui::Id::new(("progress_window", id)))
            .open(&mut is_open)
            .resizable(false)
            .default_width(504.0)
            .minimizable(true)
            .bring_to_front(app.progress_front == Some(id))
            .show(ctx, |ui| {
                ui.set_width(504.);
                let look = theme::current(ui.ctx());
                let color = status_color(&look, item.status);
                ui.horizontal(|ui| {
                    if let Some(texture) = app.covers.item(app, ui.ctx(), item) {
                        let (r, _) = ui.allocate_exact_size(Vec2::new(75., 42.), Sense::hover());
                        crate::gui::video::covers::paint(ui, r, &texture);
                    } else {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(42.), Sense::hover());
                        icons::file_tile(ui.painter(), r, item.category, &look);
                    }
                    ui.add_space(5.);
                    ui.vertical(|ui| {
                        ui.add(egui::Label::new(egui::RichText::new(&item.filename).font(theme::semibold(16.))).truncate())
                            .on_hover_text(&item.filename);
                        let link = crate::gui::state::display_link(&item.url, item.private);
                        ui.add(egui::Label::new(egui::RichText::new(&link).color(look.text_secondary)).truncate())
                            .on_hover_text(link);
                    });
                });
                ui.add_space(8.);
                ui.horizontal(|ui| {
                    let label = item.display_status();
                    ui.label(egui::RichText::new(label).font(theme::semibold(13.)).color(color));
                    right_buttons(ui, |ui| {
                        if item.saving_chapters() {
                            ui.label(egui::RichText::new("Saving selected clips").color(look.text_secondary));
                            return;
                        }
                        if item.total_size.is_some_and(|size| size > 0) {
                            ui.label(egui::RichText::new(format!("{:.1}%", frac * 100.)).font(theme::semibold(14.)).color(color));
                        }
                        let bytes = format_bytes(item.downloaded_bytes);
                        let total = if item.total_size.is_some() { format!("{bytes} of {}", item.size_string()) } else { bytes };
                        ui.label(egui::RichText::new(total).color(look.text_secondary));
                    });
                });
                let (bar, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 8.), Sense::hover());
                progress_track(ui.painter(), bar, frac, color, look.progress_bg);
                if let Some(error) = item.error_message.as_deref().filter(|_| matches!(item.status, DownloadStatus::Failed | DownloadStatus::Blocked)) {
                    ui.colored_label(look.danger, error);
                    if refresh_first && !crate::gui::refresh::browser_error(error) {
                        let help = if crate::gui::refresh::browser_file(item) {
                            "On the original page, enable Always finish in browser in the Klippo extension and click Download again. The import creates a new entry."
                        } else {
                            "Get a fresh link from the source. Klippo checks it before reusing saved parts."
                        };
                        note(ui, crate::core::http::browser_download_help(&item.url).unwrap_or(help));
                    } else if !refresh_first && item.status == DownloadStatus::Failed && item.downloaded_bytes > 0 && item.resumable_transfer() {
                        note(ui, "Resume to continue from the saved parts when the connection is available.");
                    }
                }
                ui.add_space(10.);
                let mut pages = vec![(0u8, "Download status"), (1u8, "Speed limiter"), (2u8, "On completion")];
                if !item.private {
                    pages.push((3u8, "Speed graph"));
                }
                tabs(ui, &pages, &mut tab);
                tab_page(ui, 54.0, |ui| match tab {
                    0 => {
                        ui.columns(3, |columns| {
                            for (column, (label, value)) in columns.iter_mut().zip([
                                ("Download speed", item.speed_string()),
                                if item.media.live { ("Recorded", item.media.duration_text()) } else { ("Time left", item.eta_string()) },
                                ("Can resume", if item.resumable_transfer() { "Yes".into() } else { "No".into() }),
                            ]) {
                                note(column, label);
                                let value = if value.is_empty() { "—".to_owned() } else { value };
                                column.label(egui::RichText::new(value).font(theme::semibold(15.)));
                            }
                        });
                    }
                    1 => {
                        let enabled = item.kind == DownloadKind::Http;
                        ui.add_enabled_ui(enabled, |ui| {
                            let toggled = ui.checkbox(&mut limit_on, "Use speed limiter").changed();
                            let mut changed = false;
                            ui.horizontal(|ui| {
                                ui.add_space(20.0);
                                ui.label("Maximum download speed");
                                changed = ui
                                    .add_enabled(limit_on, egui::DragValue::new(&mut limit_kbps).speed(10).range(1..=1_000_000))
                                    .changed();
                                ui.label("KBytes/sec");
                            });
                            if toggled || (changed && limit_on) {
                                actions.push(ProgressAction::SetLimit(id, if limit_on { limit_kbps } else { 0 }));
                            }
                            let tip = format!("New downloads from {} get this limit", server.as_deref().unwrap_or("this server"));
                            if ui
                                .add_enabled(
                                    limit_on && server.is_some() && !item.private,
                                    egui::Checkbox::new(&mut remember, "Remember the speed limit for this server"),
                                )
                                .on_hover_text(tip)
                                .on_disabled_hover_text("Turn on the speed limiter first")
                                .changed()
                            {
                                actions.push(ProgressAction::Remember(id, remember));
                            }
                        });
                        if !enabled {
                            note(ui, "A stream download is limited by the global Speed Limiter (Downloads > Speed Limiter).");
                        }
                    }
                    3 if !item.private => {
                        app.statistics.graph(ui, Some(item.id), false);
                    }
                    _ => {
                        ui.checkbox(&mut show_complete, "Show download complete dialog");
                        ui.add_enabled(false, egui::Checkbox::new(&mut false, "Hang up modem when done"));
                        ui.add_enabled(false, egui::Checkbox::new(&mut false, "Exit Klippo when done"));
                        note(ui, "To hang up or exit after several files, put them in a queue (Scheduler).");
                    }
                });
                ui.add_space(6.0);

                ui.separator();
                ui.horizontal(|ui| {
                    let label = if details { "Hide details" } else { "Show details" };
                    if button(ui, true, label).clicked() {
                        details = !details;
                    }
                    if item.can_preview() && button(ui, true, "Preview").clicked() {
                        actions.push(ProgressAction::Preview(id));
                    }
                    if refresh_first && button(ui, true, "Retry same link").clicked() {
                        actions.push(ProgressAction::Resume(id));
                    }
                    if !refresh_first && item.status == DownloadStatus::Failed && crate::gui::refresh::refreshable(item)
                        && button(ui, true, "Refresh link").clicked()
                    {
                        actions.push(ProgressAction::Refresh(id));
                    }
                    right_buttons(ui, |ui| {
                        if item.repairing {
                            if button(ui, true, "Stop repair").clicked() {
                                actions.push(ProgressAction::StopRepair(id));
                            }
                            return;
                        }
                        if !item.media.live && button(ui, item.can_stop(), "Cancel")
                            .on_hover_text(if item.resumable_transfer() { "Stop and resume later" } else { "Stop and discard the temporary output" })
                            .clicked()
                        {
                            actions.push(ProgressAction::Cancel(id));
                        }
                        if item.status.transferring() {
                            let action = if item.media.live { "Stop & save" } else if item.kind == DownloadKind::Http && item.media.selected_chapters() > 0 { "Stop" } else { "Pause" };
                            if primary_button(ui, true, action).clicked() {
                                actions.push(ProgressAction::Pause(id));
                            }
                        } else if refresh_first {
                            if primary_button(ui, true, "Refresh link").clicked() {
                                actions.push(ProgressAction::Refresh(id));
                            }
                        } else if item.status == DownloadStatus::Blocked {
                            if primary_button(ui, true, "Check again").clicked() {
                                actions.push(ProgressAction::Resume(id));
                            }
                        } else if item.status.can_start() && primary_button(ui, true, item.resume_label()).clicked() {
                            actions.push(ProgressAction::Resume(id));
                        }
                    });
                });

                if details {
                    ui.add_space(6.0);
                    if item.kind == DownloadKind::Http && item.segments.is_empty() {
                        note(ui, "Connection details will appear when the download starts.");
                    } else if item.kind == DownloadKind::Http {
                        ui.label(egui::RichText::new("Connections").font(theme::semibold(13.)));
                        segment_map(ui, item);
                        ui.add_space(3.0);
                        let segments = &item.segments;
                        let mut sel = None;
                        list_view(
                            ui,
                            "segments",
                            &[("No.", 45.0), ("Downloaded", 120.0), ("Status", 200.0)],
                            segments.len(),
                            151.0,
                            &mut sel,
                            |ui, row, col| {
                                let seg = &segments[row];
                                match col {
                                    0 => ui.label((row + 1).to_string()),
                                    1 => ui.label(format_bytes(seg.downloaded_bytes())),
                                    _ => ui.label(if seg.is_completed {
                                        "Complete"
                                    } else if !item.status.is_active() {
                                        item.status.display_text()
                                    } else if seg.is_active {
                                        "Receiving data..."
                                    } else {
                                        "Connecting..."
                                    }),
                                };
                            },
                        );
                    } else if item.kind == DownloadKind::Torrent {
                        note(ui, "BitTorrent downloads pieces from available peers.");
                    } else if item.kind == DownloadKind::Ftp {
                        note(ui, "FTP downloads use a single connection.");
                    } else if item.kind == DownloadKind::Youtube {
                        note(ui, "YouTube: the video and audio streams are downloaded together and joined into one file at the end.");
                    } else {
                        note(ui, "Stream: the media parts are downloaded in parallel and joined at the end.");
                    }
                }
            });
        ctx.data_mut(|d| d.insert_temp(tab_key, tab));
        if show_complete != app.settings.show_complete_window {
            app.settings.show_complete_window = show_complete;
            app.save_settings_only();
        }

        ctx.data_mut(|d| {
            d.insert_temp(limit_key, limit_kbps);
            d.insert_temp(details_key, details);
        });
        if !is_open {
            actions.push(ProgressAction::Hide(id));
        }
    }

    app.progress_front = None;
    for action in actions {
        match action {
            ProgressAction::Pause(id) => app.pause_download(id),
            ProgressAction::Preview(id) => app.preview_video(id, ctx),
            ProgressAction::Refresh(id) => app.open_refresh_dialog(id),
            ProgressAction::Resume(id) => app.resume_download(id),
            ProgressAction::StopRepair(id) => app.stop_repair(id),
            ProgressAction::Cancel(id) => {
                app.pause_download(id);
                app.hide_progress_window(id);
            }
            ProgressAction::Hide(id) => app.hide_progress_window(id),
            ProgressAction::SetLimit(id, kbps) => app.set_item_speed_limit(id, kbps),
            ProgressAction::Remember(id, on) => app.remember_server_limit(id, on),
        }
    }
}

/// A thin bar that shows every connection's range and progress at once.
fn segment_map(ui: &mut egui::Ui, item: &crate::gui::state::DownloadItem) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 12.0), Sense::hover());
    let look = theme::current(ui.ctx());
    ui.painter().rect_filled(rect, 3., look.progress_bg);
    let Some(total) = item.total_size.filter(|t| *t > 0) else { return };
    let scale = rect.width() / total as f32;
    for seg in &item.segments {
        if seg.is_unbounded() {
            continue;
        }
        let x0 = rect.left() + seg.start as f32 * scale;
        let done = seg.downloaded_bytes() as f32 * scale;
        let fill = egui::Rect::from_min_size(egui::pos2(x0, rect.top()), Vec2::new(done.max(0.0), rect.height()));
        let color = if seg.is_completed { look.success } else { status_color(&look, item.status) };
        ui.painter().rect_filled(fill.intersect(rect), 2.0, color);
        ui.painter().line_segment([egui::pos2(x0, rect.top()), egui::pos2(x0, rect.bottom())], Stroke::new(1.0_f32, look.list_bg));
    }
}
