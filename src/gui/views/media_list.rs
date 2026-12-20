//! A responsive media list. Smaller windows move size and speed below the name.
use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Rect, RichText, Sense, Stroke, Ui, Vec2};

use super::controls::{action_button, focus_ring, icon_button_at, progress_track, status_color, text_line, ButtonStyle};
use super::downloads_table::{sort_arrow, ListEvents, TableAction};
use crate::gui::icons::{self, Icon};
use crate::gui::state::{server_of, CategoryFilter, DownloadItem, DownloadKind, DownloadStatus, KlippoApp, SortColumn};
use crate::gui::theme::{self, Theme};

struct Columns {
    name: f32,
    size: Option<f32>,
    status: f32,
    transfer: Option<f32>,
    actions: f32,
    tiles: bool,
}

impl Columns {
    /// Calculate offsets from the left edge just once for the header and all rows.
    fn for_width(width: f32) -> Self {
        let actions = width - 76.;
        let transfer = (width >= 670.).then_some(actions - (width * 0.155).clamp(112., 155.));
        let status = transfer.unwrap_or(actions) - (width * 0.26).clamp(118., 236.);
        let size = (width >= 560.).then_some(status - 96.);
        Self { name: if width < 425. { 6. } else { 14. }, size, status, transfer, actions, tiles: width >= 470. }
    }
}

#[cfg(test)]
#[test]
fn rows_and_headers_have_space_at_every_breakpoint() {
    // The smallest supported window at 200% zoom through a wide desktop.
    for width in 276..=1920 {
        let c = Columns::for_width(width as f32);
        let filename_left = c.name + if c.tiles { 50. } else { 0. };
        assert!(c.size.unwrap_or(c.status) - filename_left >= 76.);
        assert!(c.transfer.unwrap_or(c.actions) - c.status >= 117.9);
        assert!(c.actions + 63. < width as f32);
        assert_eq!(c.size.is_some(), width >= 560);
        assert_eq!(c.transfer.is_some(), width >= 670);
    }
}

pub(super) fn render(app: &KlippoApp, ui: &mut Ui, items: &[&DownloadItem], scroll: Option<usize>, events: &mut ListEvents) {
    let look = theme::current(ui.ctx());
    let width = ui.available_width();
    let columns = Columns::for_width(width);
    if ui.available_height() >= 95. {
        column_headers(ui, &columns, width, app, events, &look);
    }
    let height = if columns.transfer.is_none() { 68. } else { 63. };
    let mut area = egui::ScrollArea::vertical().id_salt("media_list").auto_shrink([false, false]);
    if let Some(index) = scroll {
        let y = (index as f32 + 0.5) * height - ui.available_height() / 2.;
        area = area.vertical_scroll_offset(y.max(0.));
    }
    area.show_rows(ui, height, items.len(), |ui, range| {
        for item in &items[range] {
            render_row(ui, item, &columns, height, app, events, &look);
        }
    });
}

fn column_headers(ui: &mut Ui, columns: &Columns, width: f32, app: &KlippoApp, events: &mut ListEvents, look: &Theme) {
    let (header, _) = ui.allocate_exact_size(vec2(width, 36.), Sense::hover());
    ui.painter().rect_filled(header, 8., look.table_header_bg);
    for (col, label, start, end) in [
        (SortColumn::Name, "File name", Some(columns.name), columns.size.unwrap_or(columns.status)),
        (SortColumn::Size, "Size", columns.size, columns.status),
        (SortColumn::Status, "Status", Some(columns.status), columns.transfer.unwrap_or(columns.actions)),
        (SortColumn::Speed, "Speed", columns.transfer, columns.actions),
    ] {
        let Some(x) = start else { continue };
        let rect = Rect::from_min_max(header.left_top() + vec2(x, 0.), header.left_bottom() + vec2(end - 4., 0.));
        let resp = ui.interact(rect, ui.id().with(("sort", label)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("Sort by {label}")));
        let arrow = sort_arrow(app.sort, Some(col));
        let color = if resp.hovered() || !arrow.is_empty() { look.accent } else { look.text_secondary };
        text_line(ui.painter(), rect, &format!("{label}{arrow}"), theme::semibold(12.5), color);
        focus_ring(ui, &resp, rect, look.accent);
        if resp.clicked() {
            events.sort_click = Some(col);
        }
    }
}

