//! Find WiGLE CSV logs on a mounted card.

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

pub const WIGLE_SIGNATURE: &str = "WigleWifi-";

const SYSTEM_DIRS: &[&str] = &[
    "system volume information",
    ".spotlight-v100",
    ".fseventsd",
    ".trashes",
    ".trash-1000",
    ".documentrevisions-v100",
    ".temporaryitems",
];

const WIGLE_EXTS: &[&str] = &[".csv", ".wiglecsv", ".log"];

pub fn is_wigle_csv(path: &Path) -> bool {
    first_line(path)
        .map(|line| line.starts_with(WIGLE_SIGNATURE))
        .unwrap_or(false)
}

pub fn detect_version(path: &Path) -> Option<String> {
    let first = first_line(path)?;
    let first = first.trim();
    if !first.starts_with(WIGLE_SIGNATURE) {
        return None;
    }
    let token = first.split(',').next().unwrap_or("");
    let version = token.strip_prefix(WIGLE_SIGNATURE).unwrap_or("");
    if version.is_empty() {
        None
    } else {
        Some(version.to_string())
    }
}

pub fn device_for_version(version: Option<&str>) -> &'static str {
    match version {
        Some("1.4") => "marauder",
        Some("1.6") => "piglet",
        _ => "unknown",
    }
}

pub fn discover(mountpoint: &Path, exclude_dirs: &[String]) -> Vec<PathBuf> {
    let mut exclude: Vec<String> = exclude_dirs.iter().map(|d| d.to_ascii_lowercase()).collect();
    exclude.extend(SYSTEM_DIRS.iter().map(|d| d.to_string()));
    let mut found = Vec::new();
    walk(mountpoint, &exclude, &mut found);
    found.sort();
    found
}

fn walk(dir: &Path, exclude: &[String], found: &mut Vec<PathBuf>) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if path.is_dir() {
            if exclude.iter().any(|skip| skip == &name.to_ascii_lowercase()) {
                continue;
            }
            walk(&path, exclude, found);
            continue;
        }
        if name.starts_with("._") {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        if !WIGLE_EXTS.iter().any(|ext| lower.ends_with(ext)) {
            continue;
        }
        if is_wigle_csv(&path) {
            found.push(path);
        }
    }
}

fn first_line(path: &Path) -> Option<String> {
    let file = fs::File::open(path).ok()?;
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    Some(line)
}
