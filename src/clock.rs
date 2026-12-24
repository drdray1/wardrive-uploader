//! Clock sanity for uploads. The Pi Zero has no RTC.

use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub trait Clock: Send + Sync {
    fn unix_year(&self) -> i32;
    fn ntp_synchronized(&self) -> Option<bool>;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn unix_year(&self) -> i32 {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        year_from_unix(secs)
    }

    fn ntp_synchronized(&self) -> Option<bool> {
        let output = Command::new("timedatectl")
            .args(["show", "-p", "NTPSynchronized", "--value"])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        match text.trim() {
            "yes" => Some(true),
            "no" => Some(false),
            _ => None,
        }
    }
}

pub struct FixedClock {
    pub year: i32,
    pub ntp: Option<bool>,
}

impl Clock for FixedClock {
    fn unix_year(&self) -> i32 {
        self.year
    }
    fn ntp_synchronized(&self) -> Option<bool> {
        self.ntp
    }
}

pub fn clock_is_sane(clock: &dyn Clock) -> bool {
    if clock.unix_year() < 2024 {
        return false;
    }
    match clock.ntp_synchronized() {
        Some(false) => false,
        Some(true) | None => true,
    }
}

/// Wait until the clock looks sane, or until `attempts` checks have failed.
pub fn wait_for_sane_clock(clock: &dyn Clock, attempts: u32, pause: Duration) -> bool {
    for attempt in 0..attempts.max(1) {
        if clock_is_sane(clock) {
            return true;
        }
        if attempt + 1 < attempts.max(1) {
            thread::sleep(pause);
        }
    }
    clock_is_sane(clock)
}

pub fn year_from_unix(secs: u64) -> i32 {
    // Civil year from Unix days, sufficient for the 2024 gate.
    let days = (secs / 86_400) as i64;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    (yoe as i64 + era * 400) as i32
}

pub struct ClockGate {
    clock: Arc<dyn Clock>,
    pub attempts: u32,
    pub pause: Duration,
    warned: AtomicBool,
}

impl ClockGate {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            attempts: 30,
            pause: Duration::from_secs(2),
            warned: AtomicBool::new(false),
        }
    }

    pub fn allow_upload(&self) -> bool {
        if wait_for_sane_clock(self.clock.as_ref(), self.attempts, self.pause) {
            self.warned.store(false, Ordering::SeqCst);
            return true;
        }
        if !self.warned.swap(true, Ordering::SeqCst) {
            log::error!(
                "clock is still wrong (year {}); waiting for time sync before upload",
                self.clock.unix_year()
            );
        } else {
            log::error!(
                "clock is still wrong (year {}); upload remains pending",
                self.clock.unix_year()
            );
        }
        false
    }
}
