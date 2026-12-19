//! Library navigation, category and queue management, and app shortcuts.
use std::collections::HashMap;

use eframe::egui::{self, pos2, vec2, Align2, FontId, PopupCloseBehavior, Rect, Sense, Stroke, Ui, Vec2};

use super::category_dialog::CategoryFrom;
use super::controls::{focus_ring, icon_button_at, text_line};
use super::options_modal::OptionsTab;
use crate::gui::icons::{self, Icon};
use crate::gui::state::{Category, CategoryFilter, KlippoApp};
use crate::gui::theme::{self, Theme};

enum Action {
    Select(CategoryFilter),
    Toggle(&'static str),
    Add,
    Delete(Category),
    Properties(Category),
    NewQueue,
    RunQueue(u32, bool),
}

struct Sidebar<'a> {
    app: &'a KlippoApp,
    look: Theme,
    counts: HashMap<CategoryFilter, usize>,
    action: Option<Action>,
}

impl Sidebar<'_> {
    fn group(&mut self, ui: &mut Ui, label: &str, key: &'static str) -> bool {
        let open = !self.app.tree_closed.contains(key);
        ui.add_space(14.);
        let (_, row) = ui.allocate_space(vec2(ui.available_width(), 30.));
        let mut toggle = row;
        toggle.max.x -= 30.;
        let response = ui.interact(toggle, ui.id().with(("group", key)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, open, label));
        let color = if response.hovered() { self.look.accent } else { self.look.text_secondary };
        let title = ui.painter().text(row.left_center() + vec2(12., 0.), Align2::LEFT_CENTER, label, theme::semibold(11.), color);
        icons::chevron(ui.painter(), title.right_center() + vec2(12., 0.), open, color);
        focus_ring(ui, &response, toggle, self.look.accent);
        if response.clicked() {
            self.action = Some(Action::Toggle(key));
        }
        let add = Rect::from_center_size(row.right_center() - vec2(16., 0.), Vec2::splat(26.));
        let queue = key == "queues";
        if icon_button_at(
            ui,
            ui.id().with(("add", key)),
            add,
            Icon::Add,
            if queue { "New queue" } else { "Add category" },
            self.look.text_secondary,
        )
        .clicked()
        {
            self.action = Some(if queue { Action::NewQueue } else { Action::Add });
        }
        open
    }

    fn row(&mut self, ui: &mut Ui, filter: CategoryFilter, icon: Icon, label: &str, fold: Option<&'static str>) {
        let look = self.look;
        let nested = matches!(filter, CategoryFilter::UnfinishedIn(_) | CategoryFilter::FinishedIn(_));
        let (_, row) = ui.allocate_space(vec2(ui.available_width(), if nested { 32. } else { 37. }));
        let row = row.shrink2(vec2(0., 1.));
        let selected = self.app.selected_category == filter;
        let id = ui.id().with(("nav", filter));
        let mut body = row;
        let end = Rect::from_center_size(row.right_center() - vec2(15., 0.), Vec2::splat(26.));
        let mut trailing = false;
        if let Some(key) = fold {
            body.max.x = end.left();
            let open = !self.app.tree_closed.contains(key);
            let toggle = ui
                .interact(end, id.with("expand"), Sense::click())
                .on_hover_text("Filter by category")
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            toggle.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("Toggle {label} categories")));
            icons::chevron(ui.painter(), end.center(), open, if toggle.hovered() { look.accent } else { look.text_secondary });
            focus_ring(ui, &toggle, end, look.accent);
            if toggle.clicked() {
                self.action = Some(Action::Toggle(key));
            }
            trailing = true;
        } else if let CategoryFilter::Queue(q) = filter {
            let running = self.app.is_queue_running(q);
            let ready = self.app.downloads.iter().any(|d| d.queue == Some(q) && d.status != crate::gui::state::DownloadStatus::Completed);
            if running || ready {
                let (icon, tip) = if running { (Icon::Stop, "Stop queue") } else { (Icon::Play, "Start queue") };
                body.max.x = end.left();
                if icon_button_at(ui, id.with("queue"), end, icon, tip, look.accent).clicked() {
                    self.action = Some(Action::RunQueue(q, !running));
                }
                trailing = true;
            }
        }
        let resp = ui.interact(body, id, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, label));
        let p = ui.painter();
        if selected || resp.hovered() {
            p.rect_filled(body, 8., if selected { look.selection_bg } else { look.hover });
        }
        focus_ring(ui, &resp, body, look.accent);
        let color = if selected { look.accent } else { look.text_secondary };
        let center = row.left_center() + vec2(if nested { 41. } else { 21. }, 0.);
        icon.paint(p, Rect::from_center_size(center, Vec2::splat(if nested { 16. } else { 18. })), color);
        let count = self.counts.get(&filter).copied().unwrap_or(0);
        let right = body.right() - if trailing { 5. } else { 13. };
        let max_x = if count > 0 {
            let r = p.text(pos2(right, row.center().y), Align2::RIGHT_CENTER, count, theme::semibold(12.), color);
            r.left() - 6.
        } else {
            right
        };
        let text = Rect::from_min_max(pos2(center.x + 19., row.top()), pos2(max_x, row.bottom()));
        let font = if selected { theme::semibold(13.5) } else { FontId::proportional(13.5) };
        if resp.hovered() && p.layout_no_wrap(label.to_owned(), font.clone(), color).size().x > text.width() {
            resp.clone().on_hover_text(label);
        }
        text_line(p, text, label, font, if selected { look.accent } else { look.text_primary });
        if resp.clicked() {
            self.action = Some(Action::Select(filter));
        }
        if resp.double_clicked() {
            if let Some(key) = fold {
                self.action = Some(Action::Toggle(key));
            }
        }
        let category = match filter {
            CategoryFilter::Category(c) | CategoryFilter::UnfinishedIn(c) | CategoryFilter::FinishedIn(c) => Some(c),
            CategoryFilter::All => None,
            _ => return,
        };
        let popup = id.with("context");
        if resp.secondary_clicked() || (resp.has_focus() && ui.input(|i| i.modifiers.shift && i.key_pressed(egui::Key::F10))) {
            ui.memory_mut(|m| m.open_popup(popup));
        }
        egui::popup_below_widget(ui, popup, &resp, PopupCloseBehavior::CloseOnClick, |ui| {
            theme::menu_style(ui);
            ui.set_min_width(150.);
            if ui.button("Add category...").clicked() {
                self.action = Some(Action::Add);
            }
            if let Some(c) = category {
                if ui.add_enabled(c.is_user(), egui::Button::new("Delete category")).clicked() {
                    self.action = Some(Action::Delete(c));
                }
                if ui.button("Properties...").clicked() {
                    self.action = Some(Action::Properties(c));
                }
            }
        });
    }

    fn navigation(&mut self, ui: &mut Ui) {
        use CategoryFilter as Filter;
        let mut categories = Category::all();
        categories.retain(|cat| *cat != Category::General);
        categories.sort_by_key(|c| match c {
            Category::Video => 0,
            Category::Music => 1,
            Category::Documents => 2,
            Category::Compressed => 3,
            Category::Programs => 4,
            _ => 5,
        });
        self.row(ui, Filter::All, Icon::Download, "All downloads", None);
        self.row(ui, Filter::VideoLibrary, Icon::Stream, "Video library", None);
        for (key, label, filter, icon) in
            [("unfinished", "Unfinished", Filter::Unfinished, Icon::Clock), ("finished", "Completed", Filter::Finished, Icon::Check)]
        {
            self.row(ui, filter, icon, label, Some(key));
            if !self.app.tree_closed.contains(key) {
                for &c in &categories {
                    let group = if filter == Filter::Finished { Filter::FinishedIn(c) } else { Filter::UnfinishedIn(c) };
                    self.row(ui, group, Icon::Category(c), &c.name(), None);
                }
            }
        }
        if self.group(ui, "CATEGORIES", "all") {
            for c in categories {
                self.row(ui, Filter::Category(c), Icon::Category(c), &c.name(), None);
            }
        }
        if self.group(ui, "QUEUES", "queues") {
            for queue in &self.app.settings.queues {
                let label = if queue.id == crate::gui::state::MAIN_QUEUE && queue.name == "Main download queue" {
                    "Main queue"
                } else {
                    &queue.name
                };
                self.row(ui, Filter::Queue(queue.id), Icon::Queue, label, None);
            }
        }
    }
}