fn render_row(ui: &mut Ui, item: &DownloadItem, columns: &Columns, height: f32, app: &KlippoApp, events: &mut ListEvents, look: &Theme) {
    let id = ui.id().with(("download", item.id));
    let (_, row) = ui.allocate_space(vec2(ui.available_width(), height));
    let mut body = row;
    body.max.x = row.left() + columns.actions;
    let response = ui.interact(body, id, Sense::click());
    let selected = app.selection.contains(&item.id);
    let p = ui.painter();
    if selected || response.hovered() {
        p.rect_filled(row.shrink2(vec2(0., 1.)), 8., if selected { look.selection_bg } else { look.page_bg });
    }
    focus_ring(ui, &response, row, look.accent);
    p.hline(row.x_range(), row.bottom() - 0.5, Stroke::new(1.0_f32, look.grid_line));
    let cell = |x, end| Rect::from_min_max(row.left_top() + vec2(x, 0.), row.left_bottom() + vec2(end - 14., 0.));
    let mut name = cell(columns.name, columns.size.unwrap_or(columns.status));
    if columns.tiles {
        if let Some(texture) = app.covers.item(app, ui.ctx(), item) {
            let width = (name.width() - 88.).clamp(38., 66.);
            let rect = Rect::from_center_size(name.left_center() + vec2(width / 2., 0.), vec2(width, width * 9. / 16.));
            crate::gui::video::covers::paint(ui, rect, &texture);
            name.min.x += width + 12.;
        } else {
            let icon = Rect::from_center_size(name.left_center() + vec2(19., 0.), Vec2::splat(38.));
            icons::file_tile(p, icon, item.category, look);
            name.min.x += 50.;
        }
    }
    let mut metadata = source(item);
    if let Some(x) = columns.size {
        text_line(p, cell(x, columns.status), &item.size_string(), FontId::proportional(13.), look.text_primary);
    } else {
        metadata = format!("{}  ·  {metadata}", item.size_string());
    }
    if let Some(x) = columns.transfer {
        let transfer = cell(x, columns.actions);
        let speed = item.speed_string();
        let eta = item.eta_string();
        if speed.is_empty() && eta.is_empty() {
            text_line(p, transfer, "—", FontId::proportional(13.), look.text_secondary);
        } else {
            text_line(p, top_line(transfer), &speed, theme::semibold(13.), look.text_primary);
            if !eta.is_empty() {
                text_line(p, bottom_line(transfer), &format!("{eta} left"), FontId::proportional(12.), look.text_secondary);
            }
        }
    } else if item.status.is_active() && !item.speed_string().is_empty() {
        metadata = format!("{}  ·  {metadata}", item.speed_string());
    }
    text_line(p, top_line(name), &item.filename, theme::semibold(14.), look.text_primary);
    text_line(p, bottom_line(name), &metadata, FontId::proportional(12.), look.text_secondary);
    let status = cell(columns.status, columns.transfer.unwrap_or(columns.actions));
    status_cell(ui, status, item, look);

    let button = |x| Rect::from_center_size(row.left_center() + vec2(columns.actions + x, 0.), Vec2::splat(30.));
    let (icon, label, action) = match item.status {
        DownloadStatus::Completed => (Icon::Folder, "Open folder", TableAction::OpenFolder),
        DownloadStatus::Failed if crate::gui::refresh::recommend_refresh(item) => {
            (Icon::Retry, "Refresh download link", TableAction::RefreshAddress)
        }
        DownloadStatus::Failed => (Icon::Retry, "Retry download", TableAction::ResumeOne),
        DownloadStatus::Blocked => (Icon::Retry, "Check file again", TableAction::ResumeOne),
        DownloadStatus::Verifying | DownloadStatus::Merging | DownloadStatus::Converting => (Icon::Clock, "Show progress", TableAction::ShowProgress),
        s if item.media.live && s.transferring() => (Icon::Stop, "Stop & save recording", TableAction::PauseOne),
        s if s.transferring() && item.media.selected_chapters() > 0 && !item.resumable_transfer() => (Icon::Stop, "Stop download", TableAction::PauseOne),
        DownloadStatus::Downloading | DownloadStatus::Connecting => (Icon::Pause, "Pause download", TableAction::PauseOne),
        DownloadStatus::Queued if item.schedule.is_none() => (Icon::Play, "Start download", TableAction::ResumeOne),
        _ => (Icon::Play, item.resume_label(), TableAction::ResumeOne),
    };
    let color = if item.status == DownloadStatus::Completed { look.text_secondary } else { look.accent };
    if icon_button_at(ui, id.with("quick"), button(15.), icon, label, color).clicked() {
        events.action = Some((item.id, action));
    }
    let more = icon_button_at(ui, id.with("more"), button(48.), Icon::More, "More actions", look.text_secondary);
    events.more(&more, app, item);
    let response = response.on_hover_ui(|ui| {
        ui.label(egui::RichText::new(&item.filename).font(theme::semibold(13.)));
        ui.label(crate::gui::state::display_link(&item.url, item.private));
        if let Some(queue) = item.queue {
            ui.label(app.queue_name(queue));
        }
        if let Some(note) = &item.error_message {
            ui.colored_label(look.warning, note);
        }
    });
    events.row(response, app, item);
}

