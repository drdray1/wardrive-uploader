//! Terminal UI. Controller logic is separate from drawing so tests can drive it.

use crate::archive::load_meta;
use crate::card::{mark_released, process_card};
use crate::config::Config;
use crate::devices::{list_usb_partitions, Partition};
use crate::discover::{detect_version, device_for_version, discover};
use crate::display::StatusSink;
use crate::pending::{credential_label, upload_gate};
use crate::platform::{ensure_mounted, release_mount};
use crate::queue::UploadQueue;
use crate::stats::local_stats;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Terminal;
use std::io::{self, stdout};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub struct TuiState {
    pub devices: Vec<Partition>,
    pub selected: usize,
    pub manual_path: String,
    pub preview: String,
    pub stage: String,
    pub safe_message: String,
    pub error: String,
    pub log: Vec<String>,
}

pub struct Controller {
    pub cfg: Config,
    pub state: Mutex<TuiState>,
    queue: Option<Arc<UploadQueue>>,
}

impl Controller {
    pub fn new(cfg: Config, queue: Option<Arc<UploadQueue>>) -> Self {
        let mut controller = Self {
            cfg,
            state: Mutex::new(TuiState {
                devices: Vec::new(),
                selected: 0,
                manual_path: String::new(),
                preview: String::new(),
                stage: "idle".into(),
                safe_message: String::new(),
                error: String::new(),
                log: Vec::new(),
            }),
            queue,
        };
        controller.refresh();
        controller
    }

    pub fn refresh(&mut self) {
        let devices = list_usb_partitions();
        let mut state = self.state.lock().unwrap();
        state.devices = devices;
        if state.selected >= state.devices.len() {
            state.selected = state.devices.len().saturating_sub(1);
        }
    }

    pub fn scan_path(&self, path: &Path) {
        let exclude = self.cfg.getlist("scan", "exclude_dirs");
        let sources = discover(path, &exclude);
        let version = sources.first().and_then(|p| detect_version(p));
        let device = device_for_version(version.as_deref());
        let mut state = self.state.lock().unwrap();
        state.preview = format!("{} file(s) {device}", sources.len());
        state.stage = "idle".into();
        state.log.push(format!("found {} WiGLE file(s)", sources.len()));
    }

    pub fn process_path(&self, path: &Path, dry_run: bool) -> Result<(), String> {
        if !dry_run {
            let (allowed, message) = upload_gate(&self.cfg);
            if !allowed {
                self.state.lock().unwrap().error = message.clone();
                self.state.lock().unwrap().stage = "error".into();
                return Err(message);
            }
            if !message.is_empty() {
                self.state.lock().unwrap().log.push(message);
            }
        }
        let display = TuiSink {
            state: &self.state,
        };
        let result = process_card(&self.cfg, &display, path, &path.to_string_lossy(), dry_run)?;
        let Some(result) = result else {
            return Ok(());
        };
        if dry_run {
            self.state.lock().unwrap().stage = "done".into();
            return Ok(());
        }
        let released = release_mount(path, None, cfg!(target_os = "macos")) || !path_is_mount(path);
        {
            let mut state = self.state.lock().unwrap();
            if released {
                mark_released(&result.archive_dir);
                state.safe_message = "Safe to remove card".into();
                state.stage = "safe_remove".into();
            } else {
                state.safe_message = format!(
                    "Synced. Eject/unmount {}, then it is safe to remove.",
                    path.display()
                );
            }
        }
        if let Some(queue) = &self.queue {
            queue.enqueue(result.archive_dir);
        }
        Ok(())
    }
}

fn path_is_mount(path: &Path) -> bool {
    crate::devices::find_mountpoint(&path.to_string_lossy()).is_some()
        || path.starts_with("/media")
        || path.starts_with("/Volumes")
}

struct TuiSink<'a> {
    state: &'a Mutex<TuiState>,
}

impl StatusSink for TuiSink<'_> {
    fn set_state(&self, state: &str, _progress: Option<f64>) {
        self.state.lock().unwrap().stage = state.to_string();
    }
    fn set_progress(&self, _progress: f64) {}
    fn set_result(&self, state: &str, _marks: &[(String, bool)]) {
        self.state.lock().unwrap().stage = if state == "success" {
            "done".into()
        } else {
            state.to_string()
        };
    }
    fn set_message(&self, _text: &str) {}
    fn stop(&self) {}
}

pub fn run_tui(cfg: Config, initial_path: Option<PathBuf>, queue: Arc<UploadQueue>) -> i32 {
    if !atty_stdout() {
        eprintln!("TUI mode needs a terminal (SSH with a TTY).");
        return 2;
    }
    let controller = Controller::new(cfg.clone(), Some(queue));
    if let Some(path) = initial_path {
        controller.scan_path(&path);
        controller.state.lock().unwrap().manual_path = path.to_string_lossy().into_owned();
    }
    if let Err(err) = draw_loop(&controller) {
        eprintln!("{err}");
        return 1;
    }
    0
}

fn atty_stdout() -> bool {
    unsafe { libc_isatty(1) == 1 }
}

extern "C" {
    fn isatty(fd: i32) -> i32;
}
unsafe fn libc_isatty(fd: i32) -> i32 {
    isatty(fd)
}

