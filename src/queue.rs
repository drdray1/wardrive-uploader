//! Background merge and upload, decoupled from the SD card.

use crate::archive::{load_meta, source_paths, update_meta};
use crate::clock::ClockGate;
use crate::config::Config;
use crate::display::StatusSink;
use crate::merge::merge_split;
use crate::pending::{
    configured_uploader_names, run_is_pending, skipped_uploader_names, uploader_attempt_count,
    uploader_seen, uploader_succeeded,
};
use crate::stats::build_message;
use crate::upload::{build_uploaders, upload_with_retry, Uploader};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

pub const RESCAN_SECONDS: u64 = 600;
pub const RESULT_HOLD_SECONDS: u64 = 6;

pub struct UploadQueue {
    cfg: Config,
    display: Arc<dyn StatusSink>,
    uploaders: Vec<Arc<dyn Uploader>>,
    required: HashSet<String>,
    local_dir: PathBuf,
    retries: u32,
    max_attempts: i64,
    clock: Arc<ClockGate>,
    queue: Mutex<Vec<PathBuf>>,
    inflight: Mutex<HashSet<PathBuf>>,
    active: AtomicBool,
    hold: Duration,
}

impl UploadQueue {
    pub fn new(cfg: Config, display: Arc<dyn StatusSink>, clock: Arc<ClockGate>) -> Arc<Self> {
        let uploaders = build_uploaders(&cfg)
            .into_iter()
            .map(|uploader| Arc::<dyn Uploader>::from(uploader))
            .collect();
        Arc::new(Self {
            required: cfg.getlist("upload", "required").into_iter().collect(),
            local_dir: PathBuf::from(cfg.local_dir()),
            retries: cfg.retries(),
            max_attempts: cfg.max_attempts(),
            cfg,
            display,
            uploaders,
            clock,
            queue: Mutex::new(Vec::new()),
            inflight: Mutex::new(HashSet::new()),
            active: AtomicBool::new(false),
            hold: Duration::from_secs(RESULT_HOLD_SECONDS),
        })
    }

