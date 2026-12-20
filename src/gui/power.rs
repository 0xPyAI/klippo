//! Sleep and wake: Windows does not go to sleep while files download
//! (Options > Downloads), and a queue can wake the computer from sleep at its
//! start time (Scheduler > "Wake the computer to start the download").

use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, Local};

use crate::gui::state::KlippoApp;

/// The computer wakes this much before the start, so the network is back in time.
pub const WAKE_EARLY: Duration = Duration::from_secs(60);
/// Windows stays awake this long before a queue that wakes the computer starts:
/// after a wake by a timer, Windows goes back to sleep in about two minutes.
const STAY_UP_BEFORE_START: chrono::TimeDelta = chrono::TimeDelta::minutes(3);

/// Tells Windows not to sleep while `awake` is true (the screen can still
/// turn off). The request belongs to the calling thread until the next call.
#[cfg(windows)]
pub fn keep_system_awake(awake: bool) {
    use windows_sys::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED};
    let flags = if awake { ES_CONTINUOUS | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS };
    // SAFETY: a plain call with flag values.
    unsafe { SetThreadExecutionState(flags) };
}

#[cfg(not(windows))]
pub fn keep_system_awake(_awake: bool) {}

/// Windows' "Allow wake timers" value in the active power plan, plugged in and
/// on battery: 0 off, 1 on, 2 "Important wake timers only".
#[cfg(windows)]
pub fn wake_timer_setting() -> Option<(u32, u32)> {
    use windows_sys::core::GUID;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::System::Power::{PowerGetActiveScheme, PowerReadACValueIndex, PowerReadDCValueIndex};
    const SLEEP_GROUP: GUID = GUID::from_u128(0x238c9fa8_0aad_41ed_83f4_97be242c8f20);
    const ALLOW_RTC_WAKE: GUID = GUID::from_u128(0xbd3b718a_0680_4d9d_8ab2_e1d2b4ac806d);
    let mut scheme: *mut GUID = std::ptr::null_mut();
    // SAFETY: Windows writes a GUID pointer that LocalFree releases; the
    // reads get valid pointers to GUIDs and to u32 values.
    unsafe {
        if PowerGetActiveScheme(std::ptr::null_mut(), &mut scheme) != 0 || scheme.is_null() {
            return None;
        }
        let (mut ac, mut dc) = (0u32, 0u32);
        let read_ac = PowerReadACValueIndex(std::ptr::null_mut(), scheme, &SLEEP_GROUP, &ALLOW_RTC_WAKE, &mut ac);
        let read_dc = PowerReadDCValueIndex(std::ptr::null_mut(), scheme, &SLEEP_GROUP, &ALLOW_RTC_WAKE, &mut dc);
        LocalFree(scheme as _);
        (read_ac == 0 && read_dc == 0).then_some((ac, dc))
    }
}

#[cfg(not(windows))]
pub fn wake_timer_setting() -> Option<(u32, u32)> {
    None
}

/// A warning for the Scheduler when Windows does not let programs wake the
/// computer. The dialog asks each frame, so the answer is kept for 5 seconds.
pub fn wake_timer_warning() -> Option<String> {
    use std::sync::Mutex;
    static LAST: Mutex<Option<(Instant, Option<String>)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, warning)) = last.as_ref().filter(|(at, _)| at.elapsed() < Duration::from_secs(5)) {
        return warning.clone();
    }
    let warning = read_wake_timer_warning();
    *last = Some((Instant::now(), warning.clone()));
    warning
}

fn read_wake_timer_warning() -> Option<String> {
    let (ac, dc) = wake_timer_setting()?;
    let name = |v: u32| if v == 0 { "Disable" } else { "Important Wake Timers Only" };
    let place = "Control Panel > Power Options > Change plan settings > Change advanced power settings > Sleep > Allow wake timers";
    match (ac == 1, dc == 1) {
        (true, true) => None,
        (false, false) => Some(format!("Windows does not let programs wake this computer (\"{}\"). Set \"Enable\" in {place}.", name(ac))),
        (false, true) => Some(format!("Plugged in, Windows does not let programs wake this computer (\"{}\"). Set \"Enable\" in {place}.", name(ac))),
        (true, false) => Some(format!("On battery, Windows does not let programs wake this computer (\"{}\"). Set \"Enable\" in {place}.", name(dc))),
    }
}

