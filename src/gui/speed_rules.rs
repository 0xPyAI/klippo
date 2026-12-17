//! Speed Limiter settings > "Speed limit by time of day": rules that change the
//! limit for all downloads at set times (for example 200 KB/s on work days from
//! 09:00 to 18:00, and no limit at night).

use std::time::{Duration, Instant};

use chrono::{Datelike, Timelike};
use serde::{Deserialize, Serialize};

use crate::gui::queues::normalize_time;
use crate::gui::state::{AppSettings, KlippoApp};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpeedRule {
    pub enabled: bool,
    /// "HH:MM". When `to` is before `from`, the rule goes past midnight.
    /// The same time for both means the full day.
    pub from: String,
    pub to: String,
    /// The days on which the rule starts, Monday first.
    pub days: [bool; 7],
    /// KBytes/sec for all downloads; 0 means no limit.
    pub kbps: u64,
}

impl Default for SpeedRule {
    fn default() -> Self {
        Self { enabled: true, from: "09:00".to_string(), to: "18:00".to_string(), days: [true, true, true, true, true, false, false], kbps: 200 }
    }
}

/// "09:30" -> 570.
fn minute_of_day(time: &str) -> Option<u32> {
    let time = normalize_time(time)?;
    let (h, m) = time.split_once(':')?;
    Some(h.parse::<u32>().ok()? * 60 + m.parse::<u32>().ok()?)
}

impl SpeedRule {
    /// True when the rule applies on `weekday` (0 = Monday) at `minute` (0..1440).
    pub fn applies(&self, weekday: usize, minute: u32) -> bool {
        let (Some(from), Some(to)) = (minute_of_day(&self.from), minute_of_day(&self.to)) else { return false };
        if !self.enabled || weekday > 6 {
            return false;
        }
        let yesterday = (weekday + 6) % 7;
        match from.cmp(&to) {
            std::cmp::Ordering::Equal => self.days[weekday],
            std::cmp::Ordering::Less => self.days[weekday] && minute >= from && minute < to,
            // Past midnight: the part after midnight belongs to the day before.
            std::cmp::Ordering::Greater => (self.days[weekday] && minute >= from) || (self.days[yesterday] && minute < to),
        }
    }

    /// "Mon-Fri 09:00-18:00: 200 KB/s".
    pub fn describe(&self) -> String {
        let limit = if self.kbps == 0 { "no limit".to_string() } else { format!("{} KB/s", self.kbps) };
        format!("{} {}-{}: {}", days_text(&self.days), self.from.trim(), self.to.trim(), limit)
    }
}

/// "Every day", "Mon-Fri", "Sat, Sun" or "Mon, Wed, Fri".
pub fn days_text(days: &[bool; 7]) -> String {
    const NAMES: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    let on: Vec<usize> = (0..7).filter(|&d| days[d]).collect();
    match on.as_slice() {
        [] => "No day".to_string(),
        [0, 1, 2, 3, 4, 5, 6] => "Every day".to_string(),
        [first, .., last] if on.len() > 2 && last - first + 1 == on.len() => format!("{}-{}", NAMES[*first], NAMES[*last]),
        _ => on.iter().map(|&d| NAMES[d]).collect::<Vec<_>>().join(", "),
    }
}

impl AppSettings {
    /// The first rule that applies at this time, when rules are on.
    pub fn speed_rule_at(&self, weekday: usize, minute: u32) -> Option<&SpeedRule> {
        if !self.speed_rules_enabled {
            return None;
        }
        self.speed_rules.iter().find(|r| r.applies(weekday, minute))
    }

    /// Bytes/sec for all downloads at this time (0 = no limit): a rule's
    /// limit while it applies, otherwise the Speed Limiter's.
    pub fn limit_bps_at(&self, weekday: usize, minute: u32) -> u64 {
        match self.speed_rule_at(weekday, minute) {
            Some(rule) => rule.kbps.saturating_mul(1024),
            None => self.global_limit_bps(),
        }
    }
}

/// Weekday (0 = Monday) and minute of the day now.
pub fn now_slot() -> (usize, u32) {
    let now = chrono::Local::now();
    (now.weekday().num_days_from_monday() as usize, now.hour() * 60 + now.minute())
}

impl KlippoApp {
    /// Sends the limit for all downloads to the engine when it changed.
    /// `force` sends it even when it did not change (after settings are saved).
    pub fn apply_speed_limit(&mut self, force: bool) {
        let (weekday, minute) = now_slot();
        let bps = self.settings.limit_bps_at(weekday, minute);
        if force || self.applied_limit_bps != Some(bps) {
            self.bridge.set_global_speed_limit(bps);
            self.applied_limit_bps = Some(bps);
        }
    }