fn brand(ui: &mut Ui, look: &Theme) {
    let (_, r) = ui.allocate_space(vec2(ui.available_width(), 78.));
    let logo = crate::gui::logo_texture(ui.ctx(), 38.);
    let rect = Rect::from_center_size(r.left_center() + vec2(28., 0.), Vec2::splat(38.));
    ui.painter().image(logo.id(), rect, Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)), egui::Color32::WHITE);
    let anchor = rect.right_center() + vec2(10., 0.);
    ui.painter().text(anchor - vec2(0., 9.), Align2::LEFT_CENTER, "Klippo", theme::bold(21.), look.text_primary);
    ui.painter().text(
        anchor + vec2(0., 12.),
        Align2::LEFT_CENTER,
        "Video download helper",
        FontId::proportional(11.5),
        look.text_secondary,
    );
}

fn shortcut(ui: &mut Ui, look: &Theme, icon: Icon, label: &str) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 36.), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
    if resp.hovered() {
        ui.painter().rect_filled(rect, 8., look.hover);
    }
    focus_ring(ui, &resp, rect, look.accent);
    icon.paint(ui.painter(), Rect::from_center_size(rect.left_center() + vec2(21., 0.), Vec2::splat(18.)), look.text_secondary);
    ui.painter().text(rect.left_center() + vec2(40., 0.), Align2::LEFT_CENTER, label, FontId::proportional(13.5), look.text_primary);
    resp.clicked()
}