/// A Windows timer that wakes the computer from sleep (or hibernation) at a
/// set time. Windows removes it when Klippo closes.
#[cfg(windows)]
pub struct WakeTimer {
    handle: windows_sys::Win32::Foundation::HANDLE,
    at: Option<SystemTime>,
}

#[cfg(windows)]
impl WakeTimer {
    pub fn new() -> Option<Self> {
        use windows_sys::Win32::System::Threading::{CreateWaitableTimerExW, CREATE_WAITABLE_TIMER_MANUAL_RESET, TIMER_ALL_ACCESS};
        // SAFETY: no name and no security attributes; the handle is closed in Drop.
        let handle = unsafe { CreateWaitableTimerExW(std::ptr::null(), std::ptr::null(), CREATE_WAITABLE_TIMER_MANUAL_RESET, TIMER_ALL_ACCESS) };
        (!handle.is_null()).then_some(Self { handle, at: None })
    }

    /// The wake time now set.
    pub fn at(&self) -> Option<SystemTime> {
        self.at
    }

    /// Wakes the computer at `at`; None removes the wake time. Err when
    /// Windows refuses, or when this computer cannot wake by a timer.
    pub fn set(&mut self, at: Option<SystemTime>) -> Result<(), String> {
        use windows_sys::Win32::Foundation::{GetLastError, ERROR_NOT_SUPPORTED};
        use windows_sys::Win32::System::Threading::{CancelWaitableTimer, SetWaitableTimer};
        self.at = None;
        let Some(when) = at else {
            // SAFETY: the handle is a live timer handle.
            unsafe { CancelWaitableTimer(self.handle) };
            return Ok(());
        };
        let due = filetime(when).ok_or("the time is before 1970")?;
        // SAFETY: `due` lives across the call; no completion routine; fResume = TRUE wakes the computer.
        let ok = unsafe { SetWaitableTimer(self.handle, &due, 0, None, std::ptr::null(), 1) } != 0;
        // SetWaitableTimer succeeds but sets ERROR_NOT_SUPPORTED when it cannot wake the computer.
        let last = unsafe { GetLastError() };
        if !ok {
            return Err(format!("Windows refused the wake timer (error {last})"));
        }
        if last == ERROR_NOT_SUPPORTED {
            return Err("This computer cannot wake from sleep by a timer".to_string());
        }
        self.at = Some(when);
        Ok(())
    }
}

#[cfg(windows)]
impl Drop for WakeTimer {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateWaitableTimerExW and is closed only here.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.handle) };
    }
}

/// Windows FILETIME (100-nanosecond steps since 1601, UTC) of a time.
pub fn filetime(time: SystemTime) -> Option<i64> {
    const FROM_1601_TO_1970: i64 = 116_444_736_000_000_000;
    let since_1970 = time.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    i64::try_from(since_1970.as_nanos() / 100).ok().map(|t| t + FROM_1601_TO_1970)
}

impl KlippoApp {
    /// The next start of a queue that wakes the computer.
    pub fn next_wake_start(&self, now: DateTime<Local>) -> Option<DateTime<Local>> {
        let individual = self.downloads.iter().filter(|d| d.can_schedule()).filter_map(|item| item.schedule)
            .filter(|s| s.wake && s.at > now.timestamp()).filter_map(|s| s.local());
        self.settings.queues.iter().filter(|q| q.wake_to_start).filter_map(|q| q.next_start(now)).chain(individual).min()
    }

