//! The two-step add: "Enter new address to download" (address and login),
//! then "Download File Info" (category, save-as path, description, size).

use std::path::PathBuf;

use eframe::egui::{self, Context, PopupCloseBehavior, RichText, Sense, Vec2};

use super::dialog_ui::{button, name_combo, note, primary_button, right_buttons};
use super::{dialog_window, fixed_width};
use crate::gui::state::{format_bytes, AddStep, Category, DownloadKind, DuplicateAction, KlippoApp, ProbeState, StartMode};
use crate::gui::streams::TracksState;
use crate::gui::torrents::TorrentProbe;
use crate::gui::{icons, theme};

pub fn render_add_url_modal(app: &mut KlippoApp, ctx: &Context) {
    if !app.add.open {
        return;
    }
    if app.inspector.is_some() {
        crate::gui::video::inspector::show(app, ctx);
        return;
    }
    match app.add.step {
        AddStep::Address => address_step(app, ctx),
        AddStep::Inspect => {
            app.add.step = AddStep::Info;
            crate::gui::video::inspector::open(app, ctx, true);
            crate::gui::video::inspector::show(app, ctx);
        }
        AddStep::Info => info_step(app, ctx),
    }
}

fn url_ok(url: &str) -> bool {
    url::Url::parse(url.trim()).map(|u| matches!(u.scheme(), "http" | "https" | "ftp")).unwrap_or(false)
        || crate::core::torrent::is_torrent_source(url)
}

/// "Enter new address to download": the address with OK / Cancel, and an optional login.
fn address_step(app: &mut KlippoApp, ctx: &Context) {
    let mut is_open = true;
    let mut ok = false;
    let mut inspect = false;
    let mut cancel = false;
    dialog_window("Enter new address to download", ctx, 466.0)
        .id(egui::Id::new("add_url_dialog"))
        .open(&mut is_open)
        .resizable(false)
        .bring_to_front(app.add.to_front)
        .show(ctx, |ui| {
            ui.set_width(466.);
            let look = theme::current(ui.ctx());
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(40.), Sense::hover());
                ui.painter().rect_filled(r, 10., look.selection_bg);
                icons::Icon::Link.paint(ui.painter(), r.shrink(9.), look.accent);
                ui.add_space(4.);
                ui.vertical(|ui| {
                    ui.label(RichText::new("Add a link").font(theme::semibold(18.)));
                    note(ui, "Paste a video, playlist, file or magnet link.");
                });
            });
            ui.add_space(9.);
            let address = ui.label(RichText::new("Address").font(theme::semibold(13.)));
            let edit = fixed_width(ui, f32::INFINITY, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut app.add.url)
                        .margin(theme::EDIT_MARGIN)
                        .hint_text(RichText::new("https://example.com/video.mp4").color(look.text_secondary))
                        .desired_width(f32::INFINITY),
                )
            })
            .labelled_by(address.id);
            if edit.changed() {
                app.on_add_url_changed();
            }
            if !app.add.focused {
                edit.request_focus();
                app.add.focused = true;
            }
            let valid = url_ok(&app.add.url);
            if !valid && !app.add.url.trim().is_empty() {
                ui.colored_label(look.danger, "Enter an HTTP, HTTPS, FTP or magnet link, or a torrent file.");
            }
            ui.add_space(4.);
            privacy_choice(app, ui);
            ui.checkbox(&mut app.add.auth_enabled, "Use authorization");
            if app.add.auth_enabled {
                ui.horizontal(|ui| {
                    let login = ui.label("Login");
                    fixed_width(ui, 156., |ui| {
                        ui.add(egui::TextEdit::singleline(&mut app.add.username).margin(theme::EDIT_MARGIN).desired_width(f32::INFINITY))
                    })
                    .labelled_by(login.id);
                    ui.add_space(10.);
                    let password = ui.label("Password");
                    fixed_width(ui, f32::INFINITY, |ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut app.add.password)
                                .margin(theme::EDIT_MARGIN)
                                .password(true)
                                .desired_width(f32::INFINITY),
                        )
                    })
                    .labelled_by(password.id);
                });
            }
            ui.add_space(8.);
            ui.separator();
            ui.horizontal(|ui| {
                right_buttons(ui, |ui| {
                    ok = primary_button(ui, valid, "Continue").clicked();
                    let video = !app.add.auth_enabled && crate::core::video::web_url(&app.add.url).is_some();
                    inspect = button(ui, video, "Find videos").clicked();
                    cancel = button(ui, true, "Cancel").clicked();
                });
            });
            if ui.input(|i| i.key_pressed(egui::Key::Enter)) && url_ok(&app.add.url) {
                ok = true;
            }
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                cancel = true;
            }
        });
    app.add.to_front = false;
    if inspect || (ok && crate::gui::video::inspector::should_inspect(app)) {
        crate::gui::video::inspector::open(app, ctx, true);
    } else if ok {
        app.add.step = AddStep::Info;
    } else if cancel || !is_open {
        app.close_add_dialog();
    }
}

