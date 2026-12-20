//! One-time starts have their own clock and never compete with queue scheduling.
use chrono::{DateTime, Duration, Local, LocalResult, NaiveDateTime, TimeZone};
use eframe::egui::{self, Context, Ui};
use serde::{Deserialize, Serialize};

use super::state::{DownloadItem, DownloadStatus, KlippoApp};
use super::views::{
    dialog_ui::{button, note, primary_button, right_buttons},
    dialog_window,
};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Schedule {
    pub at: i64,
    #[serde(default)]
    pub wake: bool,
}

impl Schedule {
    pub fn local(self) -> Option<DateTime<Local>> {
        Local.timestamp_opt(self.at, 0).single()
    }

    pub fn label(self) -> String {
        self.local().map(|date| date.format("%d %b %Y · %H:%M").to_string()).unwrap_or_else(|| "Invalid time".into())
    }
}

#[derive(Clone, Debug)]
pub struct Form {
    date: String,
    time: String,
    wake: bool,
}

impl Default for Form {
    fn default() -> Self {
        Self::from_date(Local::now() + Duration::minutes(15), false)
    }
}

impl Form {
    fn from_date(when: DateTime<Local>, wake: bool) -> Self {
        Self { date: when.format("%Y-%m-%d").to_string(), time: when.format("%H:%M").to_string(), wake }
    }

    fn validate(&self, now: DateTime<Local>) -> Result<Schedule, &'static str> {
        let text = format!("{} {}", self.date.trim(), self.time.trim());
        let date = NaiveDateTime::parse_from_str(&text, "%Y-%m-%d %H:%M")
            .map_err(|_| "Use a date like 2027-02-28 and a 24-hour time like 17:30.")?;
        let when = match Local.from_local_datetime(&date) {
            LocalResult::Single(value) => value,
            LocalResult::None => return Err("That local time does not exist. Choose a different time."),
            LocalResult::Ambiguous(_, _) => return Err("That local time occurs twice. Choose a time outside the clock change."),
        };
        if when <= now {
            return Err("Choose a future date and time.");
        }
        Ok(Schedule { at: when.timestamp(), wake: self.wake })
    }

    pub fn fields(&mut self, ui: &mut Ui, private: bool) -> Option<Schedule> {
        let now = Local::now();
        ui.horizontal_wrapped(|ui| {
            ui.label("Local date");
            ui.add(egui::TextEdit::singleline(&mut self.date).desired_width(98.).hint_text("YYYY-MM-DD"));
            ui.label("Time");
            ui.add(egui::TextEdit::singleline(&mut self.time).desired_width(55.).hint_text("HH:MM"));
            ui.label(now.format("UTC %:z").to_string());
        });
        ui.horizontal_wrapped(|ui| {
            for (minutes, label) in [(15, "In 15 min"), (60, "In 1 hour")] {
                if ui.small_button(label).clicked() {
                    *self = Self::from_date(now + Duration::minutes(minutes), self.wake);
                }
            }
            if ui.small_button("Tomorrow 09:00").clicked() {
                self.date = now.date_naive().succ_opt().unwrap().to_string();
                self.time = "09:00".into();
            }
            #[cfg(windows)]
            ui.checkbox(&mut self.wake, "Wake PC if possible");
        });
        if private {
            note(ui, "Keep Klippo running. Closing it clears this private schedule.");
        } else {
            note(ui, "Klippo must be running. A missed start runs when Klippo next opens.");
        }
        match self.validate(now) {
            Ok(when) => Some(when),
            Err(reason) => {
                ui.colored_label(super::theme::current(ui.ctx()).warning, reason);
                None
            }
        }
    }
}

impl DownloadItem {
    pub fn can_schedule(&self) -> bool {
        self.status.can_start() && !self.media.live
    }

    pub fn schedule_start(&mut self, schedule: Option<Schedule>) {
        self.schedule = schedule;
        if schedule.is_some() {
            self.recovery = Default::default();
            self.queue = None;
            self.legacy_in_queue = false;
            self.retries_done = 0;
            self.error_message = None;
            if self.status != DownloadStatus::Paused {
                self.status = DownloadStatus::Queued;
            }
        } else if self.status == DownloadStatus::Queued && self.queue.is_none() {
            self.status = DownloadStatus::Paused;
        }
    }

    pub fn due(&self, now: i64) -> bool {
        self.can_schedule() && self.queue.is_none() && self.schedule.is_some_and(|s| s.at <= now)
    }

    pub fn display_status(&self) -> String {
        if let Some(label) = self.recovery.label() {
            return label.to_string();
        }
        if self.repairing {
            return "Repairing video".into();
        }
        if let Some(schedule) = self.schedule {
            return format!("Scheduled · {}", schedule.label());
        }
        self.chapter_progress().unwrap_or_else(|| self.status.display_text().to_owned())
    }
}