    /// Each frame: looks at the rules once a second.
    pub fn speed_rules_tick(&mut self) {
        if self.speed_rules_checked.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
            return;
        }
        self.speed_rules_checked = Some(Instant::now());
        self.apply_speed_limit(false);
    }

    /// Status bar text for the limit now, or None without a limit.
    pub fn limit_text(&self) -> Option<String> {
        let (weekday, minute) = now_slot();
        match self.settings.speed_rule_at(weekday, minute) {
            Some(rule) if rule.kbps == 0 => Some(format!("No limit ({}-{})", rule.from.trim(), rule.to.trim())),
            Some(rule) => Some(format!("Limiter: {} KB/s ({}-{})", rule.kbps, rule.from.trim(), rule.to.trim())),
            None if self.settings.speed_limit_enabled => Some(format!("Limiter: {} KB/s", self.settings.speed_limit_kbps)),
            None => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(from: &str, to: &str, days: [bool; 7], kbps: u64) -> SpeedRule {
        SpeedRule { enabled: true, from: from.to_string(), to: to.to_string(), days, kbps }
    }
    const WORK_DAYS: [bool; 7] = [true, true, true, true, true, false, false];
    const MONDAY: usize = 0;
    const SATURDAY: usize = 5;
    const SUNDAY: usize = 6;

    #[test]
    fn a_day_rule_applies_from_its_start_to_its_end() {
        let r = rule("09:00", "18:00", WORK_DAYS, 200);
        assert!(!r.applies(MONDAY, 8 * 60 + 59));
        assert!(r.applies(MONDAY, 9 * 60));
        assert!(r.applies(MONDAY, 17 * 60 + 59));
        assert!(!r.applies(MONDAY, 18 * 60), "the end minute is not in the rule");
        assert!(!r.applies(SATURDAY, 12 * 60), "not on a day that is off");
    }

    #[test]
    fn a_night_rule_goes_past_midnight() {
        let friday_night = rule("22:00", "06:00", [false, false, false, false, true, false, false], 0);
        assert!(friday_night.applies(4, 23 * 60), "Friday 23:00");
        assert!(friday_night.applies(SATURDAY, 5 * 60), "Saturday 05:00 belongs to Friday night");
        assert!(!friday_night.applies(SATURDAY, 23 * 60), "Saturday night is not selected");
        assert!(!friday_night.applies(4, 5 * 60), "Friday 05:00 belongs to Thursday night");
        let sunday_night = rule("23:00", "01:00", [false, false, false, false, false, false, true], 10);
        assert!(sunday_night.applies(MONDAY, 30), "Monday 00:30 belongs to Sunday night");
    }

    #[test]
    fn the_same_start_and_end_is_the_full_day() {
        let r = rule("00:00", "00:00", [false, false, false, false, false, false, true], 50);
        assert!(r.applies(SUNDAY, 0));
        assert!(r.applies(SUNDAY, 23 * 60 + 59));
        assert!(!r.applies(MONDAY, 0));
    }

    #[test]
    fn bad_or_off_rules_never_apply() {
        assert!(!rule("25:00", "06:00", [true; 7], 5).applies(MONDAY, 60));
        assert!(!rule("abc", "06:00", [true; 7], 5).applies(MONDAY, 60));
        let mut off = rule("00:00", "00:00", [true; 7], 5);
        off.enabled = false;
        assert!(!off.applies(MONDAY, 60));
    }

    #[test]
    fn the_first_rule_that_applies_sets_the_limit() {
        let mut settings = AppSettings { speed_limit_enabled: true, speed_limit_kbps: 500, ..Default::default() };
        settings.speed_rules = vec![rule("09:00", "18:00", WORK_DAYS, 200), rule("00:00", "00:00", [true; 7], 0)];
        // Rules off: the Speed Limiter's limit.
        assert_eq!(settings.limit_bps_at(MONDAY, 10 * 60), 500 * 1024);
        settings.speed_rules_enabled = true;
        assert_eq!(settings.limit_bps_at(MONDAY, 10 * 60), 200 * 1024);
        assert_eq!(settings.limit_bps_at(MONDAY, 20 * 60), 0, "the second rule: no limit");
        settings.speed_rules.truncate(1);
        assert_eq!(settings.limit_bps_at(MONDAY, 20 * 60), 500 * 1024, "no rule: the Speed Limiter again");
        settings.speed_limit_enabled = false;
        assert_eq!(settings.limit_bps_at(MONDAY, 20 * 60), 0);
        assert_eq!(settings.limit_bps_at(MONDAY, 10 * 60), 200 * 1024, "a rule applies with the Speed Limiter off");
    }

    #[test]
    fn rules_read_like_a_sentence() {
        assert_eq!(rule("09:00", "18:00", WORK_DAYS, 200).describe(), "Mon-Fri 09:00-18:00: 200 KB/s");
        assert_eq!(rule("22:00", "06:00", [true; 7], 0).describe(), "Every day 22:00-06:00: no limit");
        assert_eq!(days_text(&[false, false, false, false, false, true, true]), "Sat, Sun");
        assert_eq!(days_text(&[true, false, true, false, true, false, false]), "Mon, Wed, Fri");
    }
}