/// "Download File Info".
fn info_step(app: &mut KlippoApp, ctx: &Context) {
    let mut is_open = true;
    let mut submit: Option<StartMode> = None;
    let mut cancel = false;
    let to_front = std::mem::take(&mut app.add.to_front);
    dialog_window("Download File Info", ctx, 550.0)
        .id(egui::Id::new("download_file_info"))
        .open(&mut is_open)
        .resizable(false)
        .minimizable(true)
        .bring_to_front(to_front)
        .show(ctx, |ui| {
            ui.set_width(550.);
            ui.spacing_mut().item_spacing.y = 8.;
            let look = theme::current(ui.ctx());
            ui.horizontal(|ui| {
                if let Some(texture) = app.covers.inspect(app, ui.ctx(), &app.add.media, app.add.private) {
                    let (rect, _) = ui.allocate_exact_size(Vec2::new(78., 44.), Sense::hover());
                    crate::gui::video::covers::paint(ui, rect, &texture);
                } else {
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(44.), Sense::hover());
                    icons::file_tile(ui.painter(), rect, app.add.category, &look);
                }
                ui.add_space(4.);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.;
                    ui.add(egui::Label::new(RichText::new(&app.add.filename).font(theme::semibold(17.))).truncate())
                        .on_hover_text(&app.add.filename);
                    let size = match (&app.add.kind, &app.add.probe) {
                        (DownloadKind::Torrent, _) => match &app.add.torrent {
                            TorrentProbe::Done(info) => Some(format_bytes(chosen_torrent_size(info, &app.add.torrent_choice))),
                            TorrentProbe::Pending { .. } => Some("Checking size…".to_string()),
                            _ => None,
                        },
                        (DownloadKind::Http, ProbeState::Done(info)) if info.total_size.is_some() => info.total_size.map(format_bytes),
                        (DownloadKind::Http, ProbeState::Pending { .. }) => Some("Checking size…".to_string()),
                        _ => app.add.download_size().map(|n| format!("~{} to download", format_bytes(n))),
                    }.unwrap_or_else(|| "Size unknown".to_owned());
                    let kind = match app.add.kind {
                        DownloadKind::Hls if app.add.media.live => "Live HLS".to_string(),
                        DownloadKind::Hls => "Media stream".to_string(),
                        DownloadKind::Torrent => "BitTorrent".to_string(),
                        DownloadKind::Youtube => "YouTube".to_string(),
                        _ => app.add.category.name(),
                    };
                    let resume = match (&app.add.kind, &app.add.probe) {
                        (DownloadKind::Http, _) if app.add.media.selected_chapters() != 0 => "  ·  Restarts if stopped",
                        (DownloadKind::Http, ProbeState::Done(info)) if info.resumable => "  ·  Resumable",
                        (DownloadKind::Http, ProbeState::Done(_)) => "  ·  Cannot resume",
                        _ => "",
                    };
                    let details = [kind, app.add.media.quality_text(), app.add.media.duration_text(), format!("{size}{resume}")];
                    note(ui, &details.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  ·  "));
                });
            });
            ui.separator();
            let label_w = 80.;
            ui.horizontal(|ui| {
                let url = ui.add_sized([label_w, 20.0], egui::Label::new("URL"));
                let edit = fixed_width(ui, f32::INFINITY, |ui| {
                    super::dialog_ui::address_field(ui, &mut app.add.url, &mut app.add.reveal_url, app.add.private, app.add.started_id.is_none())
                })
                .labelled_by(url.id);
                if edit.changed() {
                    app.on_add_url_changed();
                }
            });
            ui.horizontal(|ui| {
                ui.add_sized([label_w, 20.0], egui::Label::new("Category"));
                let combo =
                    egui::ComboBox::from_id_salt("dfi_category").width(305.0).selected_text(app.add.category.name()).show_ui(ui, |ui| {
                        for c in Category::all() {
                            if ui.selectable_label(app.add.category == c, c.name()).clicked() {
                                app.add.category = c;
                                app.add.dir_edited = false;
                                app.update_add_dir_for_category();
                            }
                        }
                    });
                name_combo(&combo, "Category", &app.add.category.name());
                let plus = ui.add(egui::Button::new("+").min_size(Vec2::new(30.0, 28.0))).on_hover_text("Add a new category");
                plus.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Add new category"));
                if plus.clicked() {
                    app.open_new_category(crate::gui::views::category_dialog::CategoryFrom::AddDialog);
                }
            });
            ui.horizontal(|ui| {
                let save_as = ui.add_sized([label_w, 20.0], egui::Label::new("Save As"));
                // The folder and the file name show as one path.
                let mut full = app.add.dir.join(&app.add.filename).to_string_lossy().to_string();
                let edit = fixed_width(ui, 368.0, |ui| {
                    ui.add(egui::TextEdit::singleline(&mut full).margin(theme::EDIT_MARGIN).desired_width(f32::INFINITY))
                })
                .labelled_by(save_as.id);
                if edit.changed() {
                    set_save_as(app, PathBuf::from(full));
                }
                if ui
                    .add(egui::Button::new("Browse…").min_size(Vec2::new(81.0, 28.0)))
                    .on_hover_text("Choose where to save the file")
                    .clicked()
                {
                    if let Some(path) = rfd::FileDialog::new().set_directory(&app.add.dir).set_file_name(&app.add.filename).save_file() {
                        set_save_as(app, path);
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.add_space(label_w + 6.0);
                ui.add_enabled(!app.add.private, egui::Checkbox::new(&mut app.add.remember_path, format!("Remember this folder for {}", app.add.category.name())));
            });
            ui.horizontal(|ui| {
                let description = ui.add_sized([label_w, 20.0], egui::Label::new("Description"));
                fixed_width(ui, f32::INFINITY, |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut app.add.description)
                            .hint_text(RichText::new("Optional").color(look.text_secondary))
                            .margin(theme::EDIT_MARGIN)
                            .desired_width(f32::INFINITY),
                    )
                })
                .labelled_by(description.id);
            });
            ui.horizontal_wrapped(|ui| {
                privacy_choice(app, ui);
                if !app.add.media.live {
                    ui.add_space(12.);
                    super::dialog_ui::priority_picker(ui, &mut app.add.priority);
                }
            });
            let chapters_ok = chapter_rows(ui, &mut app.add.media, &app.settings.video.ffmpeg);
            crate::gui::video::storage_hint(app, ui);
            tracks_rows(app, ui, label_w);
            torrent_rows(app, ui, label_w);

            notes(app, ui);

            ui.add_space(8.0);
            let no_files = app.add.kind == DownloadKind::Torrent
                && matches!(app.add.torrent, TorrentProbe::Done(ref i) if i.files.len() > 1)
                && !app.add.torrent_choice.contains(&true);
            let valid = url_ok(&app.add.url) && !app.add.filename.trim().is_empty() && !no_files && chapters_ok;
            if app.add.media.live || app.add.early_done.is_some() {
                app.add.schedule = None;
            }
            if let Some(form) = &mut app.add.schedule {
                ui.separator();
                let selected = form.fields(ui, app.add.private);
                right_buttons(ui, |ui| {
                    let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if (primary_button(ui, valid && selected.is_some(), "Schedule download").clicked() || enter) && valid {
                        submit = selected.map(StartMode::Scheduled);
                    }
                    if button(ui, true, "Back").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        app.add.schedule = None;
                    }
                });
                return;
            }
            ui.horizontal(|ui| {
                right_buttons(ui, |ui| {
                    let live = app.add.media.live;
                    let start = if live { "Record live" } else {
                        match app.add.media.selected_chapters() {
                            0 => "Start Download",
                            1 => "Save chapter",
                            _ => "Save chapters",
                        }
                    };
                    if primary_button(ui, valid, start).clicked() {
                        submit = Some(StartMode::Now);
                    }
                    let later = button(ui, valid && !live, "Download Later").on_hover_text("Add the file to a queue for downloading later");
                    let popup = ui.make_persistent_id("download_later_queues");
                    if later.clicked() {
                        if app.settings.queue_panel_on_later && app.settings.queues.len() > 1 {
                            ui.memory_mut(|m| m.toggle_popup(popup));
                        } else {
                            submit = Some(StartMode::Queue(app.add.queue));
                        }
                    }
                    // The queue selection panel.
                    egui::popup_below_widget(ui, popup, &later, PopupCloseBehavior::CloseOnClickOutside, |ui| {
                        ui.set_min_width(170.0);
                        ui.label("Add to queue:");
                        let queues: Vec<(u32, String)> = app.settings.queues.iter().map(|q| (q.id, q.name.clone())).collect();
                        for (qid, name) in queues {
                            if ui.button(name).clicked() {
                                app.add.queue = qid;
                                submit = Some(StartMode::Queue(qid));
                            }
                        }
                    });
                    if button(ui, valid && !live && app.add.early_done.is_none(), "Schedule…").clicked() {
                        if let Some(id) = app.add.started_id {
                            app.pause_download(id);
                        }
                        app.add.schedule = Some(Default::default());
                    }
                    if button(ui, true, "Cancel").clicked() {
                        cancel = true;
                    }
                });
            });
            if ui.input(|i| i.key_pressed(egui::Key::Enter)) && valid && submit.is_none() && app.add.schedule.is_none() {
                submit = Some(StartMode::Now);
            }
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                cancel = true;
            }
        });
    if let Some(mode) = submit {
        app.submit_add_dialog(mode);
    } else if cancel || !is_open {
        app.close_add_dialog();
    }
}

