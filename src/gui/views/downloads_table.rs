use std::cmp::Ordering;

use eframe::egui::{self, vec2, RichText, Sense, Stroke, Ui, Vec2};
use egui_extras::{Column, TableBuilder};

use super::controls::{progress_track, status_color};
use super::media_list;
use crate::gui::icons::Icon;
use crate::gui::state::{CategoryFilter, DownloadItem, DownloadStatus, KlippoApp, SortColumn};
use crate::gui::system;
use crate::gui::theme;

fn matches_download(d: &DownloadItem, category: CategoryFilter, status: Option<DownloadStatus>, query: &str) -> bool {
    CategoryFilter::groups(d).any(|c| c == category)
        && match status {
            Some(DownloadStatus::Downloading) => d.status.is_active(),
            Some(s) => d.status == s,
            None => true,
        }
        && (query.is_empty()
            || d.filename.to_lowercase().contains(query)
            || d.description.to_lowercase().contains(query)
            || d.media.channel.to_lowercase().contains(query)
            || d.media.playlist.to_lowercase().contains(query)
            || d.media.title.to_lowercase().contains(query)
            || d.media.quality_text().to_lowercase().contains(query)
            || d.media.page.to_lowercase().contains(query)
            || d.url.to_lowercase().contains(query)
            || d.referer.as_deref().is_some_and(|site| site.to_lowercase().contains(query)))
}

impl KlippoApp {
    /// An item can leave a filtered view when a transfer changes state.
    /// Never let a shortcut operate on an invisible selection.
    pub fn retain_visible_selection(&mut self) {
        if self.selection.is_empty() && self.selected_id.is_none() {
            return;
        }
        let query = self.library_query.trim().to_lowercase();
        for item in &self.downloads {
            if (self.selection.contains(&item.id) || self.selected_id == Some(item.id))
                && !matches_download(item, self.selected_category, self.status_filter, &query)
            {
                self.selection.remove(&item.id);
                if self.selected_id == Some(item.id) {
                    self.selected_id = None;
                }
            }
        }
    }

    pub fn visible_ids(&self) -> Vec<u64> {
        self.visible_items().iter().map(|d| d.id).collect()
    }

    fn visible_items(&self) -> Vec<&DownloadItem> {
        let query = self.library_query.trim().to_lowercase();
        let mut items: Vec<_> =
            self.downloads.iter().filter(|d| matches_download(d, self.selected_category, self.status_filter, &query)).collect();
        if let Some((column, ascending)) = self.sort {
            items.sort_by(|a, b| {
                let ord = compare(a, b, column);
                if ascending {
                    ord
                } else {
                    ord.reverse()
                }
            });
        }
        items
    }
}

fn compare(a: &DownloadItem, b: &DownloadItem, column: SortColumn) -> Ordering {
    match column {
        SortColumn::Name => a.filename.to_lowercase().cmp(&b.filename.to_lowercase()),
        SortColumn::Size => a.total_size.cmp(&b.total_size),
        SortColumn::Status => a
            .progress_fraction()
            .partial_cmp(&b.progress_fraction())
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.status.display_text().cmp(b.status.display_text())),
        SortColumn::TimeLeft => a.eta_seconds.cmp(&b.eta_seconds),
        SortColumn::Speed => a.speed_bps.partial_cmp(&b.speed_bps).unwrap_or(Ordering::Equal),
        SortColumn::LastTry => a.last_try_string().cmp(b.last_try_string()),
        SortColumn::Description => a.description.cmp(&b.description),
        SortColumn::SavePath => a.save_path.cmp(&b.save_path),
        SortColumn::Referer => a.referer.cmp(&b.referer),
    }
}

/// Table columns (key, header), for the detailed view. The file name is always shown.
pub const COLUMNS: [(&str, &str); 11] = [
    ("name", "File name"),
    ("q", "Queue"),
    ("size", "Size"),
    ("status", "Status"),
    ("time_left", "Time left"),
    ("speed", "Speed"),
    ("progress", "Progress"),
    ("last_try", "Last attempt"),
    ("description", "Description"),
    ("save_to", "Save to"),
    ("referer", "Referer"),
];

