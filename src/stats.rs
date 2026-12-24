//! Local archive stats for the idle ticker. No network calls.

use crate::archive::load_meta;
use crate::config::Config;
use crate::pending::{configured_uploader_names, run_is_pending};
use serde_json::Value;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Default)]
pub struct LocalStats {
    pub runs: u64,
    pub nets: u64,
    pub last: u64,
    pub pending: u64,
}

pub fn local_stats(local_dir: &Path, cfg: Option<&Config>) -> LocalStats {
    let mut stats = LocalStats::default();
    let mut last_stamp = String::new();
    let names = cfg.map(configured_uploader_names);
    let max_attempts = cfg.map(|c| c.max_attempts()).unwrap_or(10);
    let Ok(devices) = fs::read_dir(local_dir) else {
        return stats;
    };
    for device in devices.flatten() {
        let dpath = device.path();
        if !dpath.is_dir() {
            continue;
        }
        let Ok(runs) = fs::read_dir(&dpath) else {
            continue;
        };
        for run in runs.flatten() {
            let Some(meta) = load_meta(&run.path()) else {
                continue;
            };
            stats.runs += 1;
            let kept = meta
                .get("stats")
                .and_then(|s| s.get("kept_rows"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            stats.nets += kept;
            let name_slice = names.as_deref();
            if run_is_pending(&meta, name_slice, max_attempts) {
                stats.pending += 1;
            }
            let stamp = meta
                .get("stamp")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if stamp >= last_stamp {
                last_stamp = stamp;
                stats.last = kept;
            }
        }
    }
    stats
}

pub fn build_message(cfg: &Config) -> String {
    let stats = local_stats(Path::new(&cfg.local_dir()), Some(cfg));
    if stats.runs == 0 {
        return "NO DATA YET".into();
    }
    let mut parts = vec![
        format!("NETS {}", stats.nets),
        format!("RUNS {}", stats.runs),
        format!("LAST {}", stats.last),
    ];
    if stats.pending > 0 {
        parts.push(format!("PENDING {}", stats.pending));
    }
    let msg = parts.join("   ");
    log::info!("stats ticker: {msg}");
    msg
}
