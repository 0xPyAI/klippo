//! Pick a single file or a playlist without starting the transfer. Waiting
//! browser requests stay in the normal Add link queue while this is open.
use std::sync::atomic::Ordering;
use std::time::Duration;

use eframe::egui::{self, Context, RichText, Ui};
use futures_util::{stream, StreamExt};

use super::job::Job;
use crate::core::{
    http,
    video::{
        self,
        discover::{self, Variant, Video},
        presets::{self, Container, SitePreset},
        Quality,
    },
};
use crate::gui::{
    ipc::IpcMessage,
    state::{format_bytes, AddStep, Category, DownloadKind, KlippoApp, NewDownload, ProbeState, StartMode},
    theme,
    views::{
        dialog_ui::{button, name_combo, note, primary_button, right_buttons},
        dialog_window,
    },
};

struct Row {
    video: Video,
    selected: bool,
    choice: usize,
    error: Option<String>,
}

impl Row {
    fn new(video: Video, preset: &SitePreset) -> Self {
        let choice = preset.choice(&video);
        Self { video, choice, selected: true, error: None }
    }
    fn message(&self, private: bool, style: video::PlaylistNames) -> Option<IpcMessage> {
        let variant = self.video.variants.get(self.choice)?;
        let media = self.video.metadata(self.choice);
        let title = media.title.replace(['\\', '/'], "_");
        let name = if title.trim().is_empty() { "Video" } else { &title };
        let suffix = format!(".{}", variant.ext);
        let file = if name.to_ascii_lowercase().ends_with(&suffix) { name.to_string() } else { format!("{name}{suffix}") };
        let referer = (!media.page.is_empty() && media.page != variant.url).then(|| media.page.clone());
        Some(IpcMessage {
            url: variant.url.clone(),
            hls: variant.stream,
            filename: Some(http::sanitize_filename(&media.playlist_name(&file, style))),
            audio_url: variant.audio.clone(),
            master_url: variant.master.clone(),
            referer,
            media,
            private,
            ..Default::default()
        })
    }
}

enum Search {
    Page(Vec<Video>),
    Selection(Vec<(usize, Result<Video, String>)>),
}

pub struct Inspector {
    url: String,
    preset: SitePreset,
    rows: Vec<Row>,
    error: Option<String>,
    work: Option<Job<Search>>,
    resolving: usize,
    queue: u32,
    priority: crate::gui::queues::Priority,
    playlist_names: video::PlaylistNames,
    private: bool,
    focus: bool,
    automatic: bool,
}

// An extensionless signed URL may be a download ticket. Leave it intact
// until Start. Explicit manifests and the Find videos button still work.
fn automatic_page(address: &str) -> bool {
    discover::page_or_manifest(address)
        && (crate::gui::state::is_hls_url(address) || !video::web_url(address).is_some_and(|url| http::temporary_link(&url)))
}

/// Interactive link drops and clipboard events can be pages, just like pasted
/// links. Keep explicit file requests and authenticated captures intact.
pub(crate) fn inspect_incoming(msg: &IpcMessage) -> bool {
    !msg.from_browser
        && !msg.silent
        && !msg.queue_only
        && msg.filename.is_none()
        && msg.dir.is_none()
        && msg.cookies.is_none()
        && msg.referer.is_none()
        && msg.post_data.is_none()
        && msg.youtube.is_none()
        && msg.audio_url.is_none()
        && msg.master_url.is_none()
        && msg.media.is_empty()
        && automatic_page(&msg.url)
}

pub fn should_inspect(app: &KlippoApp) -> bool {
    let add = &app.add;
    if add.auth_enabled
        || add.started_id.is_some()
        || !matches!(add.kind, DownloadKind::Http | DownloadKind::Hls)
        || video::web_url(&add.url).is_none()
    {
        return false;
    }
    if add.kind == DownloadKind::Hls {
        return true;
    }
    if let ProbeState::Done(info) = &add.probe {
        if let Some(t) = &info.content_type {
            if t.to_ascii_lowercase().contains("html") || discover::manifest_type(t) {
                return true;
            }
            if !t.is_empty() && !t.starts_with("text/") {
                return false;
            }
        }
    }
    automatic_page(&add.url)
}