fn column_spec(key: &str) -> (Column, Option<SortColumn>) {
    match key {
        "name" => (Column::initial(180.0).at_least(80.0).clip(true), Some(SortColumn::Name)),
        "q" => (Column::initial(52.0).at_least(25.0).clip(true), None),
        "size" => (Column::initial(82.0).at_least(40.0).clip(true), Some(SortColumn::Size)),
        "status" => (Column::initial(110.0).at_least(40.0).clip(true), Some(SortColumn::Status)),
        "time_left" => (Column::initial(74.0).at_least(40.0).clip(true), Some(SortColumn::TimeLeft)),
        "speed" => (Column::initial(95.0).at_least(40.0).clip(true), Some(SortColumn::Speed)),
        "progress" => (Column::initial(120.0).at_least(60.0), None),
        "last_try" => (Column::initial(125.0).at_least(60.0).clip(true), Some(SortColumn::LastTry)),
        "description" => (Column::initial(110.0).at_least(40.0).clip(true), Some(SortColumn::Description)),
        "save_to" => (Column::initial(160.0).at_least(60.0).clip(true), Some(SortColumn::SavePath)),
        _ => (Column::initial(160.0).at_least(60.0).clip(true), Some(SortColumn::Referer)),
    }
}

impl KlippoApp {
    /// "Find" / F3: selects the next row that matches the "Find file" settings.
    pub fn find_next(&mut self) {
        let needle = self.search_query.trim().to_string();
        if needle.is_empty() {
            self.focus_search = true;
            return;
        }
        let o = self.find_options.clone();
        let norm = |s: &str| if o.match_case { s.to_string() } else { s.to_lowercase() };
        let needle = norm(&needle);
        let hit = |text: &str| {
            let text = norm(text);
            if o.whole {
                text == needle
            } else {
                text.contains(&needle)
            }
        };
        let matches = |d: &DownloadItem| {
            (o.in_name && hit(&d.filename))
                || (o.in_description && hit(&d.description))
                || (o.in_site && (hit(&d.url) || d.referer.as_deref().is_some_and(hit)))
        };
        let visible = self.visible_ids();
        let start = self.selected_id.and_then(|id| visible.iter().position(|v| *v == id)).map(|p| p + 1).unwrap_or(0);
        let found = (0..visible.len()).map(|k| visible[(start + k) % visible.len()]).find(|id| self.item(*id).is_some_and(matches));
        match found {
            Some(id) => {
                self.select_only(id);
                self.reveal_row = Some(id);
            }
            None => self.set_status(format!("\"{}\" was not found", self.search_query.trim())),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum TableAction {
    PauseOne,
    ResumeOne,
    Schedule,
    Open,
    OpenWith,
    OpenFolder,
    Preview,
    CheckVideo,
    RepairVideo,
    StopRepair,
    Convert,
    Resume,
    Stop,
    Redownload,
    RefreshAddress,
    CopyLink,
    ShowProgress,
    ShowProperties,
    Priority(crate::gui::queues::Priority),
    MoveToQueue(u32),
    RemoveFromQueue,
    Delete,
}

/// Defer actions until the list has finished reading the downloads.
#[derive(Default)]
pub(super) struct ListEvents {
    pub sort_click: Option<SortColumn>,
    clicked: Option<u64>,
    double_clicked: Option<u64>,
    pub action: Option<(u64, TableAction)>,
}

impl ListEvents {
    pub fn row(&mut self, response: egui::Response, app: &KlippoApp, item: &DownloadItem) {
        let id = item.id;
        let selected = app.selection.contains(&id);
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::SelectableLabel,
                true,
                selected,
                format!("{} · {} · {}", item.filename, item.status.display_text(), item.size_string()),
            )
        });
        if response.clicked() || (response.secondary_clicked() && !selected) {
            self.clicked = Some(id);
        }
        if response.double_clicked() {
            self.double_clicked = Some(id);
        }
        response.context_menu(|ui| context_menu(ui, item, &app.settings.queues, &mut self.action));
    }

    pub fn more(&mut self, button: &egui::Response, app: &KlippoApp, item: &DownloadItem) {
        let id = button.id.with("actions");
        let mut menu = egui::menu::BarState::load(&button.ctx, id);
        menu.bar_menu(button, |ui| context_menu(ui, item, &app.settings.queues, &mut self.action));
        menu.store(&button.ctx, id);
    }
}