fn set_save_as(app: &mut KlippoApp, path: PathBuf) {
    if let Some(name) = path.file_name() {
        app.add.filename = name.to_string_lossy().to_string();
        app.add.filename_edited = true;
    }
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        app.add.dir = dir.to_path_buf();
        app.add.dir_edited = true;
    }
}

/// A selection changes the output files, never the transfer size.
fn chapter_rows(ui: &mut egui::Ui, media: &mut crate::core::video::Media, configured: &str) -> bool {
    use crate::core::video::{chapters::timestamp, tools};
    if media.live || media.chapters.is_empty() {
        return true;
    }
    let total = media.chapters.len();
    let selected = media.selected_chapters();
    let full = if media.audio_only { "Full audio" } else { "Full video" };
    let summary = if selected == 0 {
        format!("{full}  ·  Choose chapters ({total})")
    } else {
        format!("Chapters  ·  {selected} of {total} selected")
    };
    egui::CollapsingHeader::new(summary).id_salt("dfi_chapters").show(ui, |ui| {
        ui.horizontal(|ui| {
            if ui.selectable_label(selected == 0, full).clicked() {
                for c in &mut media.chapters {
                    c.selected = false;
                }
            }
            if ui.selectable_label(selected == total, "Save all separately").clicked() {
                for c in &mut media.chapters {
                    c.selected = true;
                }
            }
        });
        egui::ScrollArea::vertical().id_salt("chapter_list").max_height(134.).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 3.;
            for (i, c) in media.chapters.iter_mut().enumerate() {
                let range = format!("{:02}   {} – {}", i + 1, timestamp(c.start_ms), timestamp(c.end_ms));
                ui.horizontal(|ui| {
                    let row = ui.checkbox(&mut c.selected, range);
                    let title = ui.add(egui::Label::new(&c.title).truncate().sense(Sense::click())).on_hover_text(&c.title);
                    row.labelled_by(title.id);
                    if title.clicked() {
                        c.selected = !c.selected;
                    }
                });
            }
        });
    });
    let selected = media.selected_chapters();
    if selected == 0 {
        return true;
    }
    let format = if media.audio_only { "M4A" } else { "MP4" };
    let output = if selected == 1 { format!("one {format} file") } else { format!("{selected} {format} files in a new folder") };
    note(ui, &format!("Downloads the full source once and keeps {output}. Subtitles are omitted."));
    let key = ui.make_persistent_id(("chapter_ffmpeg", configured));
    let available = ui.data_mut(|d| {
        let (at, found) = d.get_temp_mut_or_insert_with(key, || (std::time::Instant::now(), tools::locate(configured, "ffmpeg").is_some()));
        if at.elapsed().as_secs() >= 5 {
            *at = std::time::Instant::now();
            *found = tools::locate(configured, "ffmpeg").is_some();
        }
        *found
    });
    if !available {
        ui.colored_label(theme::current(ui.ctx()).warning, "Choose FFmpeg in Settings > Downloads > Video streams to save chapters.");
    }
    available
}