    pub fn with_uploaders(
        cfg: Config,
        display: Arc<dyn StatusSink>,
        clock: Arc<ClockGate>,
        uploaders: Vec<Arc<dyn Uploader>>,
        hold: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            required: cfg.getlist("upload", "required").into_iter().collect(),
            local_dir: PathBuf::from(cfg.local_dir()),
            retries: cfg.retries(),
            max_attempts: cfg.max_attempts(),
            cfg,
            display,
            uploaders,
            clock,
            queue: Mutex::new(Vec::new()),
            inflight: Mutex::new(HashSet::new()),
            active: AtomicBool::new(false),
            hold,
        })
    }

    pub fn start(self: &Arc<Self>) {
        let worker = Arc::clone(self);
        thread::spawn(move || worker.run_loop());
        let scanner = Arc::clone(self);
        thread::spawn(move || loop {
            thread::sleep(Duration::from_secs(RESCAN_SECONDS));
            scanner.scan_pending();
        });
        self.scan_pending();
    }

    pub fn enqueue(&self, archive_dir: PathBuf) {
        let mut inflight = self.inflight.lock().unwrap();
        if !inflight.insert(archive_dir.clone()) {
            return;
        }
        drop(inflight);
        self.queue.lock().unwrap().push(archive_dir.clone());
        log::info!("queued for upload: {}", archive_dir.display());
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::SeqCst) || !self.queue.lock().unwrap().is_empty()
    }

    pub fn uploader_names(&self) -> Vec<String> {
        self.uploaders
            .iter()
            .map(|uploader| uploader.name().to_string())
            .collect()
    }

    pub fn scan_pending(&self) {
        if self.uploaders.is_empty() {
            log::error!("no uploaders configured (add WiGLE or wdgowars API keys)");
            return;
        }
        let names = self.uploader_names();
        let Ok(devices) = fs::read_dir(&self.local_dir) else {
            return;
        };
        for device in devices.flatten() {
            let Ok(runs) = fs::read_dir(device.path()) else {
                continue;
            };
            for run in runs.flatten() {
                let path = run.path();
                if let Some(meta) = load_meta(&path) {
                    if run_is_pending(&meta, Some(&names), self.max_attempts) {
                        self.enqueue(path);
                    }
                }
            }
        }
    }

    /// Process one queued directory on the caller thread. Used by tests.
    pub fn process_one(&self, archive_dir: &Path) {
        self.process(archive_dir);
    }

    fn run_loop(&self) {
        loop {
            let next = {
                let mut queue = self.queue.lock().unwrap();
                if queue.is_empty() {
                    None
                } else {
                    Some(queue.remove(0))
                }
            };
            let Some(archive_dir) = next else {
                thread::sleep(Duration::from_millis(200));
                continue;
            };
            self.active.store(true, Ordering::SeqCst);
            self.process(&archive_dir);
            self.inflight.lock().unwrap().remove(&archive_dir);
            self.active.store(false, Ordering::SeqCst);
        }
    }

    fn process(&self, archive_dir: &Path) {
        let Some(mut meta) = load_meta(archive_dir) else {
            log::error!("no meta.json in {}", archive_dir.display());
            return;
        };
        let names = self.uploader_names();
        if !run_is_pending(&meta, Some(&names), self.max_attempts) {
            return;
        }
        if self.uploaders.is_empty() {
            self.display.set_result("error", &[]);
            thread::sleep(self.hold);
            self.display.set_state("idle", None);
            return;
        }
        if !self.clock.allow_upload() {
            self.display.set_result("error", &[]);
            thread::sleep(self.hold);
            self.display.set_state("idle", None);
            return;
        }

        if !parts_ready(archive_dir, &meta) {
            let sources = source_paths(archive_dir);
            if sources.is_empty() {
                log::error!("no source files in {}", archive_dir.display());
                return;
            }
            self.display.set_state("merging", None);
            let device = meta.get("device").and_then(Value::as_str).unwrap_or("run");
            let stamp = meta.get("stamp").and_then(Value::as_str).unwrap_or("run");
            let base = format!("wardrive_{device}_{stamp}");
            let max_bytes = (self.cfg.getint("upload", "max_upload_mb").max(1) as u64) * 1024 * 1024;
            match merge_split(
                &sources,
                archive_dir,
                &base,
                max_bytes,
                &self.cfg.get("merge", "dedup"),
                self.cfg.getbool("upload", "gzip"),
                self.cfg.gzip_level(),
            ) {
                Ok((parts, stats)) => {
                    meta["parts"] = json!(parts
                        .iter()
                        .filter_map(|path| path.file_name().map(|n| n.to_string_lossy().into_owned()))
                        .collect::<Vec<_>>());
                    meta["stats"] = json!({
                        "source_version": stats.source_version,
                        "out_version": stats.out_version,
                        "device": stats.device,
                        "input_files": stats.input_files,
                        "dedup_mode": stats.dedup_mode,
                        "total_rows": stats.total_rows,
                        "kept_rows": stats.kept_rows,
                        "duplicates_removed": stats.duplicates_removed,
                        "bytes": stats.bytes,
                        "num_parts": stats.num_parts,
                        "gzip": stats.gzip,
                        "max_part_bytes": stats.max_part_bytes,
                        "oversize": stats.oversize,
                    });
                    let _ = update_meta(archive_dir, &meta);
                }
                Err(err) => {
                    log::error!("merge failed: {err}");
                    self.display.set_result("error", &[]);
                    return;
                }
            }
        }

        let parts: Vec<String> = meta
            .get("parts")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let status = meta
            .get("uploads")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut per = meta
            .get("uploader_attempts")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for uploader in &self.uploaders {
            if !per.contains_key(uploader.name()) && uploader_seen(&meta, uploader.name()) {
                per.insert(
                    uploader.name().to_string(),
                    json!(uploader_attempt_count(&meta, uploader.name())),
                );
            }
        }

        let mut to_try = Vec::new();
        for uploader in &self.uploaders {
            let mut probe = meta.clone();
            probe["parts"] = json!(parts);
            probe["uploads"] = Value::Object(status.clone());
            if uploader_succeeded(&probe, uploader.name()) {
                continue;
            }
            let used = per
                .get(uploader.name())
                .and_then(Value::as_i64)
                .unwrap_or(0);
            if used >= self.max_attempts {
                log::info!(
                    "{} exhausted attempts for {}",
                    uploader.name(),
                    archive_dir.display()
                );
                continue;
            }
            per.insert(uploader.name().to_string(), json!(used + 1));
            to_try.push(Arc::clone(uploader));
        }
        meta["uploader_attempts"] = Value::Object(per.clone());
        let busiest = per
            .values()
            .filter_map(Value::as_i64)
            .max()
            .unwrap_or(0)
            .max(meta.get("attempts").and_then(Value::as_i64).unwrap_or(0));
        meta["attempts"] = json!(busiest);

        let skipped = skipped_uploader_names(&self.cfg);
        if !skipped.is_empty() {
            log::info!(
                "unconfigured uploader(s) skipped: {} - will backfill automatically once keys are added",
                skipped.join(", ")
            );
        }

        self.display.set_state("uploading", Some(0.0));
        let status_lock = Mutex::new(status);
        let meta_lock = Mutex::new(meta.clone());
        thread::scope(|scope| {
            for uploader in &to_try {
                let status_lock = &status_lock;
                let meta_lock = &meta_lock;
                let parts = &parts;
                scope.spawn(move || {
                    for part in parts {
                        let already = status_lock
                            .lock()
                            .unwrap()
                            .get(part)
                            .and_then(|entry| entry.get(uploader.name()))
                            .and_then(|entry| entry.get("ok"))
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        if !already {
                            let result = upload_with_retry(
                                uploader.as_ref(),
                                &archive_dir.join(part),
                                self.retries,
                            );
                            let mut status = status_lock.lock().unwrap();
                            let slot = status
                                .entry(part.clone())
                                .or_insert_with(|| json!({}));
                            if let Some(obj) = slot.as_object_mut() {
                                obj.insert(uploader.name().to_string(), result.as_json());
                            }
                            let mut meta = meta_lock.lock().unwrap();
                            meta["uploads"] = Value::Object(status.clone());
                            let _ = update_meta(archive_dir, &meta);
                        }
                    }
                });
            }
        });

        let status = status_lock.into_inner().unwrap();
        meta = meta_lock.into_inner().unwrap();
        meta["uploads"] = Value::Object(status.clone());
        meta["uploader_attempts"] = Value::Object(per.clone());

        let ok_names: HashSet<String> = self
            .uploaders
            .iter()
            .filter(|uploader| {
                parts.iter().all(|part| {
                    status
                        .get(part)
                        .and_then(|entry| entry.get(uploader.name()))
                        .and_then(|entry| entry.get("ok"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                })
            })
            .map(|uploader| uploader.name().to_string())
            .collect();
        let configured: HashSet<String> = names.iter().cloned().collect();
        let active_required: HashSet<String> = self
            .required
            .intersection(&configured)
            .cloned()
            .collect();
        let required_ok = if active_required.is_empty() {
            !ok_names.is_empty()
        } else {
            active_required.is_subset(&ok_names)
        };
        let still_open = self.uploaders.iter().any(|uploader| {
            !ok_names.contains(uploader.name())
                && per
                    .get(uploader.name())
                    .and_then(Value::as_i64)
                    .unwrap_or(0)
                    < self.max_attempts
        });
        meta["upload_complete"] = json!(!still_open);
        let _ = update_meta(archive_dir, &meta);

        let marks: Vec<(String, bool)> = self
            .uploaders
            .iter()
            .map(|uploader| (uploader.name().to_string(), ok_names.contains(uploader.name())))
            .collect();
        if required_ok {
            self.display.set_result("success", &marks);
        } else {
            self.display.set_result("error", &marks);
        }
        thread::sleep(self.hold);
        self.display.set_message(&build_message(&self.cfg));
        self.display.set_state("idle", None);
        let _ = configured_uploader_names(&self.cfg);
    }
}

fn parts_ready(archive_dir: &Path, meta: &Value) -> bool {
    let Some(parts) = meta.get("parts").and_then(Value::as_array) else {
        return false;
    };
    !parts.is_empty()
        && parts.iter().all(|part| {
            part.as_str()
                .map(|name| archive_dir.join(name).is_file())
                .unwrap_or(false)
        })
}
