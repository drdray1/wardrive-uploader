use super::StatusSink;
use std::sync::Mutex;

#[derive(Default)]
pub struct LogSink {
    pub last_state: Mutex<String>,
    pub last_result: Mutex<String>,
    pub messages: Mutex<Vec<String>>,
}

impl StatusSink for LogSink {
    fn set_state(&self, state: &str, progress: Option<f64>) {
        *self.last_state.lock().unwrap() = state.to_string();
        match progress {
            Some(progress) => log::info!("display state -> {state} ({}%)", (progress * 100.0) as i32),
            None => log::info!("display state -> {state}"),
        }
    }

    fn set_progress(&self, progress: f64) {
        log::info!("display progress -> {}%", (progress * 100.0) as i32);
    }

    fn set_result(&self, state: &str, marks: &[(String, bool)]) {
        *self.last_result.lock().unwrap() = state.to_string();
        log::info!("display result -> {state} marks={marks:?}");
    }

    fn set_message(&self, text: &str) {
        self.messages.lock().unwrap().push(text.to_string());
        log::info!("display message -> {text}");
    }

    fn stop(&self) {}
}
