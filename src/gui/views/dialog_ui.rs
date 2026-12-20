//! Shared controls for Klippo's native dialogs.
use eframe::egui::{self, vec2, Align2, Frame, Margin, Rect, Response, RichText, Sense, Stroke, Ui, Vec2};
use egui_extras::{Column, TableBuilder};

use super::controls::focus_ring;
use crate::gui::icons::{self, PageIcon};
use crate::gui::theme;

/// Keep credentials and signed parameters out of review screens until the
/// user chooses to see the full value. Never write the preview back to it.
pub fn address_field(ui: &mut Ui, value: &mut String, reveal: &mut bool, private: bool, editable: bool) -> Response {
    let sensitive = !value.is_empty() && (private || value.contains(['?', '#', '@']));
    let hidden = sensitive && !*reveal;
    let toggle_width = if sensitive { 72. + ui.spacing().item_spacing.x } else { 0. };
    let width = (ui.available_width() - toggle_width - theme::EDIT_MARGIN.sum().x).max(50.);
    let response = if hidden {
        let preview = crate::gui::state::display_link(value, private);
        ui.add(egui::TextEdit::singleline(&mut preview.as_str()).interactive(false).margin(theme::EDIT_MARGIN).desired_width(width))
    } else {
        ui.add_enabled(editable, egui::TextEdit::singleline(value).margin(theme::EDIT_MARGIN).desired_width(width))
    };
    if response.changed() {
        *reveal = true;
    }
    if sensitive && button(ui, true, if hidden { "Show" } else { "Hide" }).on_hover_text("Show or hide the full address").clicked() {
        *reveal = hidden;
    }
    response
}

/// A tab stays in the same place when selected, including when its content changes.
pub fn tabs<T: Copy + PartialEq>(ui: &mut Ui, choices: &[(T, &str)], selected: &mut T) {
    let look = theme::current(ui.ctx());
    let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), 36.), Sense::hover());
    ui.painter().rect_filled(area, 9., look.table_header_bg);
    let width = (area.width() - 6.) / choices.len() as f32;
    for (i, &(value, label)) in choices.iter().enumerate() {
        let r = Rect::from_min_size(area.min + vec2(3. + i as f32 * width, 3.), vec2(width, 30.));
        let response = ui.interact(r, ui.id().with(("tab", label)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        if response.clicked() {
            *selected = value;
        }
        let active = value == *selected;
        response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, active, label));
        if active {
            ui.painter().rect(r, 7., look.list_bg, Stroke::new(1.0_f32, look.border_color));
        } else if response.hovered() {
            ui.painter().rect_filled(r, 7., look.hover);
        }
        focus_ring(ui, &response, r, look.accent);
        let fg = if active { look.accent } else { look.text_secondary };
        ui.painter().text(r.center(), Align2::CENTER_CENTER, label, theme::semibold(12.5), fg);
    }
    ui.add_space(5.);
}

pub fn tab_page<R>(ui: &mut Ui, height: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::none()
        .inner_margin(Margin::symmetric(3., 5.))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(height);
            add(ui)
        })
        .inner
}

pub fn page_header(ui: &mut Ui, icon: PageIcon, title: &str) {
    let look = theme::current(ui.ctx());
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(Vec2::splat(32.), Sense::hover());
        icons::page(ui.painter(), r, icon, &look);
        ui.add_space(3.);
        ui.label(RichText::new(title).font(theme::semibold(theme::TITLE_FONT)));
    });
    ui.add_space(5.);
}

fn section<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let look = theme::current(ui.ctx());
    ui.add_space(3.);
    Frame::none()
        .fill(look.page_bg)
        .rounding(9.)
        .inner_margin(Margin::symmetric(12., 10.))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

pub fn group_box<R>(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    section(ui, |ui| {
        ui.label(RichText::new(title).font(theme::semibold(13.)));
        add(ui)
    })
}

pub fn check_group<R>(ui: &mut Ui, value: &mut bool, title: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    section(ui, |ui| {
        ui.checkbox(value, RichText::new(title).font(theme::semibold(13.)));
        ui.add_enabled_ui(*value, add).inner
    })
}

