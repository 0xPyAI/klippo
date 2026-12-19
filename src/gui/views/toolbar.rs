//! Download commands and inline filters. Less common actions stay in the menu bar.
use super::controls::{action_button, icon_button, icon_button_at, text_line, ButtonStyle};
use crate::gui::icons::Icon;
use crate::gui::state::{CategoryFilter, DownloadStatus, KlippoApp};
use crate::gui::theme;
use eframe::egui::{self, pos2, vec2, Align, FontId, Layout, PopupCloseBehavior, Rect, Sense, Stroke, Ui, Vec2};

fn title(app: &KlippoApp) -> String {
    match app.selected_category {
        CategoryFilter::All => "All downloads".into(),
        CategoryFilter::VideoLibrary => "Video library".into(),
        CategoryFilter::Category(c) => c.name(),
        CategoryFilter::Finished => "Completed".into(),
        CategoryFilter::Unfinished => "Unfinished".into(),
        CategoryFilter::FinishedIn(c) => format!("Completed / {}", c.name()),
        CategoryFilter::UnfinishedIn(c) => format!("Unfinished / {}", c.name()),
        CategoryFilter::Queue(id) => app.queue_name(id),
    }
}

pub fn render_toolbar(app: &mut KlippoApp, ui: &mut Ui) {
    let look = theme::current(ui.ctx());
    let width = ui.available_width();
    let small = app.settings.toolbar_small;
    let short = ui.available_height() < 235.;
    if !short {
        ui.add_space(if width < 520. { 12. } else { 21. });
        ui.allocate_ui_with_layout(vec2(width, 36.), Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 10.;
            if app.show_toolbar {
                add_commands(app, ui, small, width);
            }
            let heading = title(app);
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width().max(1.), 36.), Sense::hover());
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, &heading));
            text_line(ui.painter(), rect, &heading, theme::bold(if width < 520. { 21. } else { 25. }), look.text_primary);
            if rect.width() < 180. || heading.chars().count() > 20 {
                resp.on_hover_text(heading);
            }
        });
    }
    if app.show_toolbar || !app.library_query.is_empty() || app.status_filter.is_some() {
        ui.add_space(if short {
            6.
        } else if width < 520. {
            10.
        } else {
            17.
        });
        ui.allocate_ui_with_layout(vec2(width, 35.), Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.;
            if short && app.show_toolbar {
                add_commands(app, ui, true, width);
            }
            if app.show_toolbar && (!short || width >= 350.) {
                let library = app.selected_category == CategoryFilter::VideoLibrary;
                let (icon, tooltip) = if library {
                    (Icon::List, "Return to all downloads")
                } else if app.settings.detailed_view {
                    (Icon::List, "Show media list")
                } else {
                    (Icon::Columns, "Show detailed table")
                };
                if icon_button(ui, icon, tooltip, look.text_secondary, 34.).clicked() {
                    if library {
                        app.selected_category = CategoryFilter::All;
                        app.clear_selection();
                    } else {
                        app.settings.detailed_view = !app.settings.detailed_view;
                        app.save_settings_only();
                    }
                }
            }
            if app.show_toolbar || app.status_filter.is_some() {
                status_filter(app, ui, small || width < 610.);
            }
            if app.show_toolbar && (!short || width >= 570.) {
                transfer_commands(app, ui, width, small || short);
            }
            let w = ui.available_width().clamp(60., 310.);
            ui.add_space((ui.available_width() - w).max(0.));
            search_box(app, ui, w);
        });
    }
    ui.add_space(if short { 6. } else { 14. });
}

fn add_commands(app: &mut KlippoApp, ui: &mut Ui, small: bool, width: f32) {
    if action_button(ui, Icon::Add, "Add link", ButtonStyle::Primary, small || width < 340.)
        .on_hover_text("Add a new download (Ctrl+N)")
        .clicked()
    {
        app.open_add_url_dialog();
    }
    if action_button(ui, Icon::Stream, "Find videos", ButtonStyle::Outline, small || width < 510.)
        .on_hover_text("Select formats or download videos from a page, HLS, DASH or playlist link")
        .clicked()
        && !app.add.open
    {
        app.open_add_url_dialog();
        crate::gui::video::inspector::open(app, ui.ctx(), false);
    }
}

