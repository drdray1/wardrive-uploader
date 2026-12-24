//! Local archive, on-card rename, atomic meta.json, checksums, and retention.

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug, Clone)]
pub struct SourceChecksum {
    pub size: u64,
    pub sha256: String,
}

pub fn utc_stamp() -> String {
    let secs = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = secs / 86_400;
    let tod = secs % 86_400;
    let (year, month, day) = civil_from_days(days as i64);
    format!(
        "{year:04}{month:02}{day:02}-{:02}{:02}{:02}",
        tod / 3600,
        (tod % 3600) / 60,
        tod % 60
    )
}

fn civil_from_days(days: i64) -> (i32, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year as i32, m as u32, d as u32)
}

pub fn load_meta(archive_dir: &Path) -> Option<Value> {
    let path = archive_dir.join("meta.json");
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn update_meta(archive_dir: &Path, meta: &Value) -> Result<(), String> {
    fs::create_dir_all(archive_dir).map_err(|err| err.to_string())?;
    let path = archive_dir.join("meta.json");
    let tmp = archive_dir.join("meta.json.tmp");
    let body = serde_json::to_string_pretty(meta).map_err(|err| err.to_string())?;
    {
        let mut file = File::create(&tmp).map_err(|err| err.to_string())?;
        file.write_all(body.as_bytes()).map_err(|err| err.to_string())?;
        file.write_all(b"\n").map_err(|err| err.to_string())?;
        file.sync_all().map_err(|err| err.to_string())?;
    }
    fs::rename(&tmp, &path).map_err(|err| err.to_string())?;
    Ok(())
}

pub fn sha256_file(path: &Path) -> Result<SourceChecksum, String> {
    let mut file = File::open(path).map_err(|err| err.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let n = file.read(&mut buf).map_err(|err| err.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        size += n as u64;
    }
    Ok(SourceChecksum {
        size,
        sha256: format!("{:x}", hasher.finalize()),
    })
}

pub fn copy_source(src: &Path, dest: &Path) -> Result<SourceChecksum, String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let mut input = File::open(src).map_err(|err| err.to_string())?;
    let mut output = File::create(dest).map_err(|err| err.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let n = input.read(&mut buf).map_err(|err| err.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        output.write_all(&buf[..n]).map_err(|err| err.to_string())?;
        size += n as u64;
    }
    output.sync_all().map_err(|err| err.to_string())?;
    Ok(SourceChecksum {
        size,
        sha256: format!("{:x}", hasher.finalize()),
    })
}

pub fn checksums_match(archive_dir: &Path, meta: &Value) -> bool {
    let Some(records) = meta.get("source_checksums").and_then(Value::as_object) else {
        return legacy_sources_present(archive_dir, meta);
    };
    if records.is_empty() {
        return false;
    }
    for (name, record) in records {
        let path = archive_dir.join("sources").join(name);
        let Ok(actual) = sha256_file(&path) else {
            return false;
        };
        let size = record.get("size").and_then(Value::as_u64).unwrap_or(0);
        let sha = record.get("sha256").and_then(Value::as_str).unwrap_or("");
        if actual.size != size || actual.sha256 != sha || actual.size == 0 {
            return false;
        }
    }
    true
}

pub fn has_checksums(meta: &Value) -> bool {
    meta.get("source_checksums")
        .and_then(Value::as_object)
        .map(|map| !map.is_empty())
        .unwrap_or(false)
}

fn legacy_sources_present(archive_dir: &Path, meta: &Value) -> bool {
    let Some(sources) = meta.get("sources").and_then(Value::as_array) else {
        return false;
    };
    if sources.is_empty() {
        return false;
    }
    sources.iter().all(|name| {
        let Some(name) = name.as_str() else {
            return false;
        };
        fs::metadata(archive_dir.join("sources").join(name))
            .map(|m| m.len() > 0)
            .unwrap_or(false)
    })
}

pub fn archive_on_card(
    files: &[PathBuf],
    mountpoint: &Path,
    folder: &str,
    stamp: &str,
) -> Result<PathBuf, String> {
    let dest = mountpoint.join(folder).join(stamp);
    fs::create_dir_all(&dest).map_err(|err| err.to_string())?;
    for src in files {
        let name = src
            .file_name()
            .ok_or_else(|| format!("bad source path {}", src.display()))?;
        fs::rename(src, dest.join(name)).map_err(|err| {
            format!("failed to move {} -> {}: {err}", src.display(), dest.display())
        })?;
    }
    log::info!("archived {} files on card -> {}", files.len(), dest.display());
    Ok(dest)
}

pub fn prune_local_archive(local_dir: &Path, keep_runs: i64, max_mb: i64) {
    if !local_dir.is_dir() {
        return;
    }
    let mut runs = Vec::new();
    let Ok(devices) = fs::read_dir(local_dir) else {
        return;
    };
    for device in devices.flatten() {
        let dpath = device.path();
        if !dpath.is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dpath) else {
            continue;
        };
        for run in entries.flatten() {
            let rpath = run.path();
            if rpath.is_dir() {
                let mtime = fs::metadata(&rpath)
                    .and_then(|m| m.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                runs.push((mtime, rpath));
            }
        }
    }
    runs.sort_by_key(|(mtime, _)| *mtime);
    while keep_runs > 0 && runs.len() as i64 > keep_runs {
        let (_, victim) = runs.remove(0);
        log::info!("retention: removing old archive {}", victim.display());
        let _ = fs::remove_dir_all(victim);
    }
    if max_mb > 0 {
        let mut total: u64 = runs.iter().map(|(_, path)| dir_size(path)).sum();
        let max_bytes = (max_mb as u64) * 1024 * 1024;
        while !runs.is_empty() && total > max_bytes {
            let (_, victim) = runs.remove(0);
            total = total.saturating_sub(dir_size(&victim));
            log::info!("retention: removing old archive {}", victim.display());
            let _ = fs::remove_dir_all(victim);
        }
    }
}

fn dir_size(path: &Path) -> u64 {
    let mut total = 0;
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            total += dir_size(&path);
        } else if let Ok(meta) = fs::metadata(&path) {
            total += meta.len();
        }
    }
    total
}

pub fn checksum_map(records: &[(String, SourceChecksum)]) -> Value {
    let mut map = Map::new();
    for (name, sum) in records {
        map.insert(
            name.clone(),
            json!({"size": sum.size, "sha256": sum.sha256}),
        );
    }
    Value::Object(map)
}

pub fn source_paths(archive_dir: &Path) -> Vec<PathBuf> {
    let dir = archive_dir.join("sources");
    let mut paths = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                paths.push(path);
            }
        }
    }
    paths.sort();
    paths
}