pub fn button(ui: &mut Ui, enabled: bool, text: &str) -> Response {
    if text == "OK" {
        return primary_button(ui, enabled, text);
    }
    ui.add_enabled(enabled, egui::Button::new(text).min_size(vec2(72., 29.))).on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn primary_button(ui: &mut Ui, enabled: bool, text: &str) -> Response {
    let look = theme::current(ui.ctx());
    ui.scope(|ui| {
        let w = &mut ui.visuals_mut().widgets;
        w.inactive.weak_bg_fill = look.primary_button;
        w.inactive.bg_stroke = Stroke::NONE;
        for state in [&mut w.hovered, &mut w.active] {
            state.weak_bg_fill = look.primary_hover;
            state.bg_stroke = Stroke::NONE;
        }
        let label = RichText::new(text).font(theme::semibold(13.)).color(egui::Color32::WHITE);
        let resp =
            ui.add_enabled(enabled, egui::Button::new(label).min_size(vec2(82., 30.))).on_hover_cursor(egui::CursorIcon::PointingHand);
        focus_ring(ui, &resp, resp.rect.shrink(1.), egui::Color32::WHITE);
        resp
    })
    .inner
}

/// Names a combo box after the label beside it, for screen readers and UI
/// Automation (egui gives a combo box without its own label no name); the
/// shown choice is its value.
pub fn name_combo<R>(combo: &egui::InnerResponse<R>, name: &str, shown: &str) {
    let response = &combo.response;
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::WidgetType::ComboBox, response.enabled(), name);
        info.current_text_value = Some(shown.to_string());
        info
    });
}

pub fn priority_picker(ui: &mut Ui, priority: &mut crate::gui::queues::Priority) {
    ui.label("Priority");
    let combo = egui::ComboBox::from_id_salt("priority").selected_text(priority.label()).width(84.).show_ui(ui, |ui| {
        for p in crate::gui::queues::Priority::ALL {
            ui.selectable_value(priority, p, p.label());
        }
    });
    name_combo(&combo, "Download priority", priority.label());
    combo.response.on_hover_text("High starts first in a queue. Equal priorities keep their order. Active downloads continue.");
}

/// A gray explanation line.
pub fn note(ui: &mut Ui, text: &str) {
    ui.label(egui::RichText::new(text).size(theme::LIST_FONT).color(theme::current(ui.ctx()).text_secondary));
}

/// A compact, scrollable table for properties, queues and connections.
pub fn list_view(
    ui: &mut Ui,
    id: &str,
    columns: &[(&str, f32)],
    rows: usize,
    height: f32,
    selected: &mut Option<usize>,
    mut cell: impl FnMut(&mut Ui, usize, usize),
) -> Option<usize> {
    const HEADER: f32 = 28.;
    let look = theme::current(ui.ctx());
    let mut double = None;
    Frame::none()
        .fill(look.list_bg)
        .stroke(Stroke::new(1.0_f32, look.border_color))
        .rounding(6.)
        .inner_margin(Margin::symmetric(6., 3.))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_height(height);
            ui.spacing_mut().item_spacing = vec2(8., 0.);
            let mut table = TableBuilder::new(ui)
                .id_salt(id)
                .striped(false)
                .sense(Sense::click())
                .max_scroll_height(height - HEADER)
                .min_scrolled_height(height - HEADER)
                .cell_layout(egui::Layout::left_to_right(egui::Align::Center));
            for (i, (_, w)) in columns.iter().enumerate() {
                table = table.column(if i + 1 == columns.len() { Column::remainder().clip(true) } else { Column::exact(*w).clip(true) });
            }
            table
                .header(HEADER, |mut header| {
                    for (title, _) in columns {
                        header.col(|ui| {
                            let r = ui.max_rect().expand2(vec2(4., 0.));
                            ui.painter().rect_filled(r, 0., look.table_header_bg);
                            ui.add(
                                egui::Label::new(RichText::new(*title).font(theme::semibold(12.)).color(look.text_secondary)).truncate(),
                            );
                        });
                    }
                })
                .body(|body| {
                    body.rows(26., rows, |mut row| {
                        let i = row.index();
                        row.set_selected(*selected == Some(i));
                        for c in 0..columns.len() {
                            row.col(|ui| {
                                let r = ui.max_rect().expand2(vec2(4., 0.));
                                ui.painter().hline(r.x_range(), r.bottom() - 0.5, Stroke::new(1.0_f32, look.grid_line));
                                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                                cell(ui, i, c);
                            });
                        }
                        let resp = row.response();
                        if resp.clicked() {
                            *selected = Some(i);
                        }
                        if resp.double_clicked() {
                            double = Some(i);
                        }
                    });
                });
        });
    double
}

pub fn right_buttons(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), add);
}
