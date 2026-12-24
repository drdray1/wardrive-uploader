//! Automatic card watch for the Pi appliance and the Mac LaunchAgent.

use crate::card::{mark_released, process_card};
use crate::config::Config;
use crate::devices::{list_usb_partitions, Partition};
use crate::display::StatusSink;
use crate::platform::{ensure_mounted, release_mount};
use crate::queue::UploadQueue;
use crate::recover::{recover_archives, RecoverAction};
use crate::stats::build_message;
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

pub fn run_service(cfg: Config, display: Arc<dyn StatusSink>, queue: Arc<UploadQueue>) -> ! {
    recover_and_queue(&cfg, None, &queue);
    if cfg.getbool("stats", "enabled") {
        display.set_message(&build_message(&cfg));
    }
    display.set_state("idle", None);

    let mut known: Vec<String>;
    let mut busy_path: Option<String> = None;
    // Card already present at boot or login.
    let initial = candidates();
    if let Some(card) = initial.first() {
        log::info!("card already present: {}", card.path);
        handle_card(&cfg, display.as_ref(), &queue, card);
        busy_path = Some(card.path.clone());
    }
    known = initial.iter().map(|part| part.path.clone()).collect();
    log::info!("waiting for SD card insertion...");

    loop {
        thread::sleep(Duration::from_secs(1));
        let current = candidates();
        let paths: Vec<String> = current.iter().map(|part| part.path.clone()).collect();
        if let Some(busy) = &busy_path {
            if !paths.iter().any(|path| path == busy) {
                log::info!("card removed: {busy}");
                busy_path = None;
                if !queue.is_active() {
                    display.set_state("idle", None);
                }
            }
        }
        if busy_path.is_none() {
            if let Some(card) = current.iter().find(|part| !known.iter().any(|old| old == &part.path)) {
                log::info!("card inserted: {}", card.path);
                thread::sleep(Duration::from_secs(1));
                handle_card(&cfg, display.as_ref(), &queue, card);
                busy_path = Some(card.path.clone());
            }
        }
        known = paths;
    }
}

fn candidates() -> Vec<Partition> {
    let mut parts = list_usb_partitions();
    parts.sort_by(|a, b| a.path.cmp(&b.path));
    parts
}

fn handle_card(cfg: &Config, display: &dyn StatusSink, queue: &UploadQueue, card: &Partition) {
    let mounted = match ensure_mounted(&card.path) {
        Ok(value) => value,
        Err(err) => {
            log::error!("{err}");
            display.set_state("error", None);
            return;
        }
    };
    let (mountpoint, _) = mounted;
    if cfg!(target_os = "macos") {
        let sources = crate::discover::discover(&mountpoint, &cfg.getlist("scan", "exclude_dirs"));
        if sources.is_empty() {
            log::info!("ignoring volume with no WiGLE logs: {}", mountpoint.display());
            return;
        }
    }
    match process_card(cfg, display, &mountpoint, &card.path, false) {
        Ok(Some(result)) => {
            let released = release_card(&mountpoint, &card.path);
            if released {
                mark_released(&result.archive_dir);
                announce_safe(true);
                display.set_state("safe_remove", None);
                thread::sleep(Duration::from_secs(2));
                if !result.dry_run {
                    queue.enqueue(result.archive_dir);
                }
            } else {
                announce_safe(false);
                display.set_state("error", None);
            }
        }
        Ok(None) => {
            let _ = release_card(&mountpoint, &card.path);
        }
        Err(err) => {
            log::error!("card-stage error: {err}");
            display.set_state("error", None);
            let _ = release_card(&mountpoint, &card.path);
        }
    }
}

fn release_card(mountpoint: &Path, devnode: &str) -> bool {
    release_mount(mountpoint, Some(devnode), cfg!(target_os = "macos"))
}

fn announce_safe(ok: bool) {
    if ok {
        log::info!("SAFE TO REMOVE card");
    } else {
        log::warn!("card is not safe to remove yet");
    }
    #[cfg(target_os = "macos")]
    crate::platform::macos::announce_safe_to_remove(ok);
}

pub fn recover_and_queue(cfg: &Config, card_root: Option<&Path>, queue: &UploadQueue) {
    let actions = recover_archives(
        Path::new(&cfg.local_dir()),
        card_root,
        &cfg.getlist("scan", "exclude_dirs"),
        &cfg.get("archive", "oncard_folder"),
    );
    for action in actions {
        if let RecoverAction::Queued(path) = action {
            queue.enqueue(path);
        }
    }
}

/// Test helper: a device list already populated at start is handled once.
pub fn first_present(devices: &[Partition]) -> Option<Partition> {
    let mut devices = devices.to_vec();
    devices.sort_by(|a, b| a.path.cmp(&b.path));
    devices.into_iter().next()
}