pub fn open(app: &mut KlippoApp, ctx: &Context, automatic: bool) {
    if app.add.started_id.is_some() || app.add.auth_enabled {
        return;
    }
    let mut picker = Inspector {
        url: app.add.url.trim().to_string(),
        preset: app.settings.video.for_page(&app.add.url),
        rows: vec![],
        work: None,
        resolving: 0,
        error: None,
        queue: app.settings.queues.first().map_or(0, |q| q.id),
        priority: app.add.priority,
        playlist_names: app.settings.video.playlist_names,
        private: app.add.private,
        focus: !automatic,
        automatic,
    };
    if automatic {
        picker.inspect(app, ctx);
    }
    app.inspector = Some(picker);
}

impl Inspector {
    fn inspect(&mut self, app: &KlippoApp, ctx: &Context) {
        self.error = None;
        self.resolving = 0;
        self.rows.clear();
        let url = self.url.trim().to_string();
        let opts = app.page_request_options(&url);
        let prefs = app.settings.inspection_preferences(&self.preset);
        self.work =
            Some(Job::start(ctx, "inspect", move |_| async move { discover::inspect(&url, &opts, &prefs, true).await.map(Search::Page) }));
    }

    fn resolve(&mut self, app: &KlippoApp, ctx: &Context) {
        let items: Vec<_> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.selected && r.video.deferred)
            .map(|(i, r)| {
                let page = r.video.info.page.clone();
                (i, app.page_request_options(&page), page)
            })
            .collect();
        self.resolving = items.len();
        self.error = None;
        let prefs = app.settings.inspection_preferences(&self.preset);
        self.work = Some(Job::start(ctx, "playlist", move |count| async move {
            let results = stream::iter(items)
                .map(|(i, options, page)| {
                    let prefs = &prefs;
                    let count = &count;
                    async move {
                        let result = discover::inspect(&page, &options, prefs, false).await.and_then(|mut videos| {
                            if videos.len() == 1 && !videos[0].deferred {
                                Ok(videos.remove(0))
                            } else {
                                Err("Open this link separately to choose a video.".into())
                            }
                        });
                        count.fetch_add(1, Ordering::Relaxed);
                        (i, result)
                    }
                })
                .buffer_unordered(3)
                .collect()
                .await;
            Ok(Search::Selection(results))
        }));
    }

    fn poll(&mut self) -> bool {
        let Some(done) = self.work.as_ref().and_then(Job::poll) else {
            return false;
        };
        self.work = None;
        self.resolving = 0;
        match done {
            Ok(Search::Page(videos)) if videos.is_empty() && self.automatic => return true,
            Ok(Search::Page(videos)) if videos.is_empty() => {
                self.error = Some("This is a regular file. Use File info to download it.".into())
            }
            Ok(Search::Page(videos)) => self.rows = videos.into_iter().map(|v| Row::new(v, &self.preset)).collect(),
            Ok(Search::Selection(results)) => {
                let mut failed = 0;
                for (i, result) in results {
                    let row = &mut self.rows[i];
                    match result {
                        Ok(mut v) => {
                            if !row.video.info.title.is_empty()
                                && video::web_url(&v.info.page).is_some_and(|u| Video::for_page(&u).info.title == v.info.title)
                            {
                                v.info.title.clone_from(&row.video.info.title);
                            }
                            if v.info.channel.is_empty() {
                                v.info.channel.clone_from(&row.video.info.channel);
                            }
                            v.info.playlist_position = row.video.info.playlist_position;
                            if !row.video.info.playlist.is_empty() {
                                v.info.playlist.clone_from(&row.video.info.playlist);
                            }
                            if v.info.source_id.is_empty() {
                                v.info.source_id.clone_from(&row.video.info.source_id);
                            }
                            if v.info.poster.is_empty() {
                                v.info.poster.clone_from(&row.video.info.poster);
                            }
                            if v.info.duration == 0 {
                                v.info.duration = row.video.info.duration;
                            }
                            *row = Row::new(v, &self.preset);
                        }
                        Err(error) => {
                            row.selected = false;
                            row.error = Some(error);
                            failed += 1;
                        }
                    }
                }
                if failed > 0 {
                    self.error = Some(format!("{failed} unavailable. Select them again to retry, or continue with the others."));
                }
            }
            Err(error) => self.error = Some(error),
        }
        false
    }

    fn back(&self, app: &mut KlippoApp, step: AddStep) {
        let url = self.url.trim();
        if app.add.url != url {
            app.add.url = url.into();
            app.on_add_url_changed();
        }
        app.add.private = self.private;
        app.add.step = step;
        app.add.focused = false;
        app.add.to_front = true;
    }

    fn submit(&self, app: &mut KlippoApp, start: bool) {
        let mut added = 0;
        let mut skipped = 0;
        let mut first = None;
        let mut messages = self.rows.iter().filter(|r| r.selected).filter_map(|r| r.message(self.private, self.playlist_names)).peekable();
        if let Some(msg) = messages.next() {
            if messages.peek().is_none() {
                app.open_inspected_video(&msg);
                app.add.priority = self.priority;
                return;
            }
            first = Some(msg);
        }
        for msg in first.into_iter().chain(messages) {
            if app.media_duplicate(&msg.url, &msg.media, self.private, None).is_some() {
                skipped += 1;
                continue;
            }
            let category = if msg.media.audio_only { Category::Music } else { Category::Video };
            let new = NewDownload {
                url: msg.url,
                private: self.private,
                priority: self.priority,
                filename: msg.filename.unwrap_or_else(|| "Video.mp4".into()),
                dir: app.settings.category_dir(category),
                category,
                connections: app.settings.max_connections,
                kind: if msg.hls { DownloadKind::Hls } else { DownloadKind::Http },
                total_size: msg.media.estimate,
                media: msg.media,
                audio_url: msg.audio_url,
                master_url: msg.master_url,
                referer: msg.referer,
                resumable: true,
                ..Default::default()
            };
            app.insert_item(new, StartMode::Queue(self.queue));
            added += 1;
        }
        app.close_add_dialog();
        if added != 0 {
            app.save_downloads();
            if start {
                app.start_queue(self.queue);
            }
        }
        app.set_status(format!("Added {added} to the queue. Skipped {skipped} duplicates."));
    }
}