pub fn render_category_sidebar(app: &mut KlippoApp, ui: &mut Ui) {
    let look = theme::current(ui.ctx());
    ui.spacing_mut().item_spacing.y = 0.;
    if ui.available_height() > 330. {
        brand(ui, &look);
    } else {
        ui.add_space(8.);
    }
    let mut counts = HashMap::new();
    for item in &app.downloads {
        for key in CategoryFilter::groups(item) {
            *counts.entry(key).or_default() += 1;
        }
    }
    let mut sidebar = Sidebar { app, look, counts, action: None };
    let footer = ui.available_height() >= 300.;
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .max_height((ui.available_height() - if footer { 137. } else { 0. }).max(1.))
        .show(ui, |ui| sidebar.navigation(ui));
    let action = sidebar.action;
    if !matches!(action, None | Some(Action::Toggle(_))) {
        app.sidebar_overlay = false;
    }
    match action {
        Some(Action::Select(filter)) => {
            app.selected_category = filter;
            app.status_filter = None;
            app.library_query.clear();
            app.clear_selection();
        }
        Some(Action::Toggle(key)) => {
            if !app.tree_closed.remove(key) {
                app.tree_closed.insert(key);
            }
        }
        Some(Action::Add) => app.open_new_category(CategoryFrom::Tree),
        Some(Action::Delete(c)) => {
            let name = c.name();
            app.delete_category(c);
            app.set_status(format!("Deleted the category \"{}\"", name));
        }
        Some(Action::Properties(c)) => {
            app.open_options();
            app.options_active_tab = OptionsTab::SaveTo;
            app.options_save_to_category = c;
        }
        Some(Action::NewQueue) => {
            app.show_scheduler_dialog = true;
            app.queue_name_edit = Some((None, String::new()));
            app.tree_closed.remove("queues");
        }
        Some(Action::RunQueue(q, true)) => app.start_queue(q),
        Some(Action::RunQueue(q, false)) => app.stop_queue(q),
        None => {}
    }
    if footer {
        ui.add_space(6.);
        ui.painter().hline(ui.max_rect().x_range(), ui.cursor().top(), Stroke::new(1.0_f32, look.grid_line));
        ui.add_space(8.);
        if shortcut(ui, &look, Icon::Calendar, "Scheduler") {
            app.sidebar_overlay = false;
            app.show_scheduler_dialog = true;
        }
        if shortcut(ui, &look, Icon::Speed, "Speed limiter") {
            app.sidebar_overlay = false;
            app.show_speed_limiter_dialog = true;
        }
        if shortcut(ui, &look, Icon::Settings, "Settings") {
            app.sidebar_overlay = false;
            app.open_options();
        }
    }
}