    /// Every 2 seconds: keeps Windows awake while files download (or just
    /// before a queue that woke the computer starts), and sets the wake timer
    /// for the next queue start.
    pub fn power_tick(&mut self) {
        if self.power_checked.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
            return;
        }
        self.power_checked = Some(Instant::now());
        let now = Local::now();
        let next_start = self.next_wake_start(now);
        let downloading = self.settings.keep_awake && self.downloads.iter().any(|d| d.status.is_active() && !d.recovery.offline());
        let start_soon = next_start.is_some_and(|t| t - now <= STAY_UP_BEFORE_START);
        let awake = downloading || start_soon;
        if self.system_awake != awake {
            keep_system_awake(awake);
            self.system_awake = awake;
        }
        #[cfg(windows)]
        {
            let wake_at = next_start.map(|t| SystemTime::from(t) - WAKE_EARLY).filter(|t| *t > SystemTime::now());
            if self.wake_timer.as_ref().map(|w| w.at()) == Some(wake_at) || (wake_at.is_none() && self.wake_timer.is_none()) {
                return;
            }
            if self.wake_timer.is_none() {
                self.wake_timer = WakeTimer::new();
            }
            let Some(timer) = self.wake_timer.as_mut() else { return };
            let result = timer.set(wake_at);
            if crate::gui::system::test_log(&format!("wake timer {:?} -> {:?}", wake_at.map(|t| DateTime::<Local>::from(t).format("%Y-%m-%d %H:%M").to_string()), result)) {
                return;
            }
            if let Err(e) = result {
                if self.wake_error.as_deref() != Some(e.as_str()) {
                    self.set_status(format!("Klippo cannot wake the computer for a scheduled download. {e}"));
                    self.wake_error = Some(e);
                }
            } else {
                self.wake_error = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filetime_counts_from_1601() {
        assert_eq!(filetime(SystemTime::UNIX_EPOCH), Some(116_444_736_000_000_000));
        assert_eq!(filetime(SystemTime::UNIX_EPOCH + Duration::from_secs(1)), Some(116_444_736_010_000_000));
    }

    #[cfg(windows)]
    #[test]
    fn a_wake_timer_can_be_set_and_removed() {
        let mut timer = WakeTimer::new().expect("a timer handle");
        let in_an_hour = SystemTime::now() + Duration::from_secs(3600);
        match timer.set(Some(in_an_hour)) {
            Ok(()) => assert_eq!(timer.at(), Some(in_an_hour)),
            // A computer without wake support still gives a clear reason.
            Err(e) => assert!(e.contains("cannot wake"), "{e}"),
        }
        timer.set(None).unwrap();
        assert_eq!(timer.at(), None);
    }

    /// The execution state of the whole system (all programs' requests).
    #[cfg(windows)]
    fn system_state() -> u32 {
        use windows_sys::Win32::System::Power::{CallNtPowerInformation, SystemExecutionState};
        let mut state = 0u32;
        // SAFETY: the output buffer is a u32, as SystemExecutionState needs.
        let status = unsafe { CallNtPowerInformation(SystemExecutionState, std::ptr::null(), 0, &mut state as *mut u32 as *mut _, 4) };
        assert_eq!(status, 0);
        state
    }

    #[cfg(windows)]
    #[test]
    fn windows_stays_awake_while_klippo_asks() {
        use windows_sys::Win32::System::Power::ES_SYSTEM_REQUIRED;
        keep_system_awake(true);
        assert_ne!(system_state() & ES_SYSTEM_REQUIRED, 0, "Windows knows that a program needs the computer awake");
        // Another program can also ask, so the state after this call is not checked.
        keep_system_awake(false);
    }

    #[cfg(windows)]
    #[test]
    fn windows_reports_its_wake_timer_setting() {
        let (ac, dc) = wake_timer_setting().expect("the active power plan");
        assert!(ac <= 2 && dc <= 2, "{ac} {dc}");
        assert_eq!(read_wake_timer_warning().is_none(), ac == 1 && dc == 1);
        assert_eq!(wake_timer_warning(), read_wake_timer_warning(), "the kept answer is the same");
    }
}
