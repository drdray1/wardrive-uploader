//! Status display: Scroll pHAT when present, otherwise logs.

mod log_sink;
#[cfg(target_os = "linux")]
mod scroll;

pub use log_sink::LogSink;

use std::sync::Arc;

pub trait StatusSink: Send + Sync {
    fn set_state(&self, state: &str, progress: Option<f64>);
    fn set_progress(&self, progress: f64);
    fn set_result(&self, state: &str, marks: &[(String, bool)]);
    fn set_message(&self, text: &str);
    fn stop(&self);
}

pub fn open_display(brightness: u8, rotate: i64) -> Arc<dyn StatusSink> {
    #[cfg(target_os = "linux")]
    {
        if let Some(display) = scroll::ScrollDisplay::open(brightness, rotate) {
            return Arc::new(display);
        }
    }
    let _ = (brightness, rotate);
    Arc::new(LogSink::default())
}

pub fn test_display_cycle(display: &dyn StatusSink) {
    display.set_message("NETS 2239616   RUNS 9   LAST 26053");
    display.set_state("idle", None);
    for state in [
        "scanning",
        "copying",
        "merging",
        "uploading",
        "safe_remove",
        "none",
    ] {
        let progress = if state == "uploading" { Some(0.6) } else { None };
        display.set_state(state, progress);
    }
    display.set_result(
        "success",
        &[("wigle".into(), true), ("wdgowars".into(), true)],
    );
    display.set_result(
        "error",
        &[("wigle".into(), true), ("wdgowars".into(), false)],
    );
}
