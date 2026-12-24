use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use wardrive_uploader::card::process_card;
use wardrive_uploader::clock::{ClockGate, SystemClock};
use wardrive_uploader::config::Config;
use wardrive_uploader::display::{open_display, test_display_cycle};
use wardrive_uploader::platform::{ensure_mounted, release_mount};
use wardrive_uploader::queue::UploadQueue;
use wardrive_uploader::service::run_service;
use wardrive_uploader::status::render_status;
use wardrive_uploader::tui::run_tui;

#[derive(Parser)]
#[command(name = "wardrive-uploader", about = "Wardrive upload appliance")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
    /// Process one device node and exit
    #[arg(long)]
    once: Option<String>,
    /// Process DEV but do not upload or archive originals
    #[arg(long = "dry-run")]
    dry_run: Option<String>,
    /// Cycle the Scroll pHAT through all states and exit
    #[arg(long = "test-display")]
    test_display: bool,
    /// Interactive terminal UI
    #[arg(long)]
    tui: bool,
    /// With --tui, scan this mounted card directory
    #[arg(long)]
    path: Option<PathBuf>,
}

#[derive(Subcommand)]
enum Command {
    /// Show pending runs, last result, and credential state
    Status,
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let cli = Cli::parse();
    if cli.path.is_some() && !cli.tui {
        eprintln!("--path requires --tui");
        std::process::exit(2);
    }
    let cfg = match Config::load() {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("{}", err.message);
            std::process::exit(1);
        }
    };
    if let Err(err) = cfg.check_startup() {
        eprintln!("{}", err.message);
        std::process::exit(1);
    }

    if matches!(cli.command, Some(Command::Status)) {
        print!("{}", render_status(&cfg));
        return;
    }

    let clock = Arc::new(ClockGate::new(Arc::new(SystemClock)));

    if cli.tui {
        let display = Arc::new(wardrive_uploader::display::LogSink::default());
        let queue = UploadQueue::new(cfg.clone(), display, clock);
        queue.start();
        std::process::exit(run_tui(cfg, cli.path, queue));
    }

    let display = open_display(cfg.brightness(), cfg.getint("display", "rotate"));
    if cli.test_display {
        test_display_cycle(display.as_ref());
        display.stop();
        return;
    }
    if let Some(dev) = cli.dry_run {
        run_one(&cfg, display.as_ref(), &dev, true, None);
        display.stop();
        return;
    }
    if let Some(dev) = cli.once {
        let queue = UploadQueue::new(cfg.clone(), Arc::clone(&display), clock);
        queue.start();
        run_one(&cfg, display.as_ref(), &dev, false, Some(&queue));
        let deadline = std::time::Instant::now() + Duration::from_secs(1800);
        while queue.is_active() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_secs(1));
        }
        display.stop();
        return;
    }

    let queue = UploadQueue::new(cfg.clone(), Arc::clone(&display), clock);
    queue.start();
    run_service(cfg, display, queue);
}

fn run_one(
    cfg: &Config,
    display: &dyn wardrive_uploader::display::StatusSink,
    dev: &str,
    dry_run: bool,
    queue: Option<&UploadQueue>,
) {
    let (mountpoint, _) = match ensure_mounted(dev) {
        Ok(value) => value,
        Err(err) => {
            eprintln!("{err}");
            display.set_state("error", None);
            return;
        }
    };
    match process_card(cfg, display, &mountpoint, dev, dry_run) {
        Ok(Some(result)) => {
            let released = release_mount(&mountpoint, Some(dev), false);
            if released && !dry_run {
                display.set_state("safe_remove", None);
                if let Some(queue) = queue {
                    queue.enqueue(result.archive_dir);
                }
            }
        }
        Ok(None) => {
            let _ = release_mount(&mountpoint, Some(dev), false);
        }
        Err(err) => {
            eprintln!("{err}");
            display.set_state("error", None);
            let _ = release_mount(&mountpoint, Some(dev), false);
        }
    }
}