/// The audio language and the subtitles of a video stream.
fn tracks_rows(app: &mut KlippoApp, ui: &mut egui::Ui, label_w: f32) {
    if app.add.kind == DownloadKind::Hls && app.add.media.chapters.is_empty()
        && !app.add.url.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase().ends_with(".mpd")
        && !matches!(&app.add.tracks, TracksState::Done(t) if t.live)
        && (!matches!(app.add.tracks, TracksState::Done(_)) || app.add.media.live)
    {
        ui.checkbox(&mut app.add.media.live, "Record as live HLS")
            .on_hover_text("For a live playlist, save new segments as they arrive. Finished videos use Start Download.");
    }
    let found = match &app.add.tracks {
        TracksState::Done(found) => found.clone(),
        TracksState::Pending { .. } => {
            note(ui, "Checking the stream and available tracks…");
            return;
        }
        _ => return,
    };
    if found.audio.len() > 1 {
        ui.horizontal(|ui| {
            ui.add_sized([label_w, 20.0], egui::Label::new("Audio"));
            let label = |t: &crate::core::tracks::Track| if t.default { format!("{} (default)", t.label()) } else { t.label() };
            let current = found.audio.get(app.add.audio_choice).map(label).unwrap_or_default();
            let combo = egui::ComboBox::from_id_salt("dfi_audio").width(300.0).selected_text(&current).show_ui(ui, |ui| {
                for (i, t) in found.audio.iter().enumerate() {
                    let compatible = app.add.youtube.as_ref().is_none_or(|yt| yt.audio_format(i).is_some());
                    ui.add_enabled_ui(compatible, |ui| {
                        ui.selectable_value(&mut app.add.audio_choice, i, label(t));
                    });
                }
            });
            name_combo(&combo, "Audio language", &current);
            if let Some(track) = found.audio.get(app.add.audio_choice) {
                app.add.media.audio_language = crate::core::video::clean_text(&track.lang, 48);
            }
        });
    }
    if !app.add.media.live && app.add.media.selected_chapters() == 0 && !found.subtitles.is_empty() {
        app.add.subtitle_choice.resize(found.subtitles.len(), false);
        ui.horizontal(|ui| {
            ui.add_sized([label_w, 20.0], egui::Label::new("Subtitles"));
            let chosen: Vec<String> =
                found.subtitles.iter().zip(&app.add.subtitle_choice).filter(|(_, on)| **on).map(|(t, _)| t.label()).collect();
            let summary = match chosen.len() {
                0 => "None".to_string(),
                1 | 2 if chosen.join(", ").chars().count() < 34 => chosen.join(", "),
                n => format!("{n} of {} subtitle tracks", found.subtitles.len()),
            };
            let combo = egui::ComboBox::from_id_salt("dfi_subtitles")
                .width(300.0)
                .selected_text(&summary)
                .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                .show_ui(ui, |ui| {
                    ui.horizontal(|ui| {
                        if ui.small_button("All").clicked() {
                            app.add.subtitle_choice.fill(true);
                        }
                        if ui.small_button("None").clicked() {
                            app.add.subtitle_choice.fill(false);
                        }
                        if ui.small_button("Use settings").clicked() {
                            let selected = app.settings.subtitle_langs()
                                .map(|langs| crate::core::tracks::choose_subtitles(&found.subtitles, &langs)).unwrap_or_default();
                            app.add.subtitle_choice = found.subtitles.iter().map(|t| selected.contains(t)).collect();
                        }
                    });
                    ui.separator();
                    for (t, on) in found.subtitles.iter().zip(app.add.subtitle_choice.iter_mut()) {
                        ui.checkbox(on, t.label());
                    }
                });
            name_combo(&combo, "Subtitles", &summary);
        })
        .response
        .on_hover_text("Each chosen language is saved as an SRT file next to the video.");
    }
}