impl KlippoApp {
    pub(super) fn scheduled_downloads_tick(&mut self, now: i64) {
        // A stopped transfer may finish pausing after it was scheduled.
        let due = super::queues::ordered_ids(
            self.downloads.iter().filter(|d| d.due(now) && !self.refresh.as_ref().is_some_and(|r| r.id == d.id))
        );
        for id in due {
            if self.limit_reached() {
                break;
            }
            self.queue_skip.remove(&id);
            // start_item consumes the schedule only after its preflight checks.
            self.start_item(id, false);
        }
    }

    pub(super) fn edit_schedule(&mut self, id: u64) {
        let Some(item) = self.item(id).filter(|i| i.can_schedule()) else { return };
        let form = item.schedule.and_then(|s| Some(Form::from_date(s.local()?, s.wake))).unwrap_or_default();
        self.schedule_dialog = Some(Dialog { target: Some(id), form });
    }
}

#[derive(Default)]
pub struct Dialog {
    target: Option<u64>,
    form: Form,
}

pub(super) fn render(app: &mut KlippoApp, ctx: &Context) {
    let Some(mut dialog) = app.schedule_dialog.take() else { return };
    let mut open = true;
    let mut close = false;
    let mut edit = None;
    let mut change = None;
    let mut start = None;
    dialog_window("Scheduled downloads", ctx, 510.).open(&mut open).show(ctx, |ui| {
        ui.set_width(510.);
        if let Some(id) = dialog.target {
            let Some(item) = app.item(id).filter(|i| i.can_schedule()) else {
                close = true;
                return;
            };
            ui.strong(&item.filename);
            if item.queue.is_some() {
                note(ui, "Saving a separate start time removes this download from its queue.");
            }
            let selected = dialog.form.fields(ui, item.private);
            right_buttons(ui, |ui| {
                if primary_button(ui, selected.is_some(), "Save schedule").clicked() {
                    change = Some((id, selected));
                    close = true;
                }
                if item.schedule.is_some() && button(ui, true, "Clear schedule").clicked() {
                    change = Some((id, None));
                    close = true;
                }
                if button(ui, true, "Cancel").clicked() {
                    close = true;
                }
            });
        } else {
            let mut scheduled = app.downloads.iter().filter_map(|d| Some((d.schedule?, d))).collect::<Vec<_>>();
            scheduled.sort_by_key(|(s, _)| s.at);
            if scheduled.is_empty() {
                note(ui, "Choose Schedule in Download File Info or right-click a paused or queued file to set its start time.");
            }
            egui::ScrollArea::vertical().max_height(320.).show(ui, |ui| {
                for (when, item) in scheduled {
                    ui.push_id(item.id, |ui| {
                        ui.add(egui::Label::new(&item.filename).truncate()).on_hover_text(&item.filename);
                        ui.horizontal(|ui| {
                            ui.label(when.label());
                            if item.private {
                                ui.weak("Private");
                            }
                            if ui.small_button("Edit").clicked() {
                                edit = Some(item.id);
                            }
                            if ui.small_button("Start now").clicked() {
                                start = Some(item.id);
                            }
                            if ui.small_button("Clear").clicked() {
                                change = Some((item.id, None));
                            }
                        });
                        ui.separator();
                    });
                }
            });
            if button(ui, true, "Close").clicked() {
                close = true;
            }
        }
    });
    if let Some((id, schedule)) = change {
        if let Some(item) = app.item_mut(id).filter(|d| d.can_schedule()) {
            item.schedule_start(schedule);
            app.save_downloads();
        }
    }
    if let Some(id) = start {
        app.resume_download(id);
    }
    if let Some(id) = edit {
        app.edit_schedule(id);
    } else if open && !close {
        app.schedule_dialog = Some(dialog);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedules_validate_dates_and_round_trip_the_local_clock() {
        let now = Local::now();
        let mut f = Form::from_date(now + Duration::days(2), true);
        f.time = "12:30".into();
        let s = f.validate(now).unwrap();
        assert!(s.wake);
        assert_eq!(s.local().unwrap().format("%H:%M").to_string(), "12:30");
        f.time = "25:90".into();
        assert!(f.validate(now).is_err());
        f.time = "12:00".into();
        f.date = "2030-02-30".into();
        assert!(f.validate(now).is_err());
        f.date = "2000-01-01".into();
        assert!(f.validate(now).is_err());
    }

    #[test]
    fn independent_start_survives_restart_and_respects_queue_and_live_state() {
        let mut item: DownloadItem = serde_json::from_value(serde_json::json!({
            "id": 3, "url":"https://example.org/one", "filename":"clip.mp4", "save_path":"clip.mp4", "category":"Video",
            "downloaded_bytes":9, "status":"Paused", "speed_bps":0., "date_added":"", "resumable":true,"connections":4,"segments":[], "queue":4
        })).unwrap();
        item.schedule_start(Some(Schedule { at: 200, wake: false }));
        let mut item: DownloadItem = serde_json::from_slice(&serde_json::to_vec(&item).unwrap()).unwrap();
        assert_eq!(item.queue, None);
        assert!(!item.due(199));
        assert!(item.due(200) && item.due(300));
        assert_eq!(item.downloaded_bytes, 9);
        item.media.live = true;
        assert!(!item.due(201));
        item.media.live = false;
        item.schedule_start(None);
        assert!(!item.due(201));
    }
}
