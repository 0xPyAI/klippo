//! Video library shares filtering, selection, keyboard shortcuts and the
//! context menu with the list. Render only the rows that are on screen.
use super::{
    controls::{focus_ring, icon_button_at, progress_track, status_color, text_line},
    downloads_table::{ListEvents, TableAction},
    media_list,
};
use crate::gui::{
    icons::Icon,
    state::{DownloadItem, DownloadStatus, KlippoApp},
    theme,
    video::covers,
};
use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Rect, Sense, Stroke, Ui, Vec2};

const GAP: f32 = 14.;
const FOOTER: f32 = 102.;
#[derive(Clone, Copy)]
struct Grid {
    columns: usize,
    card_width: f32,
    image_height: f32,
}
impl Grid {
    fn fit(width: f32) -> Self {
        let columns = (((width + GAP) / (226. + GAP)).floor() as usize).max(1);
        let card_width = ((width - GAP * (columns - 1) as f32) / columns as f32).max(1.);
        let image_height = ((card_width - 12.).max(1.) * 9. / 16.).round();
        Self { columns, card_width, image_height }
    }
    fn height(self) -> f32 {
        self.image_height + FOOTER
    }
}

pub(super) fn render(app: &KlippoApp, ui: &mut Ui, items: &[&DownloadItem], scroll: Option<usize>, events: &mut ListEvents) {
    let grid = Grid::fit((ui.available_width() - 12.).max(1.));
    let rows = items.len().div_ceil(grid.columns);
    let mut area = egui::ScrollArea::vertical().id_salt("video_library").auto_shrink([false, false]);
    ui.spacing_mut().item_spacing.y = GAP;
    if let Some(i) = scroll {
        let y = (i / grid.columns) as f32 * (grid.height() + GAP);
        area = area.vertical_scroll_offset((y + grid.height() / 2. - ui.available_height() / 2.).max(0.));
    }
    area.show_rows(ui, grid.height(), rows, |ui, range| {
        for row in range {
            let (_, line) = ui.allocate_space(vec2(ui.available_width(), grid.height()));
            let first = row * grid.columns;
            for (col, item) in items[first..(first + grid.columns).min(items.len())].iter().enumerate() {
                let rect =
                    Rect::from_min_size(line.min + vec2(col as f32 * (grid.card_width + GAP), 0.), vec2(grid.card_width, grid.height()));
                if ui.is_rect_visible(rect) {
                    card(app, ui, item, rect, events);
                }
            }
        }
    });
}

fn badge(ui: &Ui, rect: Rect, end: bool, label: &str) {
    if label.is_empty() {
        return;
    }
    let p = ui.painter();
    let width = (label.chars().count() as f32 * 7. + 14.).min(rect.width() * 0.48);
    let x = if end { rect.right() - width - 7. } else { rect.left() + 7. };
    let bg = Rect::from_min_size(pos2(x, rect.bottom() - 30.), vec2(width, 22.));
    p.rect_filled(bg, 5., Color32::from_black_alpha(200));
    p.text(bg.center(), Align2::CENTER_CENTER, label, theme::semibold(11.5), Color32::WHITE);
}