fn top_line(mut rect: Rect) -> Rect {
    rect.max.y = rect.center().y + 1.;
    rect.min.y = rect.max.y - 22.;
    rect
}
fn bottom_line(mut rect: Rect) -> Rect {
    rect.min.y = rect.center().y + 1.;
    rect.max.y = rect.min.y + 19.;
    rect
}

/// Only the hostname is shown at rest. A link can include signed query parameters.
pub(super) fn source(item: &DownloadItem) -> String {
    let site = item.referer.as_deref().and_then(server_of).or_else(|| server_of(&item.url));
    let kind = match item.kind {
        DownloadKind::Youtube => Some("YouTube"),
        DownloadKind::Hls => {
            let path = item.url.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
            Some(if path.ends_with(".mpd") || item.url.contains("#height=") {
                "DASH"
            } else if item.audio_url.is_some() && item.master_url.is_none() && !path.ends_with(".m3u8") && !path.ends_with(".m3u") {
                "Stream"
            } else {
                "HLS"
            })
        }
        DownloadKind::Torrent => Some("BitTorrent"),
        DownloadKind::Ftp => Some("FTP"),
        DownloadKind::Http => None,
    };
    let ext =
        std::path::Path::new(&item.filename).extension().and_then(|s| s.to_str()).filter(|s| s.len() <= 8).map(str::to_ascii_uppercase);
    let mut format = kind.map(str::to_owned).or(ext).unwrap_or_else(|| item.category.name());
    if item.priority != Default::default() {
        format = format!("{} priority  ·  {format}", item.priority.label());
    }
    if item.private {
        format = format!("Private  ·  {format}");
    }
    for text in [item.media.quality_text(), item.media.duration_text()] {
        if !text.is_empty() { format.push_str(&format!("  ·  {text}")); }
    }
    match site {
        Some(host) => format!("{format}  ·  {host}"),
        None => format,
    }
}

fn status_cell(ui: &Ui, rect: Rect, item: &DownloadItem, look: &Theme) {
    use DownloadStatus::*;
    let color = status_color(look, item.status);
    let p = ui.painter();
    if let Some(label) = item.recovery.label() {
        let short = if item.recovery.offline() && rect.width() < 135. { "Offline" } else { label };
        text_line(p, top_line(rect), short, theme::semibold(12.5), color);
        let hint = if item.downloaded_bytes > 0 {
            format!("{} saved", crate::gui::state::format_bytes(item.downloaded_bytes))
        } else {
            "Pause to stop".into()
        };
        text_line(p, bottom_line(rect), &hint, FontId::proportional(12.), look.text_secondary);
        return;
    }
    let label = if item.repairing { "Repairing video" } else { item.status.display_text() };
    if let Some(when) = item.schedule {
        text_line(p, top_line(rect), "Scheduled", theme::semibold(12.5), look.accent);
        text_line(p, bottom_line(rect), &when.label(), FontId::proportional(12.), look.text_secondary);
        return;
    }
    if let Some(step) = item.chapter_progress() {
        text_line(p, top_line(rect), &step, theme::semibold(12.5), color);
        let track = Rect::from_min_size(rect.left_center() + vec2(0., 7.), vec2(rect.width(), 5.));
        progress_track(p, track, item.progress_fraction(), color, look.progress_bg);
        return;
    }
    if matches!(item.status, Downloading | Paused) && item.total_size.is_some_and(|s| s > 0) {
        let fraction = item.progress_fraction();
        let top = top_line(rect);
        let percent = format!("{:.0}%", fraction * 100.);
        let bounds = p.text(top.right_center(), Align2::RIGHT_CENTER, percent, theme::semibold(12.), color);
        let left = Rect::from_min_max(top.left_top(), pos2(bounds.left() - 5., top.bottom()));
        text_line(p, left, if rect.width() < 140. && item.status == Downloading { "Active" } else { label }, theme::semibold(12.5), color);
        let track = Rect::from_min_size(rect.left_center() + vec2(0., 7.), vec2(rect.width(), 5.));
        progress_track(p, track, fraction, color, look.progress_bg);
    } else {
        let icon = match item.status {
            Completed => Icon::Check,
            Failed | Blocked => Icon::Error,
            Queued => Icon::Clock,
            Cancelled => Icon::Stop,
            Paused => Icon::Pause,
            _ => Icon::Download,
        };
        let font = theme::semibold(12.5);
        let width = p.layout_no_wrap(label.to_owned(), font.clone(), color).size().x + 40.;
        let badge = Rect::from_center_size(rect.left_center() + vec2(width / 2., 0.), vec2(width, 25.));
        p.rect_filled(badge, 12.5, look.tint(color));
        icon.paint(p, Rect::from_center_size(badge.left_center() + vec2(16., 0.), Vec2::splat(15.)), color);
        p.text(badge.left_center() + vec2(29., 0.), Align2::LEFT_CENTER, label, font, color);
    }
}

