//! Finish or safely retry a card stage interrupted by power loss.

use crate::archive::{
    archive_on_card, checksum_map, checksums_match, copy_source, has_checksums, load_meta,
    update_meta, SourceChecksum,
};
use crate::discover::discover;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoverAction {
    None,
    Queued(PathBuf),
    Archived(PathBuf),
    Incomplete(PathBuf),
}

pub fn recover_archives(
    local_dir: &Path,
    card_root: Option<&Path>,
    exclude_dirs: &[String],
    oncard_folder: &str,
) -> Vec<RecoverAction> {
    let mut actions = Vec::new();
    let Ok(devices) = fs::read_dir(local_dir) else {
        return actions;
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
            let rpath = run.path();
            if rpath.is_dir() {
                actions.push(recover_one(&rpath, card_root, exclude_dirs, oncard_folder));
            }
        }
    }
    actions
}

pub fn recover_one(
    archive_dir: &Path,
    card_root: Option<&Path>,
    exclude_dirs: &[String],
    oncard_folder: &str,
) -> RecoverAction {
    let Some(mut meta) = load_meta(archive_dir) else {
        return RecoverAction::None;
    };
    if meta.get("dry_run").and_then(Value::as_bool).unwrap_or(false)
        && meta.get("card_stage").is_none()
    {
        return RecoverAction::None;
    }
    let stage = meta
        .get("card_stage")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if stage.is_empty() {
        return RecoverAction::None;
    }
    let complete = if has_checksums(&meta) {
        checksums_match(archive_dir, &meta)
    } else {
        false
    };

    if stage == "copying" || (has_checksums(&meta) && !complete && stage != "released") {
        if let Some(card) = card_root {
            if recopy_from_card(archive_dir, &mut meta, card, exclude_dirs).is_ok()
                && checksums_match(archive_dir, &meta)
            {
                return finish_copied(archive_dir, &mut meta, Some(card), exclude_dirs, oncard_folder);
            }
        }
        meta["card_stage"] = json!("incomplete");
        meta["upload_complete"] = json!(false);
        let _ = update_meta(archive_dir, &meta);
        log::error!(
            "copy was truncated for {}; partial files kept, not uploading",
            archive_dir.display()
        );
        return RecoverAction::Incomplete(archive_dir.to_path_buf());
    }

    if stage == "copied" && complete {
        return finish_copied(archive_dir, &mut meta, card_root, exclude_dirs, oncard_folder);
    }

    if (stage == "archived" || stage == "released") && (complete || !has_checksums(&meta)) {
        if stage == "archived" {
            meta["card_stage"] = json!("released");
            let _ = update_meta(archive_dir, &meta);
        }
        if meta.get("dry_run").and_then(Value::as_bool).unwrap_or(false) {
            return RecoverAction::None;
        }
        return RecoverAction::Queued(archive_dir.to_path_buf());
    }

    RecoverAction::None
}

fn finish_copied(
    archive_dir: &Path,
    meta: &mut Value,
    card_root: Option<&Path>,
    exclude_dirs: &[String],
    oncard_folder: &str,
) -> RecoverAction {
    let stamp = meta
        .get("stamp")
        .and_then(Value::as_str)
        .unwrap_or("run")
        .to_string();
    if let Some(card) = card_root {
        let originals = originals_still_on_card(card, meta, exclude_dirs);
        if !originals.is_empty() {
            if let Err(err) = archive_on_card(&originals, card, oncard_folder, &stamp) {
                log::error!("could not finish on-card archive: {err}");
                return RecoverAction::Incomplete(archive_dir.to_path_buf());
            }
        }
        meta["card_stage"] = json!("archived");
        let _ = update_meta(archive_dir, meta);
        if meta.get("dry_run").and_then(Value::as_bool).unwrap_or(false) {
            return RecoverAction::Archived(archive_dir.to_path_buf());
        }
        return RecoverAction::Queued(archive_dir.to_path_buf());
    }
    log::info!(
        "local copies for {} are complete; on-card archive waits until the card returns",
        archive_dir.display()
    );
    if meta.get("dry_run").and_then(Value::as_bool).unwrap_or(false) {
        return RecoverAction::None;
    }
    RecoverAction::Queued(archive_dir.to_path_buf())
}

fn recopy_from_card(
    archive_dir: &Path,
    meta: &mut Value,
    card: &Path,
    exclude_dirs: &[String],
) -> Result<(), String> {
    let wanted: Vec<String> = meta
        .get("sources")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let found = discover(card, exclude_dirs);
    let mut records = Vec::new();
    for name in &wanted {
        let Some(src) = found.iter().find(|path| {
            path.file_name()
                .map(|file| file == name.as_str())
                .unwrap_or(false)
        }) else {
            return Err(format!("original {name} is not on the card"));
        };
        let dest = archive_dir.join("sources").join(name);
        let sum = copy_source(src, &dest)?;
        records.push((name.clone(), sum));
    }
    meta["source_checksums"] = checksum_map(&records);
    meta["card_stage"] = json!("copied");
    update_meta(archive_dir, meta)
}

fn originals_still_on_card(card: &Path, meta: &Value, exclude_dirs: &[String]) -> Vec<PathBuf> {
    let wanted: Vec<String> = meta
        .get("sources")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    discover(card, exclude_dirs)
        .into_iter()
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .map(|name| wanted.iter().any(|want| want == name))
                .unwrap_or(false)
        })
        .collect()
}

pub fn matching_run(local_dir: &Path, sources: &[PathBuf]) -> Option<PathBuf> {
    let mut sums = Vec::new();
    for src in sources {
        let name = src.file_name()?.to_str()?.to_string();
        let sum = crate::archive::sha256_file(src).ok()?;
        sums.push((name, sum));
    }
    let devices = fs::read_dir(local_dir).ok()?;
    for device in devices.flatten() {
        let runs = fs::read_dir(device.path()).ok()?;
        for run in runs.flatten() {
            let meta = load_meta(&run.path())?;
            if !has_checksums(&meta) || !checksums_match(&run.path(), &meta) {
                continue;
            }
            let records = meta.get("source_checksums")?.as_object()?;
            let matched = sums.iter().all(|(name, sum)| {
                records.get(name).is_some_and(|record| {
                    record.get("sha256").and_then(Value::as_str) == Some(sum.sha256.as_str())
                        && record.get("size").and_then(Value::as_u64) == Some(sum.size)
                })
            }) && records.len() == sums.len();
            if matched {
                return Some(run.path());
            }
        }
    }
    None
}

pub fn record_checksum(name: String, sum: SourceChecksum) -> (String, SourceChecksum) {
    (name, sum)
}
