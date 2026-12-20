use std::time::Duration;

use crate::gui::state::{format_bytes, DownloadStatus, KlippoApp};
use crate::gui::theme;
use eframe::egui::{self, RichText, Ui};

pub fn total_speed(app: &KlippoApp) -> String {
    let speed: f64 = app.downloads.iter().filter(|d| d.status.is_active()).map(|d| d.speed_bps).sum();
    format!("{}/s", format_bytes(speed as u64))
}

pub fn render_status_bar(app: &mut KlippoApp, ui: &mut Ui) {
    if app.status_message.as_ref().is_some_and(|(_, t)| t.elapsed() > Duration::from_secs(8)) {
        app.status_message = None;
    }
    let look = theme::current(ui.ctx());
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 12.;
        let active = app.downloads.iter().filter(|d| d.status.is_active()).count();
        let completed = app.downloads.iter().filter(|d| d.status == DownloadStatus::Completed).count();
        let summary = format!("{} total   ·   {active} active   ·   {completed} completed", app.downloads.len());
        ui.label(RichText::new(summary).size(12.).color(look.text_secondary));
        if let Some(message) = crate::gui::privacy::warning() {
            ui.colored_label(look.warning, message);
        } else if let Some((ref message, _)) = app.status_message {
            ui.label(RichText::new(message).size(12.).color(look.accent));
        } else if app.any_queue_running() {
            let running: Vec<_> = app.running_queues.iter().map(|q| app.queue_name(*q)).collect();
            let queued = app
                .downloads
                .iter()
                .filter(|d| d.queue.is_some_and(|q| app.running_queues.contains(&q)) && d.status != DownloadStatus::Completed)
                .count();
            let message = format!("{} running ({queued} files)", running.join(", "));
            ui.add(egui::Label::new(RichText::new(&message).color(look.success)).truncate()).on_hover_text(message);
        } else {
            ui.label(RichText::new("Queues stopped").size(12.).color(look.text_secondary));
        }
        if let Some(limit) = app.limit_text() {
            ui.label(RichText::new(limit).size(12.).color(look.warning));
        }
        let graph = app.statistics.graph(ui, None, true).on_hover_text("Download statistics · Last 60 seconds, excluding private transfers");
        let speed = ui.add(egui::Label::new(RichText::new(total_speed(app)).font(theme::semibold(12.))).sense(egui::Sense::click()))
            .on_hover_text("Open download statistics");
        if graph.clicked() || speed.clicked() {
            app.statistics.open = true;
        }
    });
}