fn label(v: &Variant) -> String {
    let quality = if v.audio_only {
        "Audio".into()
    } else if v.height != 0 {
        format!("{}p", v.height)
    } else {
        "Original".into()
    };
    let bitrate = if v.bandwidth > 0 { format!(" · {} kb/s", v.bandwidth / 1000) } else { String::new() };
    let angle = if v.angle.is_empty() { String::new() } else { format!("{} · ", v.angle) };
    let encoding = if v.encoding.is_empty() { String::new() } else { format!(" · {}", v.encoding) };
    format!("{angle}{quality}{encoding} · {}{bitrate}", v.ext.to_ascii_uppercase())
}

fn row_ui(ui: &mut Ui, row: &mut Row, app: &KlippoApp, private: bool, style: video::PlaylistNames) {
    let look = theme::current(ui.ctx());
    let v = &row.video;
    ui.horizontal(|ui| {
        ui.set_min_height(58.);
        ui.checkbox(&mut row.selected, "").on_hover_text(&v.info.title);
        if let Some(texture) = app.covers.inspect(app, ui.ctx(), &v.info, private) {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(81., 46.), egui::Sense::hover());
            super::covers::paint(ui, rect, &texture);
        }
        let text_width = (ui.available_width() - 221.).max(110.);
        ui.allocate_ui_with_layout(egui::vec2(text_width, 48.), egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.set_width(text_width);
            let title = ui
                .add(egui::Label::new(RichText::new(v.info.playlist_name(&v.info.title, style)).font(theme::semibold(14.))).truncate().sense(egui::Sense::click()))
                .on_hover_text(&v.info.title);
            if title.clicked() {
                row.selected = !row.selected;
            }
            let media = v.metadata(row.choice);
            let duplicate = v.variants.get(row.choice).is_some_and(|c| app.media_duplicate(&c.url, &media, private, None).is_some());
            let similar = !duplicate && app.similar_video(&media, private, None).is_some();
            let detail = if let Some(error) = &row.error {
                error.to_string()
            } else {
                let info = [
                    if duplicate { "Already in list".into() } else if similar { "Possible duplicate".into() } else { String::new() },
                    media.channel.clone(),
                    media.playlist.clone(),
                    if media.live { "Live stream".into() } else { String::new() },
                    if media.chapters.is_empty() { String::new() } else { format!("{} chapters", media.chapters.len()) },
                    media.duration_text(),
                    media.estimate.map(|n| format!("~{}", format_bytes(n))).unwrap_or_default(),
                ];
                info.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  ·  ")
            };
            let secondary = if detail.is_empty() {
                if v.deferred {
                    "Select to load formats"
                } else {
                    "Size unknown"
                }
            } else {
                &detail
            };
            let color = if row.error.is_some() {
                look.danger
            } else if duplicate || similar {
                look.warning
            } else {
                look.text_secondary
            };
            ui.add(egui::Label::new(RichText::new(secondary).color(color).size(12.)).truncate()).on_hover_text(secondary);
        });
        if let Some(variant) = v.variants.get(row.choice) {
            let selected = label(variant);
            let combo = egui::ComboBox::from_id_salt("format").width(198.).selected_text(&selected).show_ui(ui, |ui| {
                for (i, c) in v.variants.iter().enumerate() {
                    let bytes = v.metadata(i).estimate.map(|n| format!(" · ~{}", format_bytes(n))).unwrap_or_default();
                    ui.selectable_value(&mut row.choice, i, format!("{}{bytes}", label(c)));
                }
            });
            name_combo(&combo, "Format", &selected);
        } else {
            note(ui, if row.error.is_some() { "Unavailable" } else { "Playlist entry" });
        }
    });
}