pub(super) fn empty(app: &mut KlippoApp, ui: &mut Ui) {
    let look = theme::current(ui.ctx());
    let filtered = !app.library_query.is_empty() || app.status_filter.is_some();
    let group = app.selected_category != CategoryFilter::All;
    let library = app.selected_category == CategoryFilter::VideoLibrary;
    let (title, hint, action) = if filtered {
        ("No matching downloads", "Try a different search or status.", "Clear filters")
    } else if library {
        ("Your video library", "Find a video or playlist to start your collection.", "Find videos")
    } else if group {
        ("Nothing here yet", "Downloads in this group will appear here.", "View all downloads")
    } else {
        ("No downloads yet", "Drop a link here or add one from your clipboard.", "Paste link")
    };
    let art = ui.available_height() >= 260.;
    let show_hint = ui.available_height() > 130. && ui.available_width() >= 300.;
    let show_title = ui.available_height() >= 75.;
    let h = (if art { 125. } else { 0. }) + (if show_hint { 27. } else { 0. }) + 86.;
    ui.add_space(((ui.available_height() - h) * 0.41).max(0.));
    ui.vertical_centered(|ui| {
        if art {
            let (r, _) = ui.allocate_exact_size(vec2(180., 125.), Sense::hover());
            if filtered {
                let rect = Rect::from_center_size(r.center(), Vec2::splat(82.));
                ui.painter().circle_filled(rect.center(), 41., look.selection_bg);
                Icon::Search.paint(ui.painter(), rect.shrink(20.), look.accent);
            } else {
                illustration(ui.painter(), r, &look);
            }
        }
        if show_title {
            ui.label(RichText::new(title).font(theme::semibold(21.)));
        }
        if show_hint {
            ui.add_space(6.);
            ui.label(RichText::new(hint).size(13.5).color(look.text_secondary));
        }
        ui.add_space(if show_title { 12. } else { 2. });
        let icon = if filtered {
            Icon::Close
        } else if library {
            Icon::Stream
        } else if group {
            Icon::List
        } else {
            Icon::Link
        };
        if action_button(ui, icon, action, ButtonStyle::Outline, false).clicked() {
            if filtered {
                app.library_query.clear();
                app.status_filter = None;
            } else if library {
                if !app.add.open {
                    app.open_add_url_dialog();
                    crate::gui::video::inspector::open(app, ui.ctx(), false);
                }
            } else if group {
                app.selected_category = CategoryFilter::All;
            } else {
                app.open_add_url_dialog();
            }
        }
    });
}

/// A stack of video frames with a play symbol and a download badge.
fn illustration(p: &egui::Painter, rect: Rect, look: &Theme) {
    let center = rect.center() - vec2(3., 2.);
    let frame = Rect::from_center_size(center, vec2(98., 67.));
    let tilt = |x: f32, y: f32| center + egui::emath::Rot2::from_angle(-0.16) * vec2(x - 7., y - 8.);
    let mut points = Vec::new();
    for (i, (x, y)) in [(37., 21.), (-37., 21.), (-37., -21.), (37., -21.)].into_iter().enumerate() {
        for t in 0..=6 {
            let a = (i as f32 + t as f32 / 6.) * std::f32::consts::FRAC_PI_2;
            points.push(tilt(x + 12. * a.cos(), y + 12. * a.sin()));
        }
    }
    p.add(egui::Shape::convex_polygon(points, look.violet.gamma_multiply(0.25), Stroke::NONE));
    p.rect_filled(frame.translate(vec2(0., 4.)), 13., look.accent.gamma_multiply(0.1));
    p.rect_filled(frame, 12., look.primary_button);
    p.add(egui::Shape::convex_polygon(
        vec![center + vec2(-8., -14.), center + vec2(15., 0.), center + vec2(-8., 14.)],
        Color32::WHITE,
        Stroke::new(2.0_f32, Color32::WHITE),
    ));
    let badge = frame.right_bottom() - vec2(2., 3.);
    p.circle_filled(badge, 23., look.list_bg);
    p.circle_filled(badge, 19.5, Color32::from_rgb(10, 161, 209));
    Icon::Download.paint(p, Rect::from_center_size(badge, Vec2::splat(22.)), Color32::WHITE);
    for (x, y, size, color) in
        [(-72., 10., 11., look.accent), (60., -38., 14., look.violet), (76., -15., 6., look.teal), (-49., 45., 6., look.teal)]
    {
        Icon::Add.paint(p, Rect::from_center_size(center + vec2(x, y), Vec2::splat(size)), color.gamma_multiply(0.74));
    }
}
