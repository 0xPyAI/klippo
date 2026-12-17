use eframe::egui::{self, Context, RichText};

use super::dialog_window;
use super::classic_ui::{button, group_box, right_buttons};
use crate::gui::queues::normalize_time;
use crate::gui::speed_rules::{now_slot, SpeedRule};
use crate::gui::state::KlippoApp;

/// What Cancel puts back: the limit, "on startup", the rules switch and the rules.
type Backup = (u64, bool, bool, Vec<SpeedRule>);

const DAY_LETTERS: [&str; 7] = ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"];

/// "Speed Limiter settings" (Downloads > Speed Limiter > Settings...). The limiter
/// itself is turned on and off from the same menu.
pub fn render_speed_limiter_modal(app: &mut KlippoApp, ctx: &Context) {
    if !app.show_speed_limiter_dialog {
        return;
    }
    // Restore point for Cancel, taken when the dialog opens.
    let backup_id = egui::Id::new("speed_limiter_backup");
    let backup: Backup = ctx.data_mut(|d| {
        d.get_temp_mut_or_insert_with(backup_id, || {
            let s = &app.settings;
            (s.speed_limit_kbps, s.speed_limit_on_startup, s.speed_rules_enabled, s.speed_rules.clone())
        })
        .clone()
    });
    let error_id = egui::Id::new("speed_limiter_error");
    let mut is_open = true;
    let mut cancel = false;
    let mut ok = false;

    dialog_window("Speed Limiter settings", ctx, 480.0)
        .id(egui::Id::new("speed_limiter_dialog"))
        .open(&mut is_open)
        .resizable(false)
        .show(ctx, |ui| {
            ui.set_width(480.0);
            ui.set_max_width(480.0);
            ui.horizontal(|ui| {
                ui.label("Maximum download speed for all files");
                ui.add(egui::DragValue::new(&mut app.settings.speed_limit_kbps).speed(10).range(1..=1_000_000));
                ui.label("KBytes/sec");
            });
            ui.add_space(6.0);
            ui.label(
                "A very low limit can make some servers close the connection. Avoid it for downloads \
                 that cannot resume.",
            );
            ui.add_space(4.0);
            ui.checkbox(&mut app.settings.speed_limit_on_startup, "Always turn on Speed Limiter on Klippo startup");
            ui.add_space(6.0);
            group_box(ui, "Speed limit by time of day", |ui| render_rules(app, ui));
            if let Some(error) = ui.ctx().data(|d| d.get_temp::<String>(error_id)) {
                ui.label(RichText::new(error).color(egui::Color32::from_rgb(179, 38, 30)));
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                right_buttons(ui, |ui| {
                    cancel = button(ui, true, "Cancel").clicked();
                    ok = button(ui, true, "OK").clicked();
                });
            });
        });

    if ok {
        let mut bad = false;
        for rule in &mut app.settings.speed_rules {
            match (normalize_time(&rule.from), normalize_time(&rule.to)) {
                (Some(from), Some(to)) => (rule.from, rule.to) = (from, to),
                _ => bad = true,
            }
        }
        if bad {
            ctx.data_mut(|d| d.insert_temp(error_id, "Write each time as HH:MM, for example 09:00 or 22:30.".to_string()));
            return;
        }
        app.save_settings();
    } else if cancel || !is_open {
        let (kbps, on_startup, rules_on, rules) = backup;
        let s = &mut app.settings;
        (s.speed_limit_kbps, s.speed_limit_on_startup, s.speed_rules_enabled, s.speed_rules) = (kbps, on_startup, rules_on, rules);
    }
    if ok || cancel || !is_open {
        ctx.data_mut(|d| {
            d.remove::<Backup>(backup_id);
            d.remove::<String>(error_id);
        });
        app.show_speed_limiter_dialog = false;
    }
}

/// The rule list: on/off, from, to, days, KB/s and a delete button for each rule.
fn render_rules(app: &mut KlippoApp, ui: &mut egui::Ui) {
    ui.checkbox(&mut app.settings.speed_rules_enabled, "Change the speed limit by time of day");
    let enabled = app.settings.speed_rules_enabled;
    ui.add_enabled_ui(enabled, |ui| {
        let mut delete = None;
        for (i, rule) in app.settings.speed_rules.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.checkbox(&mut rule.enabled, "").on_hover_text("Use this rule");
                ui.add(egui::TextEdit::singleline(&mut rule.from).desired_width(40.0)).on_hover_text("From (HH:MM)");
                ui.label("-");
                ui.add(egui::TextEdit::singleline(&mut rule.to).desired_width(40.0))
                    .on_hover_text("To (HH:MM). An earlier time than \"from\" goes past midnight; the same time is the full day.");
                for (day, letter) in DAY_LETTERS.iter().enumerate() {
                    ui.toggle_value(&mut rule.days[day], *letter);
                }
                ui.add(egui::DragValue::new(&mut rule.kbps).speed(10).range(0..=1_000_000)).on_hover_text("0 = no limit");
                ui.label("KB/s");
                if ui.small_button("✖").on_hover_text("Delete this rule").clicked() {
                    delete = Some(i);
                }
            });
        }
        if let Some(i) = delete {
            app.settings.speed_rules.remove(i);
        }
        if button(ui, true, "Add rule").clicked() {
            app.settings.speed_rules.push(SpeedRule::default());
        }
        ui.label(
            RichText::new(
                "While a rule applies, its limit replaces the limit above, also when the Speed Limiter \
                 is off. 0 KB/s means no limit. When rules overlap, the first one applies.",
            )
            .size(11.0),
        );
        let (weekday, minute) = now_slot();
        let now = match app.settings.speed_rule_at(weekday, minute) {
            Some(rule) => format!("Now: {}", rule.describe()),
            None => "Now: no rule applies".to_string(),
        };
        ui.label(RichText::new(now).size(11.0).strong());
    });
}