fn chosen_torrent_size(info: &crate::core::torrent::TorrentInfo, choice: &[bool]) -> u64 {
    info.files.iter().zip(choice).filter(|(_, on)| **on).map(|(f, _)| f.size).sum()
}

/// The files of a torrent: the user chooses which to download.
fn torrent_rows(app: &mut KlippoApp, ui: &mut egui::Ui, label_w: f32) {
    if app.add.kind != DownloadKind::Torrent {
        return;
    }
    let info = match &app.add.torrent {
        TorrentProbe::Done(info) => info.clone(),
        TorrentProbe::Pending { .. } if crate::core::torrent::is_magnet(&app.add.url) => {
            note(ui, "Asking peers for the torrent's file list. You can start the download now: it gets all files.");
            return;
        }
        TorrentProbe::Pending { .. } => {
            note(ui, "Reading the torrent's file list...");
            return;
        }
        TorrentProbe::Failed(e) => {
            ui.label(
                RichText::new(format!("The file list could not be read: {}", e))
                    .size(theme::LIST_FONT)
                    .color(theme::current(ui.ctx()).danger),
            );
            return;
        }
        TorrentProbe::Idle => return,
    };
    if info.files.len() < 2 {
        return;
    }
    app.add.torrent_choice.resize(info.files.len(), true);
    let chosen = app.add.torrent_choice.iter().filter(|on| **on).count();
    ui.horizontal(|ui| {
        ui.add_sized([label_w, 20.0], egui::Label::new("Files"));
        ui.label(format!(
            "{} of {} files, {}",
            chosen,
            info.files.len(),
            format_bytes(chosen_torrent_size(&info, &app.add.torrent_choice))
        ));
        if ui.small_button("All").on_hover_text("Choose all files").clicked() {
            app.add.torrent_choice.iter_mut().for_each(|on| *on = true);
        }
        if ui.small_button("None").on_hover_text("Clear the choice").clicked() {
            app.add.torrent_choice.iter_mut().for_each(|on| *on = false);
        }
    });
    egui::ScrollArea::vertical().id_salt("dfi_torrent_files").max_height(150.0).auto_shrink([false, true]).show(ui, |ui| {
        for (f, on) in info.files.iter().zip(app.add.torrent_choice.iter_mut()) {
            ui.checkbox(on, format!("{}  ({})", f.path, format_bytes(f.size)));
        }
    });
    if chosen == 0 {
        ui.label(RichText::new("Choose one file or more.").size(theme::LIST_FONT).color(theme::current(ui.ctx()).danger));
    }
}