fn draw_loop(controller: &Controller) -> io::Result<()> {
    crossterm::terminal::enable_raw_mode()?;
    let mut stdout = stdout();
    crossterm::execute!(stdout, crossterm::terminal::EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    let result = loop {
        terminal.draw(|frame| {
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(3),
                    Constraint::Min(5),
                    Constraint::Length(3),
                ])
                .split(frame.area());
            let state = controller.state.lock().unwrap();
            let header = format!(
                "Wardrive TUI   WiGLE:{}  wdgowars:{}",
                credential_label(&controller.cfg, "wigle"),
                credential_label(&controller.cfg, "wdgowars")
            );
            let stats = local_stats(Path::new(&controller.cfg.local_dir()), Some(&controller.cfg));
            frame.render_widget(
                Paragraph::new(format!(
                    "{header}\nArchive NETS {}  RUNS {}  LAST {}  PENDING {}",
                    stats.nets, stats.runs, stats.last, stats.pending
                ))
                .block(Block::default().borders(Borders::ALL)),
                chunks[0],
            );
            let mut body = String::new();
            body.push_str("USB / removable volumes  (r refresh)\n");
            if state.devices.is_empty() {
                body.push_str("  (none found - plug in a USB SD reader, or press p for a path)\n");
            }
            for (index, device) in state.devices.iter().enumerate() {
                let mark = if index == state.selected { ">" } else { " " };
                body.push_str(&format!("{mark} {}\n", device.summary()));
            }
            if !state.manual_path.is_empty() {
                body.push_str(&format!("Path: {}\n", state.manual_path));
            }
            body.push_str(&format!("Card preview\n  {}\n", state.preview));
            body.push_str(&format!("Stage: {}\n", state.stage));
            if !state.safe_message.is_empty() {
                body.push_str(&format!("{}\n", state.safe_message));
            }
            if !state.error.is_empty() {
                body.push_str(&format!("Error: {}\n", state.error));
            }
            for line in state.log.iter().rev().take(8).rev() {
                body.push_str(line);
                body.push('\n');
            }
            frame.render_widget(Paragraph::new(body), chunks[1]);
            frame.render_widget(
                Paragraph::new("r refresh  j/k select  enter scan  p path  d dry-run  u upload  t retry  q quit"),
                chunks[2],
            );
        })?;
        if crossterm::event::poll(Duration::from_millis(150))? {
            if let crossterm::event::Event::Key(key) = crossterm::event::read()? {
                use crossterm::event::KeyCode;
                match key.code {
                    KeyCode::Char('q') | KeyCode::Esc => break Ok(()),
                    KeyCode::Char('r') => {
                        let mut devices = list_usb_partitions();
                        controller.state.lock().unwrap().devices = std::mem::take(&mut devices);
                    }
                    KeyCode::Char('j') | KeyCode::Down => {
                        let mut state = controller.state.lock().unwrap();
                        if !state.devices.is_empty() {
                            state.selected = (state.selected + 1) % state.devices.len();
                        }
                    }
                    KeyCode::Char('k') | KeyCode::Up => {
                        let mut state = controller.state.lock().unwrap();
                        if !state.devices.is_empty() {
                            state.selected = (state.selected + state.devices.len() - 1) % state.devices.len();
                        }
                    }
                    KeyCode::Enter | KeyCode::Char('s') => {
                        let target = selected_path(controller);
                        if let Some(path) = target {
                            controller.scan_path(&path);
                        }
                    }
                    KeyCode::Char('d') => {
                        if let Some(path) = selected_path(controller) {
                            let _ = controller.process_path(&path, true);
                        }
                    }
                    KeyCode::Char('u') => {
                        if let Some(path) = mounted_selection(controller) {
                            let _ = controller.process_path(&path, false);
                        }
                    }
                    KeyCode::Char('t') => {
                        if let Some(queue) = &controller.queue {
                            queue.scan_pending();
                        }
                    }
                    _ => {}
                }
            }
        }
    };
    crossterm::terminal::disable_raw_mode()?;
    crossterm::execute!(
        terminal.backend_mut(),
        crossterm::terminal::LeaveAlternateScreen
    )?;
    result
}

fn selected_path(controller: &Controller) -> Option<PathBuf> {
    let state = controller.state.lock().unwrap();
    if !state.manual_path.is_empty() {
        return Some(PathBuf::from(&state.manual_path));
    }
    let device = state.devices.get(state.selected)?;
    if device.mounted() {
        Some(PathBuf::from(&device.mountpoint))
    } else {
        Some(PathBuf::from(&device.path))
    }
}

fn mounted_selection(controller: &Controller) -> Option<PathBuf> {
    let state = controller.state.lock().unwrap();
    if !state.manual_path.is_empty() {
        return Some(PathBuf::from(&state.manual_path));
    }
    let device = state.devices.get(state.selected)?.clone();
    drop(state);
    if device.mounted() {
        return Some(PathBuf::from(device.mountpoint));
    }
    match ensure_mounted(&device.path) {
        Ok((path, _)) => Some(path),
        Err(err) => {
            controller.state.lock().unwrap().error = err;
            None
        }
    }
}

pub fn preview_count(path: &Path, exclude: &[String]) -> usize {
    discover(path, exclude).len()
}

pub fn meta_dry_run(archive: &Path) -> bool {
    load_meta(archive)
        .and_then(|meta| meta.get("dry_run").and_then(|v| v.as_bool()))
        .unwrap_or(false)
}