fn search_box(app: &mut KlippoApp, ui: &mut Ui, width: f32) {
    let look = theme::current(ui.ctx());
    let (id, rect) = ui.allocate_space(vec2(width, 35.));
    // Actions appear and disappear as transfers finish. Keep focus while typing.
    let edit_id = ui.make_persistent_id("library_query");
    let focus = ui.memory(|m| m.has_focus(edit_id));
    let stroke = if focus { Stroke::new(1.5_f32, look.accent) } else { Stroke::new(1.0_f32, look.border_color) };
    ui.painter().rect(rect, 8., look.list_bg, stroke);
    let has_icon = width >= 120.;
    if has_icon {
        Icon::Search.paint(ui.painter(), Rect::from_center_size(rect.left_center() + vec2(18., 0.), Vec2::splat(17.)), look.text_secondary);
    }
    let left = rect.left() + if has_icon { 34. } else { 7. };
    let right = rect.right() - if app.library_query.is_empty() { 8. } else { 30. };
    let field = Rect::from_min_max(pos2(left, rect.top()), pos2(right, rect.bottom()));
    let mut edit_ui = ui.new_child(egui::UiBuilder::new().max_rect(field).layout(Layout::left_to_right(Align::Center)));
    edit_ui.shrink_clip_rect(field);
    let hint = if width < 188. { "Search" } else { "Search downloads" };
    let response = edit_ui.add(
        egui::TextEdit::singleline(&mut app.library_query)
            .id(edit_id)
            .frame(false)
            .font(FontId::proportional(13.))
            .hint_text(egui::RichText::new(hint).color(look.text_secondary))
            .desired_width(field.width())
            .margin(egui::Margin::ZERO),
    );
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::text_edit(true, &app.library_query, &app.library_query);
        info.label = Some("Search downloads".into());
        info
    });
    if ui.input(|i| i.pointer.primary_clicked() && i.pointer.interact_pos().is_some_and(|p| rect.contains(p)))
        && ui.rect_contains_pointer(rect)
    {
        response.request_focus();
    }
    let mut changed = response.changed();
    if !app.library_query.is_empty() {
        let close = Rect::from_center_size(rect.right_center() - vec2(16., 0.), Vec2::splat(24.));
        if icon_button_at(ui, id.with("clear"), close, Icon::Close, "Clear search", look.text_secondary).clicked()
            || (focus && ui.input(|i| i.key_pressed(egui::Key::Escape)))
        {
            app.library_query.clear();
            changed = true;
            response.request_focus();
        }
    }
    if changed {
        app.clear_selection();
    }
}

fn status_filter(app: &mut KlippoApp, ui: &mut Ui, small: bool) {
    use DownloadStatus::*;
    let options = [
        (None, "All statuses"),
        (Some(Downloading), "Active"),
        (Some(Queued), "Queued"),
        (Some(Paused), "Paused"),
        (Some(Completed), "Completed"),
        (Some(Failed), "Failed"),
        (Some(Blocked), "Check failed"),
        (Some(Cancelled), "Stopped"),
    ];
    let filtered = app.status_filter.is_some();
    let label = options.iter().find(|(state, _)| *state == app.status_filter).map(|(_, s)| *s).unwrap_or("Status");
    let style = if filtered { ButtonStyle::Selected } else { ButtonStyle::Outline };
    let button = action_button(ui, Icon::Filter, if filtered { label } else { "Filter" }, style, small);
    let id = ui.make_persistent_id("filter_menu");
    if button.clicked() {
        ui.memory_mut(|m| m.toggle_popup(id));
    }
    egui::popup_below_widget(ui, id, &button, PopupCloseBehavior::CloseOnClick, |ui| {
        theme::menu_style(ui);
        ui.set_min_width(146.);
        let height = ui.ctx().screen_rect().height() - 22.;
        egui::ScrollArea::vertical().max_height(height.max(60.)).show(ui, |ui| {
            for (status, name) in options {
                if ui.selectable_label(app.status_filter == status, name).clicked() {
                    app.status_filter = status;
                    app.clear_selection();
                    ui.memory_mut(|m| m.close_popup());
                }
            }
        });
    });
}

fn transfer_commands(app: &mut KlippoApp, ui: &mut Ui, width: f32, small: bool) {
    let look = theme::current(ui.ctx());
    if app.selection.is_empty() {
        if app.downloads.iter().any(|d| d.status.is_active())
            && action_button(ui, Icon::Pause, "Pause all", ButtonStyle::Outline, small || width < 560.)
                .on_hover_text("Pause all resumable downloads")
                .clicked()
        {
            app.pause_all();
        }
        return;
    }
    if icon_button(ui, Icon::Delete, "Delete selected downloads", look.danger, 32.).clicked() {
        app.request_delete(app.selected_ids());
    }
    let compact = small || width < 760.;
    let selected = |d: &&crate::gui::state::DownloadItem| app.selection.contains(&d.id);
    let can_stop = app.downloads.iter().filter(selected).any(|d| d.can_stop());
    let can_resume = app.downloads.iter().filter(selected).any(|d| d.status.can_start());
    let recording = app.downloads.iter().filter(selected).any(|d| d.media.live && d.status.transferring());
    let exporting = app.downloads.iter().filter(selected).any(|d| d.can_stop() && d.media.selected_chapters() > 0 && !d.resumable_transfer());
    let start = if app.selection.len() == 1 {
        app.downloads.iter().filter(selected)
            .find(|d| d.media.live || d.media.selected_chapters() > 0)
            .map_or("Resume", |d| d.resume_label())
    } else {
        "Resume"
    };
    let (icon, label) = if recording {
        (Icon::Stop, "Stop & save")
    } else if exporting {
        (Icon::Stop, "Stop")
    } else {
        (Icon::Pause, "Pause")
    };
    if can_stop && action_button(ui, icon, label, ButtonStyle::Outline, compact).clicked() {
        app.pause_selected();
    }
    if can_resume && action_button(ui, Icon::Play, start, ButtonStyle::Outline, compact).clicked() {
        app.resume_selected();
    }
    if width >= 540. {
        if icon_button(ui, Icon::Close, "Clear selection", look.text_secondary, 26.).clicked() {
            app.clear_selection();
        }
        ui.label(egui::RichText::new(format!("{} selected", app.selection.len())).color(look.accent).font(theme::semibold(12.5)));
    }
}