pub fn render_downloads_table(app: &mut KlippoApp, ui: &mut Ui) {
    let reveal = app.reveal_row.take();
    let items = app.visible_items();
    if items.is_empty() {
        media_list::empty(app, ui);
        return;
    }
    let scroll = reveal.and_then(|id| items.iter().position(|d| d.id == id));
    let modifiers = ui.input(|i| i.modifiers);
    ui.style_mut().interaction.selectable_labels = false;
    let mut events = ListEvents::default();
    if app.selected_category == CategoryFilter::VideoLibrary {
        super::video_library::render(app, ui, &items, scroll, &mut events);
    } else if app.settings.detailed_view {
        detail_table(app, ui, &items, scroll, &mut events);
    } else {
        media_list::render(app, ui, &items, scroll, &mut events);
    }
    let ListEvents { sort_click, clicked, double_clicked, action } = events;
    let visible = if clicked.is_some() && modifiers.shift { items.iter().map(|d| d.id).collect::<Vec<_>>() } else { Vec::new() };

    if let Some(column) = sort_click {
        app.sort = match app.sort {
            Some((c, asc)) if c == column => Some((c, !asc)),
            _ => Some((column, true)),
        };
    }

    // Windows Explorer style selection.
    if let Some(id) = clicked {
        if modifiers.command {
            if !app.selection.remove(&id) {
                app.selection.insert(id);
            }
            app.selected_id = if app.selection.contains(&id) { Some(id) } else { app.selection.last().copied() };
        } else if modifiers.shift {
            let anchor = app.selected_id.unwrap_or(id);
            app.selected_id = Some(anchor);
            let a = visible.iter().position(|v| *v == anchor).unwrap_or(0);
            let b = visible.iter().position(|v| *v == id).unwrap_or(0);
            let (lo, hi) = (a.min(b), a.max(b));
            app.selection = visible[lo..=hi].iter().copied().collect();
        } else {
            app.select_only(id);
        }
    }

    if let Some(id) = double_clicked {
        if let Some(item) = app.item(id) {
            if item.status == DownloadStatus::Completed {
                system::open_file(&item.save_path);
            } else {
                app.show_progress_window(id);
            }
        }
    }

    if let Some((id, act)) = action {
        // Actions apply to the whole selection when the clicked row is part of it.
        let targets = if app.selection.contains(&id) { app.selected_ids() } else { vec![id] };
        match act {
            TableAction::PauseOne => app.pause_download(id),
            TableAction::ResumeOne => app.resume_download(id),
            TableAction::Schedule => app.edit_schedule(id),
            TableAction::Preview => app.preview_video(id, ui.ctx()),
            TableAction::CheckVideo => app.check_saved_video(id),
            TableAction::RepairVideo => app.repair_saved_video(id),
            TableAction::StopRepair => app.stop_repair(id),
            TableAction::Convert => app.convert_media(id),
            TableAction::Open => {
                if let Some(item) = app.item(id).filter(|i| i.status == DownloadStatus::Completed) {
                    system::open_file(&item.save_path);
                }
            }
            TableAction::OpenWith => {
                if let Some(item) = app.item(id).filter(|i| i.status == DownloadStatus::Completed) {
                    system::open_with(&item.save_path);
                }
            }
            TableAction::OpenFolder => {
                if let Some(item) = app.item(id) {
                    system::reveal_in_folder(&item.save_path);
                }
            }
            TableAction::Resume => {
                for t in targets {
                    app.resume_download(t);
                }
            }
            TableAction::Stop => {
                for t in targets {
                    app.pause_download(t);
                }
            }
            TableAction::Redownload => app.redownload(id),
            TableAction::RefreshAddress => app.open_refresh_dialog(id),
            TableAction::CopyLink => {
                let links: Vec<String> = targets.iter().filter_map(|t| app.item(*t)).map(|d| d.url.clone()).collect();
                app.copy_to_clipboard(&links.join("\r\n"));
            }
            TableAction::ShowProgress => app.show_progress_window(id),
            TableAction::ShowProperties => app.show_file_properties_dialog = Some(id),
            TableAction::Priority(p) => app.set_priority(&targets, p),
            TableAction::MoveToQueue(q) => app.set_queue(&targets, Some(q)),
            TableAction::RemoveFromQueue => app.set_queue(&targets, None),
            TableAction::Delete => app.request_delete(targets),
        }
    }
}

