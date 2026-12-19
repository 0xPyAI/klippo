//! Shared controls for the library, sidebar, and download dialogs.

use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Painter, Rect, Response, Sense, Stroke, Ui, Vec2};

use crate::gui::icons::Icon;
use crate::gui::state::DownloadStatus;
use crate::gui::theme::{self, Theme};

/// Truncate at a glyph boundary so long filenames cannot cover adjacent controls.
pub fn text_line(p: &Painter, rect: Rect, text: &str, font: FontId, color: Color32) {
    if rect.width() <= 0.0 || text.is_empty() {
        return;
    }
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap.max_rows = 1;
    job.wrap.max_width = rect.width();
    job.wrap.break_anywhere = true;
    let galley = p.layout_job(job);
    let pos = rect.left_center() - vec2(0., galley.size().y * 0.5);
    p.with_clip_rect(rect.intersect(p.clip_rect())).galley(pos, galley, color);
}

pub fn focus_ring(ui: &Ui, response: &Response, rect: Rect, color: Color32) {
    if response.has_focus() {
        ui.painter().rect_stroke(rect.shrink(1.0), 7., Stroke::new(1.5_f32, color));
    }
}

/// An icon button with a name in the accessibility tree and a keyboard focus outline.
pub fn icon_button_at(ui: &Ui, id: egui::Id, rect: Rect, icon: Icon, label: &str, color: Color32) -> Response {
    let resp = ui.interact(rect, id, Sense::click()).on_hover_text(label).on_hover_cursor(egui::CursorIcon::PointingHand);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label));
    if resp.hovered() || resp.is_pointer_button_down_on() {
        ui.painter().rect_filled(rect, 7., color.gamma_multiply(0.12));
    }
    focus_ring(ui, &resp, rect, color);
    icon.paint(ui.painter(), Rect::from_center_size(rect.center(), Vec2::splat((rect.height() * 0.56).min(19.))), color);
    resp
}

pub fn icon_button(ui: &mut Ui, icon: Icon, label: &str, color: Color32, size: f32) -> Response {
    let (id, rect) = ui.allocate_space(Vec2::splat(size));
    icon_button_at(ui, id, rect, icon, label, color)
}

#[derive(Clone, Copy, PartialEq)]
pub enum ButtonStyle {
    Primary,
    Outline,
    Selected,
}

/// Buttons can contract to just the icon in compact toolbars.
pub fn action_button(ui: &mut Ui, icon: Icon, label: &str, style: ButtonStyle, compact: bool) -> Response {
    let look = theme::current(ui.ctx());
    let font = theme::semibold(13.);
    let width = if compact { 35. } else { ui.painter().layout_no_wrap(label.to_owned(), font.clone(), look.text_primary).size().x + 49. };
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 35.), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label));
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let hover = resp.hovered() || resp.is_pointer_button_down_on();
    let (bg, fg, border) = match style {
        ButtonStyle::Primary => (if hover { look.primary_hover } else { look.primary_button }, Color32::WHITE, Stroke::NONE),
        ButtonStyle::Outline => (if hover { look.hover } else { look.list_bg }, look.text_primary, Stroke::new(1.0_f32, look.border_color)),
        ButtonStyle::Selected => (look.selection_bg, look.accent, Stroke::new(1.0_f32, look.accent)),
    };
    let p = ui.painter();
    p.rect(rect, 8., bg, border);
    focus_ring(ui, &resp, rect.shrink(1.), if style == ButtonStyle::Primary { Color32::WHITE } else { look.accent });
    let center = if compact { rect.center() } else { rect.left_center() + vec2(21., 0.) };
    icon.paint(p, Rect::from_center_size(center, Vec2::splat(17.)), fg);
    if compact {
        return resp.on_hover_text(label);
    }
    p.text(rect.left_center() + vec2(36., 0.), Align2::LEFT_CENTER, label, font, fg);
    resp
}

pub fn status_color(look: &Theme, status: DownloadStatus) -> Color32 {
    match status {
        DownloadStatus::Completed => look.success,
        DownloadStatus::Failed | DownloadStatus::Blocked => look.danger,
        DownloadStatus::Paused => look.warning,
        DownloadStatus::Queued | DownloadStatus::Cancelled => look.text_secondary,
        _ => look.accent,
    }
}

pub fn progress_track(p: &Painter, rect: Rect, fraction: f32, color: Color32, track: Color32) {
    let radius = rect.height() * 0.5;
    p.rect_filled(rect, radius, track);
    let w = rect.width() * fraction.clamp(0., 1.);
    if w > 0. {
        let fill = Rect::from_min_max(rect.min, pos2(rect.left() + w, rect.bottom()));
        p.rect_filled(fill, radius.min(w * 0.5), color);
    }
}