fn card(app: &KlippoApp, ui: &Ui, item: &DownloadItem, rect: Rect, events: &mut ListEvents) {
    let look = theme::current(ui.ctx());
    let p = ui.painter();
    let id = ui.id().with(("library_item", item.id));
    let mut body = rect;
    body.max.y -= 41.;
    let resp = ui.interact(body, id, Sense::click());
    let selected = app.selection.contains(&item.id);
    p.rect_filled(
        rect,
        11.,
        if selected {
            look.selection_bg
        } else if resp.hovered() {
            look.hover
        } else {
            look.list_bg
        },
    );
    p.rect_stroke(rect, 11., Stroke::new(if selected { 1.6_f32 } else { 1. }, if selected { look.accent } else { look.border_color }));
    focus_ring(ui, &resp, rect, look.accent);
    let art = Rect::from_min_max(rect.min + vec2(6., 6.), rect.right_bottom() - vec2(6., FOOTER - 6.));
    if let Some(texture) = app.covers.item(app, ui.ctx(), item) {
        covers::paint(ui, art, &texture);
    } else {
        p.rect_filled(art, 7., look.selection_bg);
        Icon::Stream.paint(p, Rect::from_center_size(art.center(), Vec2::splat(36.)), look.accent);
    }
    badge(ui, art, false, &item.media.quality_text());
    badge(ui, art, true, &item.media.duration_text());
    let status = item.status;
    let progress = item.progress_fraction();
    if !status.has_finished_file() && progress > 0. {
        let track = Rect::from_min_size(art.left_bottom() - vec2(0., 4.), vec2(art.width(), 4.));
        progress_track(p, track, progress, look.accent, look.progress_bg);
    }
    let caption = |y: f32, h: f32| Rect::from_min_size(art.left_bottom() + vec2(6., y), vec2((art.width() - 12.).max(1.), h));
    let title = if item.media.title.is_empty() { &item.filename } else { &item.media.title };
    text_line(p, caption(5., 22.), title, theme::semibold(14.), look.text_primary);
    let details = if !item.media.channel.is_empty() {
        item.media.channel.clone()
    } else {
        crate::gui::state::server_of(&item.media.page)
            .or_else(|| item.referer.as_deref().and_then(crate::gui::state::server_of))
            .or_else(|| crate::gui::state::server_of(&item.url))
            .unwrap_or_default()
    };
    let mut parts = vec![];
    if item.priority != Default::default() {
        parts.push(format!("{} priority", item.priority.label()));
    }
    if item.private {
        parts.push("Private".into());
    }
    if !details.is_empty() {
        parts.push(details);
    }
    if !item.media.playlist.is_empty() {
        parts.push(item.media.playlist.clone());
    }
    parts.push(item.size_string());
    if status != DownloadStatus::Completed {
        parts.insert(0, item.display_status());
    }
    text_line(
        p,
        caption(27., 20.),
        &parts.join("  ·  "),
        FontId::proportional(12.5),
        if status == DownloadStatus::Completed { look.text_secondary } else { status_color(&look, status) },
    );
    let resp = resp.on_hover_ui(|ui| {
        ui.strong(&item.filename);
        if item.schedule.is_some() {
            ui.label(item.display_status());
        }
        if !item.media.playlist.is_empty() {
            ui.label(format!("Playlist · {}", item.media.playlist));
        }
        if !item.media.audio_language.is_empty() {
            ui.label(format!("Audio · {}", crate::core::tracks::language_name(&item.media.audio_language)));
        }
        ui.label(media_list::source(item));
        if let Some(e) = &item.error_message {
            ui.colored_label(look.warning, e);
        }
    });
    events.row(resp, app, item);
    let center = rect.bottom() - 22.;
    let button_rect = |x: f32| Rect::from_center_size(pos2(x, center), Vec2::splat(30.));
    let more = icon_button_at(ui, id.with("more"), button_rect(rect.right() - 22.), Icon::More, "More actions", look.text_secondary);
    events.more(&more, app, item);
    if rect.width() > 178.
        && icon_button_at(ui, id.with("folder"), button_rect(rect.right() - 55.), Icon::Folder, "Open folder", look.text_secondary)
            .clicked()
    {
        events.action = Some((item.id, TableAction::OpenFolder));
    }
    let (icon, action, tip) = match status {
        DownloadStatus::Completed => (Icon::Play, TableAction::Open, "Play video"),
        DownloadStatus::Blocked => (Icon::Retry, TableAction::ResumeOne, "Check file again"),
        DownloadStatus::Failed if crate::gui::refresh::recommend_refresh(item) => {
            (Icon::Retry, TableAction::RefreshAddress, "Refresh download link")
        }
        s if item.media.live && s.transferring() => (Icon::Stop, TableAction::PauseOne, "Stop & save recording"),
        s if s.transferring() && item.media.selected_chapters() > 0 && !item.resumable_transfer() => (Icon::Stop, TableAction::PauseOne, "Stop download"),
        DownloadStatus::Downloading | DownloadStatus::Connecting => (Icon::Pause, TableAction::PauseOne, "Pause download"),
        DownloadStatus::Merging | DownloadStatus::Verifying | DownloadStatus::Converting => {
            (Icon::Clock, TableAction::ShowProgress, "Show progress")
        }
        _ => (Icon::Play, TableAction::ResumeOne, item.resume_label()),
    };
    if icon_button_at(ui, id.with("run"), button_rect(rect.left() + 23.), icon, tip, look.accent).clicked() {
        events.action = Some((item.id, action));
    }
    if item.can_preview()
        && rect.width() > 132.
        && icon_button_at(ui, id.with("preview"), button_rect(rect.left() + 57.), Icon::Stream, "Preview video", look.text_secondary)
            .clicked()
    {
        events.action = Some((item.id, TableAction::Preview));
    }
    if item.can_convert() && rect.width() >= 213. {
        let convert = Rect::from_center_size(pos2(rect.left() + 109., center), vec2(68., 28.));
        let response = ui.interact(convert, id.with("convert"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Convert media"));
        if response.hovered() {
            p.rect_filled(convert, 6., look.selection_bg);
        }
        p.text(convert.center(), Align2::CENTER_CENTER, "Convert", theme::semibold(12.5), look.accent);
        focus_ring(ui, &response, convert, look.accent);
        if response.clicked() {
            events.action = Some((item.id, TableAction::Convert));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grid_fits_small_and_wide_windows() {
        for width in 214..=2400 {
            let g = Grid::fit(width as f32);
            assert!(g.card_width >= 213.);
            assert!(g.image_height > 100.);
            let used = g.card_width * g.columns as f32 + (g.columns - 1) as f32 * GAP;
            assert!((used - width as f32).abs() < 0.01);
            assert!(g.columns == 1 || g.card_width >= 225.);
        }
    }
}
