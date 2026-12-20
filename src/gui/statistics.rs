//! A bounded in-memory view of desktop transfer speeds. No file names or URLs
//! enter the samples, and private downloads are excluded entirely.
use std::{
    collections::{HashMap, VecDeque},
    time::{Duration, Instant},
};

use eframe::egui::{self, pos2, vec2, Align2, Context, FontId, RichText, Sense, Stroke, Ui};

use super::{
    state::{format_bytes, format_duration, DownloadItem, DownloadStatus, KlippoApp},
    theme,
    views::{dialog_ui::note, dialog_window},
};

const WINDOW: Duration = Duration::from_secs(60);
const PERIOD: Duration = Duration::from_millis(500);

struct Sample {
    time: Instant,
    total: f64,
    speeds: Vec<(u64, f64)>,
}

impl Sample {
    fn rate(&self, id: Option<u64>) -> f64 {
        match id {
            None => self.total,
            Some(id) => self.speeds.iter().find(|(item, _)| *item == id).map(|(_, rate)| *rate).unwrap_or(0.),
        }
    }
}

pub(super) struct Statistics {
    pub open: bool,
    since: Instant,
    bytes: u64,
    peak: f64,
    pending: HashMap<u64, u64>,
    samples: VecDeque<Sample>,
}

impl Default for Statistics {
    fn default() -> Self {
        Self { open: false, since: Instant::now(), bytes: 0, peak: 0., pending: HashMap::new(), samples: VecDeque::new() }
    }
}

fn rate(n: f64) -> String {
    format!("{}/s", format_bytes(n as u64))
}

impl Statistics {
    pub fn progress(&mut self, id: u64, bytes: u64) {
        self.bytes = self.bytes.saturating_add(bytes);
        let pending = self.pending.entry(id).or_default();
        *pending = pending.saturating_add(bytes);
    }

    pub fn sample(&mut self, now: Instant, downloads: &[DownloadItem]) {
        if self.samples.back().is_some_and(|s| now.duration_since(s.time) < PERIOD) {
            return;
        }
        let elapsed = now.duration_since(self.samples.back().map_or(self.since, |s| s.time)).max(PERIOD);
        let mut speeds = downloads
            .iter()
            .filter(|d| !d.private && d.status.transferring() && d.speed_bps.is_finite() && d.speed_bps > 0.)
            .map(|d| (d.id, d.speed_bps))
            .collect::<Vec<_>>();
        // A transfer can start and finish between two samples, before the
        // engine measures a speed. Give each transfer exactly one contribution.
        for (id, _) in &speeds {
            self.pending.remove(id);
        }
        speeds.extend(self.pending.drain().map(|(id, bytes)| (id, bytes as f64 / elapsed.as_secs_f64())));
        let total = speeds.iter().map(|(_, s)| s).sum::<f64>();
        self.peak = self.peak.max(total);
        while self.samples.front().is_some_and(|s| now.duration_since(s.time) > WINDOW) {
            self.samples.pop_front();
        }
        self.samples.push_back(Sample { time: now, total, speeds });
    }

    pub fn graph(&self, ui: &mut Ui, id: Option<u64>, mini: bool) -> egui::Response {
        let look = theme::current(ui.ctx());
        let size = if mini { vec2(78., 18.) } else { vec2(ui.available_width(), if id.is_some() { 96. } else { 168. }) };
        let (rect, response) = ui.allocate_exact_size(size, if mini { Sense::click() } else { Sense::hover() });
        let p = ui.painter_at(rect);
        let chart = if mini {
            rect.shrink(1.)
        } else {
            p.rect_filled(rect, 8., look.page_bg);
            let mut area = rect.shrink(12.);
            area.max.y -= 16.;
            area.min.y += 12.;
            area
        };
        let end = self.samples.back().map_or(self.since, |s| s.time);
        let max = self.samples.iter().map(|s| s.rate(id)).fold(0., f64::max);
        let font = FontId::proportional(11.5);
        if !mini {
            for n in 0..=4 {
                let x = chart.left() + n as f32 * chart.width() / 4.;
                let y = chart.bottom() - n as f32 * chart.height() / 4.;
                p.line_segment([pos2(chart.left(), y), pos2(chart.right(), y)], Stroke::new(1_f32, look.border_color));
                let align = match n {
                    0 => Align2::LEFT_BOTTOM,
                    4 => Align2::RIGHT_BOTTOM,
                    _ => Align2::CENTER_BOTTOM,
                };
                let label = if n == 4 { "Now".into() } else { format!("−{} s", 60 - 15 * n) };
                p.text(pos2(x, rect.bottom() - 5.), align, label, font.clone(), look.text_secondary);
            }
            p.text(chart.left_top() - vec2(0., 4.), Align2::LEFT_BOTTOM, rate(max), font.clone(), look.text_secondary);
            if max == 0. {
                p.text(chart.center(), Align2::CENTER_CENTER, "Waiting for transfer data", font.clone(), look.text_secondary);
            }
        }
        let points = self
            .samples
            .iter()
            .map(|s| {
                let x = chart.right() - chart.width() * (end.duration_since(s.time).as_secs_f32() / WINDOW.as_secs_f32());
                pos2(x, chart.bottom() - chart.height() * (s.rate(id) / max.max(1.)) as f32)
            })
            .collect::<Vec<_>>();
        for (pair, times) in points.windows(2).zip(self.samples.iter().zip(self.samples.iter().skip(1))) {
            if times.1.time.duration_since(times.0.time) > Duration::from_secs(3) {
                continue;
            }
            p.line_segment([pair[0], pair[1]], Stroke::new(if mini { 1.5_f32 } else { 2. }, look.accent));
        }
        if let Some(point) = points.last() {
            p.circle_filled(*point, if mini { 1.5 } else { 3. }, look.accent);
        }
        if !mini {
            if let Some(pointer) = response.hover_pos() {
                let nearest =
                    points.iter().zip(&self.samples).min_by(|(a, _), (b, _)| (a.x - pointer.x).abs().total_cmp(&(b.x - pointer.x).abs()));
                if let Some((point, sample)) = nearest.filter(|(point, _)| (point.x - pointer.x).abs() <= 10.) {
                    p.line_segment([pos2(point.x, chart.top()), pos2(point.x, chart.bottom())], Stroke::new(1_f32, look.text_secondary));
                    p.circle_filled(*point, 3.5, look.accent);
                    return response.on_hover_text(format!(
                        "{} · {:.1} s ago",
                        rate(sample.rate(id)),
                        end.duration_since(sample.time).as_secs_f32()
                    ));
                }
            }
        }
        response
    }
}

