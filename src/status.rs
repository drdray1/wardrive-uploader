//! `wardrive-uploader status` — pending runs, last result, credential state.

use crate::archive::load_meta;
use crate::config::Config;
use crate::pending::{configured_uploader_names, credential_label, run_is_pending, uploader_succeeded};
use crate::stats::local_stats;
use serde_json::Value;
use std::fs;
use std::path::Path;

pub fn render_status(cfg: &Config) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "WiGLE: {}  wdgowars: {}\n",
        credential_label(cfg, "wigle"),
        credential_label(cfg, "wdgowars")
    ));
    let local_dir = cfg.local_dir();
    let local = Path::new(&local_dir);
    let stats = local_stats(local, Some(cfg));
    out.push_str(&format!(
        "Archive NETS {}  RUNS {}  LAST {}  PENDING {}\n",
        stats.nets, stats.runs, stats.last, stats.pending
    ));

    let names = configured_uploader_names(cfg);
    let pending = pending_runs(local, cfg);
    if pending.is_empty() {
        out.push_str("Pending runs: none\n");
    } else {
        out.push_str("Pending runs:\n");
        for run in &pending {
            out.push_str(&format!(
                "  {} {} needs {}\n",
                run.device,
                run.stamp,
                run.needs.join(",")
            ));
        }
    }

    match last_result(local, &names) {
        Some(line) => out.push_str(&format!("Last result: {line}\n")),
        None => out.push_str("Last result: none\n"),
    }
    out
}

struct PendingLine {
    device: String,
    stamp: String,
    needs: Vec<String>,
}

fn pending_runs(local: &Path, cfg: &Config) -> Vec<PendingLine> {
    let names = configured_uploader_names(cfg);
    let mut found = Vec::new();
    let Ok(devices) = fs::read_dir(local) else {
        return found;
    };
    for device in devices.flatten() {
        let Ok(runs) = fs::read_dir(device.path()) else {
            continue;
        };
        for run in runs.flatten() {
            let Some(meta) = load_meta(&run.path()) else {
                continue;
            };
            if !run_is_pending(&meta, Some(&names), cfg.max_attempts()) {
                continue;
            }
            let needs: Vec<String> = names
                .iter()
                .filter(|name| !uploader_succeeded(&meta, name))
                .cloned()
                .collect();
            found.push(PendingLine {
                device: meta
                    .get("device")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_string(),
                stamp: meta
                    .get("stamp")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                needs,
            });
        }
    }
    found.sort_by(|a, b| a.stamp.cmp(&b.stamp));
    found
}

fn last_result(local: &Path, names: &[String]) -> Option<String> {
    let mut best: Option<(String, String)> = None;
    let devices = fs::read_dir(local).ok()?;
    for device in devices.flatten() {
        let Ok(runs) = fs::read_dir(device.path()) else {
            continue;
        };
        for run in runs.flatten() {
            let Some(meta) = load_meta(&run.path()) else {
                continue;
            };
            if meta.get("dry_run").and_then(Value::as_bool).unwrap_or(false) {
                continue;
            }
            let stamp = meta
                .get("stamp")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if stamp.is_empty() {
                continue;
            }
            let device_name = meta
                .get("device")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let marks: Vec<String> = names
                .iter()
                .map(|name| {
                    let state = if uploader_succeeded(&meta, name) {
                        "ok"
                    } else if meta.get("uploads").and_then(Value::as_object).is_some() {
                        "fail"
                    } else {
                        "pending"
                    };
                    format!("{name} {state}")
                })
                .collect();
            let line = format!("{device_name} {stamp} {}", marks.join(" "));
            if best.as_ref().map(|(s, _)| stamp > *s).unwrap_or(true) {
                best = Some((stamp, line));
            }
        }
    }
    best.map(|(_, line)| line)
}

pub fn status_contains_secret(text: &str, cfg: &Config) -> bool {
    for secret in [
        cfg.get("wigle", "api_name"),
        cfg.get("wigle", "api_token"),
        cfg.get("wdgowars", "api_key"),
    ] {
        if !secret.is_empty() && text.contains(&secret) {
            return true;
        }
    }
    false
}