/// Server problems, stream kinds and duplicates, under the fields.
fn privacy_choice(app: &mut KlippoApp, ui: &mut egui::Ui) {
    let started = app.add.started_id.is_some();
    if ui.add_enabled(!started, egui::Checkbox::new(&mut app.add.private, "Private download"))
        .on_hover_text("Keep this file out of saved history and exports. It cannot resume after exiting Klippo.")
        .on_disabled_hover_text("This download already started. Turn off early start to choose privacy before downloading.").changed()
    {
        app.add.reveal_url = false;
    }
}

fn notes(app: &mut KlippoApp, ui: &mut egui::Ui) {
    if let ProbeState::Failed { error, .. } = &app.add.probe {
        ui.label(RichText::new(error).size(theme::LIST_FONT).color(theme::current(ui.ctx()).danger));
    }
    if app.add.kind == DownloadKind::Torrent {
        note(ui, "BitTorrent: the pieces come from other computers (peers). Klippo shares pieces only while it downloads.");
    }
    if app.add.media.live {
        note(ui, "Records from the live edge until the broadcast ends or you choose Stop & save. A recording cannot be resumed.");
    } else if app.add.audio_url.is_some() {
        note(ui, "Klippo joins video and audio. The saved file size may differ from the download estimate.");
    } else if app.add.kind == DownloadKind::Hls && app.add.youtube.is_none() {
        note(ui, "Klippo joins the video parts. The saved file size may differ from the download estimate.");
    }
    if app.add.media.selected_chapters() == 0 && app.add.youtube.as_ref().is_some_and(|y| y.captions_need_player && y.captions.is_empty()) {
        note(ui, "This video has subtitles. To get them, turn on subtitles (CC) in the YouTube player, then choose the quality again.");
    }
    if let Some(ref yt) = app.add.youtube {
        let what = if yt.live {
            crate::core::hls::LIVE_STREAM
        } else if yt.video.is_some() {
            "Klippo joins video and audio. The saved file size may differ from the download estimate."
        } else {
            "YouTube audio only (M4A)."
        };
        note(ui, what);
    }
    if app.add.from_browser && (app.add.referer.is_some() || app.add.cookies.is_some()) {
        note(ui, "Sent by the browser (cookies and referrer are used)");
    }
    // "Duplicate download link".
    if let Some((id, name, exact)) = app.add_dialog_duplicate().map(|d| (d.id, d.filename.clone(), d.url == app.add.url.trim())) {
        app.add.dup_action = app.add.duplicate_choice(id, exact);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            if exact {
                ui.label(format!("Your download list already includes “{name}”."));
            } else {
                ui.label(format!("This video may match “{name}” at a different address."));
            }
            for action in [DuplicateAction::Numbered, DuplicateAction::Overwrite, DuplicateAction::ResumeExisting] {
                if ui.radio_value(&mut app.add.dup_action, action, action.label()).clicked() {
                    app.add.overwrite_confirmed = (action == DuplicateAction::Overwrite).then_some(id);
                }
            }
            if !app.add.private {
                ui.checkbox(&mut app.add.dup_remember, "Remember this choice for identical links");
            }
        });
    } else if let Some(other) = app.similar_video(&app.add.media, app.add.private, app.add.started_id) {
        note(ui, &format!("Possible duplicate of “{}” based on title, channel and duration. Continuing will save a separate copy.", other.filename));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::video::{chapters::Chapter, Media};

    fn frame(ctx: &Context, media: &mut Media, events: Vec<egui::Event>) -> (bool, Vec<(String, egui::Pos2)>) {
        let mut ready = false;
        let output = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(550.);
                ready = chapter_rows(ui, media, "missing-ffmpeg");
            });
        });
        let labels = output
            .shapes
            .into_iter()
            .filter_map(|shape| {
                if let egui::Shape::Text(text) = shape.shape {
                    Some((text.galley.text().to_owned(), text.pos + text.galley.size() / 2.))
                } else {
                    None
                }
            })
            .collect();
        (ready, labels)
    }

    fn click(ctx: &Context, media: &mut Media, label: &str) {
        let (_, labels) = frame(ctx, media, vec![]);
        let &(_, pos) = labels.iter().find(|(title, _)| title == label).unwrap_or_else(|| panic!("Missing {label} in {labels:?}"));
        for pressed in [true, false] {
            frame(
                ctx,
                media,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() },
                ],
            );
        }
    }

    #[test]
    fn chapter_picker_clicks_select_clips_and_require_ffmpeg_only_for_split_output() {
        let ctx = Context::default();
        ctx.style_mut(|style| style.animation_time = 0.);
        let mut media = Media {
            chapters: vec![
                Chapter { title: "Intro".into(), start_ms: 0, end_ms: 30000, selected: false },
                Chapter { title: "Lesson".into(), start_ms: 30000, end_ms: 91000, selected: false },
            ],
            ..Default::default()
        };
        let (ready, labels) = frame(&ctx, &mut media, vec![]);
        assert!(ready);
        let header = &labels.iter().find(|(text, _)| text.contains("Choose chapters")).unwrap().0;
        click(&ctx, &mut media, header);
        click(&ctx, &mut media, "Lesson");
        assert!(!media.chapters[0].selected && media.chapters[1].selected);
        let (ready, labels) = frame(&ctx, &mut media, vec![]);
        assert!(!ready);
        assert!(labels.iter().any(|(s, _)| s.contains("Choose FFmpeg")));
        click(&ctx, &mut media, "Save all separately");
        assert_eq!(media.selected_chapters(), 2);
        click(&ctx, &mut media, "Full video");
        assert_eq!(media.selected_chapters(), 0);
        assert!(frame(&ctx, &mut media, vec![]).0);
    }
}