fn detail_table(app: &KlippoApp, ui: &mut Ui, items: &[&DownloadItem], scroll: Option<usize>, events: &mut ListEvents) {
    let look = theme::current(ui.ctx());
    let columns: Vec<_> =
        COLUMNS.iter().copied().filter(|(key, _)| *key == "name" || !app.settings.hidden_columns.iter().any(|h| h == key)).collect();
    ui.spacing_mut().item_spacing = vec2(10., 0.);
    egui::ScrollArea::horizontal().auto_shrink([false, false]).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        let mut builder = TableBuilder::new(ui)
            .id_salt(&columns)
            .striped(false)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .min_scrolled_height(0.);
        if let Some(index) = scroll {
            builder = builder.scroll_to_row(index, None);
        }
        for (i, (key, _)) in columns.iter().enumerate() {
            let column = if i + 1 == columns.len() { Column::remainder().at_least(90.).clip(true) } else { column_spec(key).0 };
            builder = builder.column(column);
        }
        builder
            .header(34., |mut header| {
                for &(key, label) in &columns {
                    let column = column_spec(key).1;
                    header.col(|ui| {
                        let cell = ui.max_rect().expand2(vec2(5., 0.));
                        ui.painter().rect_filled(cell, 0., look.table_header_bg);
                        let arrow = sort_arrow(app.sort, column);
                        let title = RichText::new(format!("{label}{arrow}")).font(theme::semibold(12.)).color(look.text_secondary);
                        if let Some(c) = column {
                            if ui.add(egui::Label::new(title).truncate().sense(Sense::click())).clicked() {
                                events.sort_click = Some(c);
                            }
                        } else {
                            ui.add(egui::Label::new(title).truncate());
                        }
                    });
                }
            })
            .body(|body| {
                body.rows(32., items.len(), |mut row| {
                    let item = items[row.index()];
                    row.set_selected(app.selection.contains(&item.id));
                    for &(key, _) in &columns {
                        row.col(|ui| {
                            let cell = ui.max_rect().expand2(vec2(5., 0.));
                            ui.painter().hline(cell.x_range(), cell.bottom() - 0.5, Stroke::new(1.0_f32, look.grid_line));
                            let color = status_color(&look, item.status);
                            match key {
                                "name" => {
                                    let (r, _) = ui.allocate_exact_size(Vec2::splat(18.), Sense::hover());
                                    Icon::Category(item.category).paint(ui.painter(), r, look.accent);
                                    ui.add(egui::Label::new(RichText::new(&item.filename).font(theme::semibold(12.5))).truncate())
                                        .on_hover_text(crate::gui::state::display_link(&item.url, item.private));
                                }
                                "q" => {
                                    if let Some(q) = item.queue {
                                        let (r, resp) = ui.allocate_exact_size(Vec2::splat(17.), Sense::hover());
                                        Icon::Queue.paint(ui.painter(), r, look.accent);
                                        resp.on_hover_text(app.queue_name(q));
                                    }
                                }
                                "status" => {
                                    let mut status = item.display_status();
                                    if !item.saving_chapters() && item.total_size.is_some() && (item.status.is_active() || item.status == DownloadStatus::Paused) {
                                        status = format!("{status}  {:.0}%", item.progress_fraction() * 100.);
                                    }
                                    if item.priority != Default::default() {
                                        status.push_str(&format!(" · {}", item.priority.label()));
                                    }
                                    let label = ui.add(egui::Label::new(RichText::new(status).color(color)).truncate());
                                    if let Some(when) = item.schedule {
                                        label.on_hover_text(when.label());
                                    } else if let Some(e) = &item.error_message {
                                        label.on_hover_text(e);
                                    }
                                }
                                "progress" => {
                                    let width = (ui.available_width() - 48.).max(8.);
                                    let (r, _) = ui.allocate_exact_size(vec2(width, 5.), Sense::hover());
                                    progress_track(ui.painter(), r, item.progress_fraction(), color, look.progress_bg);
                                    let text = if item.total_size.is_none() && item.status != DownloadStatus::Completed {
                                        "—".to_string()
                                    } else {
                                        format!("{:.1}%", item.progress_fraction() * 100.)
                                    };
                                    ui.label(text);
                                }
                                _ => {
                                    let text = match key {
                                        "size" => item.size_string(),
                                        "speed" => item.speed_string(),
                                        "time_left" => item.eta_string(),
                                        "last_try" => item.last_try_string().to_owned(),
                                        "description" => item.description.clone(),
                                        "save_to" => item.save_path.parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default(),
                                        _ => item.referer.as_deref().map(|s| crate::gui::state::display_link(s, item.private)).unwrap_or_default(),
                                    };
                                    ui.add(egui::Label::new(RichText::new(text).color(look.text_secondary)).truncate());
                                }
                            }
                        });
                    }
                    events.row(row.response(), app, item);
                });
            });
    });
}