pub(super) fn render(app: &mut KlippoApp, ctx: &Context) {
    let mut open = app.statistics.open;
    if !open {
        return;
    }
    let mut reset = false;
    let stats = &app.statistics;
    dialog_window("Download statistics", ctx, 548.).open(&mut open).show(ctx, |ui| {
        ui.set_width(548.);
        let elapsed = stats.since.elapsed();
        let current = stats.samples.back().map_or(0., |s| s.total);
        let avg = stats.bytes as f64 / elapsed.as_secs_f64().max(1.);
        ui.columns(3, |columns| {
            for (ui, (label, number)) in columns.iter_mut().zip([("Current speed", current), ("Session average", avg), ("Peak speed", stats.peak)]) {
                note(ui, label);
                ui.label(RichText::new(rate(number)).font(theme::semibold(18.)));
            }
        });
        ui.add_space(8.);
        stats.graph(ui, None, false);
        ui.horizontal(|ui| {
            ui.strong(format!("{} received", format_bytes(stats.bytes)));
            ui.label(format!("in {}", format_duration(elapsed.as_secs())));
            if ui.small_button("Reset session").clicked() { reset = true; }
        });
        ui.separator();
        let visible = app.downloads.iter().filter(|d| !d.private);
        let completed = visible.clone().filter(|d| d.status == DownloadStatus::Completed);
        let saved = completed.clone().fold(0u64, |total, item| total.saturating_add(item.total_size.unwrap_or(item.downloaded_bytes)));
        let active = visible.clone().filter(|d| d.status.is_active()).count();
        let attention = visible.filter(|d| matches!(d.status, DownloadStatus::Failed | DownloadStatus::Blocked)).count();
        ui.strong("Download list");
        ui.label(format!("{active} active     ·     {} completed ({})     ·     {attention} need attention", completed.count(), format_bytes(saved)));
        note(ui, "The graph covers the last minute. The average includes idle time. Session data stays in memory. Private and browser-managed transfers are excluded.");
    });
    if reset {
        app.statistics = Statistics::default();
    }
    app.statistics.open = open;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_transfers_still_register_between_samples() {
        let mut stats = Statistics::default();
        let now = stats.since;
        stats.sample(now, &[]);
        stats.progress(4, 1024);
        stats.progress(4, 512);
        stats.sample(now + PERIOD, &[]);
        assert_eq!(stats.bytes, 1536);
        assert_eq!(stats.samples[1].rate(Some(4)), 3072.);
        stats.sample(now + 2 * PERIOD, &[]);
        assert_eq!(stats.samples[2].total, 0.);
    }

    #[test]
    fn samples_are_bounded_per_transfer_and_exclude_private_or_paused_files() {
        let mut item: DownloadItem = serde_json::from_value(serde_json::json!({
            "id":1,"url":"https://example.org/a","filename":"a.mp4","save_path":"a.mp4","category":"Video",
            "downloaded_bytes":1,"status":"Downloading","speed_bps":4096.0,"date_added":"","resumable":true,"connections":4,"segments":[]
        }))
        .unwrap();
        let mut other = item.clone();
        other.id = 2;
        other.speed_bps = 1024.;
        let mut stats = Statistics::default();
        let now = Instant::now();
        stats.progress(1, 8192);
        stats.sample(now, &[item.clone(), other.clone()]);
        assert_eq!(stats.peak, 5120.);
        assert_eq!(stats.samples[0].rate(Some(2)), 1024.);
        item.private = true;
        other.status = DownloadStatus::Paused;
        let rows = [item, other];
        for i in 1..=2000 {
            stats.sample(now + Duration::from_millis(100 * i), &rows);
        }
        assert_eq!(stats.samples.len(), 121);
        assert!(stats.samples.iter().all(|s| s.total == 0.));
        assert_eq!(stats.peak, 5120.);
    }
}