#[derive(Default, PartialEq)]
enum Action {
    #[default]
    None,
    Inspect,
    Resolve,
    Stop,
    Back,
    File,
    Queue,
    Start,
    Close,
}

pub fn show(app: &mut KlippoApp, ctx: &Context) {
    let Some(mut view) = app.inspector.take() else {
        return;
    };
    if view.poll() {
        view.back(app, AddStep::Info);
        return;
    }
    let mut open = true;
    let mut action = Action::None;
    let mut pressed_enter = false;
    let look = theme::current(ctx);
    let width = 646.;
    dialog_window("Find videos", ctx, width).id(egui::Id::new("video_inspector")).open(&mut open).bring_to_front(true).show(ctx, |ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing.y = 7.;
        ui.label(RichText::new("Find videos").font(theme::semibold(19.)));
        note(ui, "Paste a video page, playlist or media link. Private pages may need the browser extension.");
        ui.horizontal(|ui| {
            let previous = presets::site(&view.url);
            let edit = ui.add_enabled(
                view.work.is_none(),
                egui::TextEdit::singleline(&mut view.url)
                    .desired_width(511.)
                    .margin(theme::EDIT_MARGIN)
                    .hint_text("Video or playlist address"),
            );
            if view.focus {
                edit.request_focus();
                view.focus = false;
            }
            if edit.changed() {
                if previous != presets::site(&view.url) {
                    view.preset = app.settings.video.for_page(&view.url);
                }
                view.rows.clear();
                view.error = None;
                view.automatic = false;
            }
            pressed_enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let valid = video::web_url(&view.url).is_some() && view.work.is_none();
            if primary_button(ui, valid, "Find videos").clicked() || (valid && pressed_enter) {
                action = Action::Inspect;
            }
        });
        ui.add_enabled_ui(view.work.is_none(), |ui| {
            let old = view.preset.clone();
            ui.horizontal_wrapped(|ui| {
                ui.label("Quality");
                super::quality_picker(ui, &mut view.preset.quality);
                let combo = egui::ComboBox::from_id_salt("preset_format").selected_text(view.preset.format.label()).width(108.).show_ui(ui, |ui| {
                    for format in [Container::Any, Container::Mp4, Container::Webm] {
                        ui.selectable_value(&mut view.preset.format, format, format.label());
                    }
                });
                name_combo(&combo, "Preferred format", view.preset.format.label());
                ui.checkbox(&mut view.private, "Private download").on_hover_text("Keep these entries out of saved history and sessions.");
            });
            if let Some(site) = presets::site(&view.url) {
                ui.horizontal_wrapped(|ui| {
                    let label = ui.label("Audio");
                    let edit = ui.add(egui::TextEdit::singleline(&mut view.preset.languages).char_limit(80)
                        .desired_width(112.).hint_text("Default · en, ta").margin(theme::EDIT_MARGIN)).labelled_by(label.id);
                    if edit.changed() {
                        // Refresh language-dependent track pairs and sizes on the next inspection.
                        view.rows.clear();
                        view.error = None;
                    }
                    let saved = app.settings.video.sites.get(&site);
                    let current = saved == Some(&view.preset);
                    let caption = if current { "Preset saved" } else { "Save for this site" };
                    if button(ui, !view.private && !current, caption).on_hover_text("Remember quality, format and audio languages for this host.").clicked() {
                        if let Err(e) = app.save_site_preset(presets::SiteEdit { host: site.clone(), preset: Some(view.preset.clone()) }) {
                            view.error = Some(e);
                        }
                    }
                    if app.settings.video.sites.contains_key(&site) && button(ui, !view.private, "Reset").clicked() {
                        if let Err(e) = app.save_site_preset(presets::SiteEdit { host: site.clone(), preset: None }) {
                            view.error = Some(e);
                        } else {
                            view.preset = app.settings.video.for_page(&view.url);
                            view.rows.clear();
                        }
                    }
                    ui.add(egui::Label::new(egui::RichText::new(site).color(look.text_secondary)).truncate());
                });
            }
            if old != view.preset {
                for row in &mut view.rows {
                    row.choice = view.preset.choice(&row.video);
                }
            }
        });
        if let Some(job) = &view.work {
            ctx.request_repaint_after(Duration::from_millis(125));
            ui.horizontal(|ui| {
                ui.spinner();
                if view.resolving == 0 {
                    ui.label("Looking for video and audio formats…");
                } else {
                    ui.label(format!("Loading formats for selected videos   {} / {}", job.done(), view.resolving));
                }
                if button(ui, true, "Stop").clicked() {
                    action = Action::Stop;
                }
            });
        }
        if let Some(e) = &view.error {
            ui.colored_label(look.danger, e);
        }
        let mut caption = "Continue";
        let mut submit = Action::Start;
        let mut many = false;
        let mut valid = false;
        if !view.rows.is_empty() && view.work.is_none() {
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{} found", view.rows.len())).font(theme::semibold(14.)));
                if ui.link("Select all").clicked() {
                    for row in &mut view.rows {
                        row.selected = true;
                    }
                }
                if ui.link("Clear").clicked() {
                    for row in &mut view.rows {
                        row.selected = false;
                    }
                }
                if view.rows.iter().any(|row| row.video.info.playlist_position.is_some()) {
                    super::playlist_numbering(ui, &mut view.playlist_names);
                }
                if view.rows.len() >= discover::MAX_ENTRIES {
                    note(ui, "Showing the first 200 entries");
                }
            });
            egui::ScrollArea::vertical().id_salt("video_choices").max_height(310.).auto_shrink([false, true]).show_rows(
                ui,
                58.,
                view.rows.len(),
                |ui, range| {
                    for i in range {
                        ui.push_id(i, |ui| row_ui(ui, &mut view.rows[i], app, view.private, view.playlist_names));
                    }
                },
            );
            let mut selected = 0;
            let mut deferred = 0;
            let mut size = 0u64;
            let mut scratch = 0u64;
            let mut unknown = 0;
            let mut missing_audio = 0;
            for row in view.rows.iter().filter(|r| r.selected) {
                selected += 1;
                if row.video.deferred {
                    deferred += 1;
                }
                let media = row.video.metadata(row.choice);
                if !row.video.deferred && view.preset.quality == Quality::Audio && !media.audio_only {
                    missing_audio += 1;
                }
                if let Some(bytes) = media.estimate {
                    size = size.saturating_add(bytes);
                    if row.video.variants.get(row.choice).is_some_and(|v| v.stream) {
                        scratch = scratch.saturating_add(super::budget(DownloadKind::Hls, bytes).1);
                    }
                } else {
                    unknown += 1;
                }
            }
            valid = selected > 0;
            if selected > 1 && view.rows.iter().any(|r| r.selected && r.video.info.live) {
                valid = false;
                ui.colored_label(look.warning, "Select a live broadcast on its own to start recording.");
            }
            let mut summary = format!("{selected} selected");
            if size > 0 {
                summary.push_str(&format!("   ·   ~{} output", format_bytes(size)));
            }
            if scratch > 0 {
                summary.push_str(&format!("   ·   up to ~{} temporary", format_bytes(scratch)));
            }
            if unknown > 0 {
                summary.push_str(&format!("   ·   {unknown} sizes unknown"));
            }
            note(ui, &summary);
            if missing_audio > 0 {
                ui.colored_label(look.warning, format!("{missing_audio} selected as video. Convert to audio after download if needed."));
            }
            if deferred > 0 {
                caption = "Load formats";
                submit = Action::Resolve;
            } else if selected > 1 {
                many = true;
                caption = "Add and start queue";
                ui.horizontal(|ui| {
                    ui.label("Queue");
                    let queues = &app.settings.queues;
                    let selected = queues.iter().find(|q| q.id == view.queue).map_or("Choose", |q| q.name.as_str());
                    valid &= queues.iter().any(|q| q.id == view.queue);
                    let combo = egui::ComboBox::from_id_salt("playlist_queue").selected_text(selected).width(166.).show_ui(ui, |ui| {
                        for q in queues {
                            ui.selectable_value(&mut view.queue, q.id, &q.name);
                        }
                    });
                    name_combo(&combo, "Queue", selected);
                    crate::gui::views::dialog_ui::priority_picker(ui, &mut view.priority);
                    note(ui, "Skip duplicates.");
                });
            }
        }
        ui.separator();
        ui.horizontal(|ui| {
            if button(ui, true, "Back").clicked() {
                action = Action::Back;
            }
            if view.rows.is_empty() && view.work.is_none() && video::web_url(&view.url).is_some() {
                let icon = http::flaticon_icon(&view.url);
                let page = icon.as_ref().and_then(|i| i.page.as_deref())
                    .or_else(|| http::torupload_page(&view.url).then(|| view.url.trim()));
                if let Some(page) = page {
                    if view.private {
                        if button(ui, true, "Copy link for private window").clicked() {
                            ctx.copy_text(page.to_owned());
                        }
                    } else if primary_button(ui, true, "Open in browser").clicked() {
                        match open::that(page) {
                            Ok(()) => action = Action::Close,
                            Err(_) => view.error = Some("Could not open the browser. Copy the link into your browser.".into()),
                        }
                    }
                } else if icon.is_none() && button(ui, true, "File info").clicked() {
                    action = Action::File;
                }
            }
            right_buttons(ui, |ui| {
                if !view.rows.is_empty() && view.work.is_none() {
                    if primary_button(ui, valid, caption).clicked() {
                        action = submit;
                    }
                    if many && button(ui, valid, "Add to queue").clicked() {
                        action = Action::Queue;
                    }
                }
                if button(ui, true, "Cancel").clicked() {
                    action = Action::Close;
                }
            });
        });
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            action = Action::Close;
        }
    });
    if !open {
        action = Action::Close;
    }
    match action {
        Action::Close => {
            app.close_add_dialog();
            return;
        }
        Action::File | Action::Back => {
            view.back(app, if action == Action::File { AddStep::Info } else { AddStep::Address });
            return;
        }
        Action::Inspect => {
            view.automatic = false;
            view.inspect(app, ctx);
        }
        Action::Resolve => view.resolve(app, ctx),
        Action::Stop => {
            view.work = None;
            view.resolving = 0;
        }
        Action::Queue | Action::Start => {
            view.submit(app, action == Action::Start);
            return;
        }
        Action::None => {}
    }
    app.inspector = Some(view);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropped_pages_and_clipboard_playlists_keep_file_and_browser_requests_intact() {
        let page = IpcMessage { url: "https://site.example/watch?id=2".into(), ..Default::default() };
        assert!(inspect_incoming(&page));
        assert!(!inspect_incoming(&IpcMessage { url: "https://files.example/export?token=test".into(), ..page.clone() }));
        assert!(inspect_incoming(&IpcMessage { url: "https://cdn.example/master.m3u8?token=test".into(), ..page.clone() }));
        assert!(inspect_incoming(&IpcMessage { from_clipboard: true, url: "https://cdn.example/master.m3u8".into(), ..page.clone() }));
        assert!(!inspect_incoming(&IpcMessage { from_browser: true, ..page.clone() }));
        assert!(!inspect_incoming(&IpcMessage { silent: true, ..page.clone() }));
        assert!(!inspect_incoming(&IpcMessage { dir: Some("Video".into()), ..page.clone() }));
        assert!(!inspect_incoming(&IpcMessage { cookies: Some("test=x".into()), ..page.clone() }));
        assert!(!inspect_incoming(&IpcMessage { url: "https://site.example/clip.zip".into(), ..page }));
    }

    #[test]
    fn selected_format_preserves_video_audio_title_and_privacy_without_credentials() {
        let video = Video {
            info: video::Media { title: "Music / demo".into(), page: "https://site.example/watch".into(), ..Default::default() },
            variants: vec![
                Variant { url: "https://cdn.example/hi".into(), height: 2160, ext: "mp4".into(), ..Default::default() },
                Variant {
                    url: "https://cdn.example/low".into(),
                    height: 720,
                    ext: "mp4".into(),
                    stream: true,
                    audio: Some("https://cdn.example/sound".into()),
                    bytes: Some(900),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let row = Row::new(video, &SitePreset { quality: Quality::Hd, ..Default::default() });
        let msg = row.message(true, Default::default()).unwrap();
        assert_eq!(msg.filename.as_deref(), Some("Music _ demo.mp4"));
        assert_eq!(msg.url, "https://cdn.example/low");
        assert_eq!(msg.media.estimate, Some(900));
        assert_eq!(msg.audio_url.as_deref(), Some("https://cdn.example/sound"));
        assert!(msg.cookies.is_none());
        assert!(msg.private && msg.hls);
        let mut row = row;
        row.video.info.playlist_position = Some(video::PlaylistPosition { index: 2, count: 6 });
        let named = row.message(true, Default::default()).unwrap();
        assert_eq!(named.filename.as_deref(), Some("02 - Music _ demo.mp4"));
        assert_eq!(named.media.title, "Music / demo");
        row.video.info.title = "Long".repeat(80);
        let long = row.message(false, Default::default()).unwrap().filename.unwrap();
        assert!(long.starts_with("02 - ") && long.ends_with(".mp4") && long.chars().count() <= 200);
        assert!(Row::new(Video::default(), &SitePreset::default()).message(false, Default::default()).is_none());
    }
}