pub(super) fn sort_arrow(sort: Option<(SortColumn, bool)>, column: Option<SortColumn>) -> &'static str {
    match (sort, column) {
        (Some((s, asc)), Some(c)) if s == c => {
            if asc {
                "  ↑"
            } else {
                "  ↓"
            }
        }
        _ => "",
    }
}

fn pick(ui: &mut Ui, action: &mut Option<(u64, TableAction)>, id: u64, enabled: bool, label: &str, act: TableAction) {
    if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
        *action = Some((id, act));
        ui.close_menu();
    }
}

fn context_menu(ui: &mut Ui, item: &DownloadItem, queues: &[crate::gui::queues::QueueConfig], action: &mut Option<(u64, TableAction)>) {
    theme::menu_style(ui);
    let height = (ui.ctx().screen_rect().height() - 24.).max(60.);
    egui::ScrollArea::vertical().max_height(height).show(ui, |ui| context_actions(ui, item, queues, action));
}

fn context_actions(ui: &mut Ui, item: &DownloadItem, queues: &[crate::gui::queues::QueueConfig], action: &mut Option<(u64, TableAction)>) {
    let id = item.id;
    let completed = item.status == DownloadStatus::Completed;

    if item.is_video() {
        pick(ui, action, id, item.can_preview(), "Preview video...", TableAction::Preview);
        if completed && item.checkable_video() {
            pick(ui, action, id, true, "Check video", TableAction::CheckVideo);
        }
        if (completed || item.status == DownloadStatus::Blocked) && item.checkable_video() && item.expected_hash.trim().is_empty() {
            pick(ui, action, id, true, "Check and repair video", TableAction::RepairVideo);
        }
        if item.repairing {
            pick(ui, action, id, true, "Stop repair", TableAction::StopRepair);
        }
    }
    if item.can_convert() {
        pick(ui, action, id, true, "Convert media...", TableAction::Convert);
    }
    if completed {
        pick(ui, action, id, true, "Open", TableAction::Open);
        if item.media.selected_chapters() <= 1 {
            pick(ui, action, id, true, "Open with...", TableAction::OpenWith);
        }
    }
    pick(ui, action, id, true, "Open folder", TableAction::OpenFolder);
    ui.separator();
    if item.status == DownloadStatus::Blocked {
        pick(ui, action, id, true, "Check file again", TableAction::ResumeOne);
    } else {
        pick(ui, action, id, item.status.can_start(), item.resume_label(), TableAction::Resume);
    }
    pick(ui, action, id, item.can_stop(), if item.media.live { "Stop & save recording" } else { "Stop download" }, TableAction::Stop);
    if item.can_schedule() {
        pick(ui, action, id, true, if item.schedule.is_some() { "Edit schedule…" } else { "Schedule download…" }, TableAction::Schedule);
    }
    if !item.media.live {
        ui.menu_button("Priority", |ui| {
            for p in crate::gui::queues::Priority::ALL {
                let marker = if p == item.priority { "• " } else { "" };
                pick(ui, action, id, true, &format!("{marker}{}", p.label()), TableAction::Priority(p));
            }
        });
    }
    pick(ui, action, id, !item.status.is_active(), "Redownload", TableAction::Redownload);
    let refreshable = crate::gui::refresh::refreshable(item);
    pick(ui, action, id, refreshable, "Refresh download address...", TableAction::RefreshAddress);
    ui.separator();
    pick(ui, action, id, true, "Copy download link", TableAction::CopyLink);
    pick(ui, action, id, !completed, "Show download progress", TableAction::ShowProgress);
    pick(ui, action, id, true, "Properties...", TableAction::ShowProperties);
    // A finished file can go only into a synchronization queue, which checks it again.
    let targets: Vec<_> = queues.iter().filter(|q| !completed || q.repeat_enabled).collect();
    if !targets.is_empty() && !item.media.live {
        ui.menu_button("Move to queue", |ui| {
            crate::gui::theme::menu_style(ui);
            for q in targets {
                let (qid, name) = (&q.id, &q.name);
                let label = if item.queue == Some(*qid) { format!("• {}", name) } else { name.clone() };
                pick(ui, action, id, true, &label, TableAction::MoveToQueue(*qid));
            }
        });
    }
    if item.queue.is_some() {
        pick(ui, action, id, true, "Remove from queue", TableAction::RemoveFromQueue);
    }
    ui.separator();
    pick(ui, action, id, true, "Delete...", TableAction::Delete);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::state::{Category, DownloadKind};

    fn video() -> DownloadItem {
        serde_json::from_value(serde_json::json!({
            "id": 1, "url": "https://cdn.example.org/clip?token=abc", "filename": "Seaside.MP4",
            "save_path": "Seaside.MP4", "category": "Video", "downloaded_bytes": 0,
            "status": "Connecting", "speed_bps": 0.0, "date_added": "", "resumable": true,
            "connections": 4, "segments": [], "description": "Travel notes", "queue": 3,
            "referer": "https://FILMS.example.org/watch?private=123"
        }))
        .unwrap()
    }

    #[test]
    fn active_filter_includes_connecting_and_downloading_in_the_selected_group() {
        let mut file = video();
        let active = Some(DownloadStatus::Downloading);
        for state in [DownloadStatus::Connecting, DownloadStatus::Downloading] {
            file.status = state;
            assert!(matches_download(&file, CategoryFilter::UnfinishedIn(Category::Video), active, "seaside"));
            assert!(matches_download(&file, CategoryFilter::Queue(3), active, ""));
            assert!(!matches_download(&file, CategoryFilter::Queue(4), active, ""));
            assert!(!matches_download(&file, CategoryFilter::Finished, active, ""));
        }
        file.status = DownloadStatus::Paused;
        assert!(!matches_download(&file, CategoryFilter::All, active, ""));
        assert!(matches_download(&file, CategoryFilter::Category(Category::Video), Some(DownloadStatus::Paused), ""));
    }

    #[test]
    fn completed_files_move_between_sidebar_groups_and_stay_searchable() {
        let mut file = video();
        file.status = DownloadStatus::Completed;
        assert!(matches_download(&file, CategoryFilter::VideoLibrary, None, "seaside"));
        file.media.audio_only = true;
        assert!(!matches_download(&file, CategoryFilter::VideoLibrary, None, ""));
        file.media.audio_only = false;
        for query in ["seaside.mp4", "travel", "cdn.example", "films.example"] {
            assert!(matches_download(&file, CategoryFilter::FinishedIn(Category::Video), None, query));
        }
        assert!(!matches_download(&file, CategoryFilter::Unfinished, None, ""));
        assert!(!matches_download(&file, CategoryFilter::FinishedIn(Category::Music), None, ""));
        assert!(!matches_download(&file, CategoryFilter::All, None, "missing"));
        file.queue = None;
        assert!(!matches_download(&file, CategoryFilter::Queue(3), None, ""));
    }

    #[test]
    fn media_metadata_contains_only_the_format_and_source_host() {
        let mut file = video();
        assert_eq!(media_list::source(&file), "MP4  ·  films.example.org");
        file.kind = DownloadKind::Hls;
        file.referer = None;
        assert_eq!(media_list::source(&file), "HLS  ·  cdn.example.org");
        file.audio_url = Some("https://cdn.example.org/audio.m4a".into());
        assert_eq!(media_list::source(&file), "Stream  ·  cdn.example.org");
        file.url = "https://cdn.example.org/stream.m3u8?token=secret".into();
        assert_eq!(media_list::source(&file), "HLS  ·  cdn.example.org");
        file.url = "https://cdn.example.org/stream.mpd?token=secret#height=1080".into();
        assert_eq!(media_list::source(&file), "DASH  ·  cdn.example.org");
        file.kind = DownloadKind::Torrent;
        file.url = "magnet:?xt=urn:btih:example".into();
        assert_eq!(media_list::source(&file), "BitTorrent");
    }
}
