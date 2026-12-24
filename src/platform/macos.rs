//! macOS disk discovery, mount, eject, and safe-to-remove notice.

use crate::devices::{parse_diskutil_plist, Partition};
use std::path::Path;
use std::process::Command;

pub fn list_volumes() -> Vec<Partition> {
    let output = Command::new("diskutil")
        .args(["list", "-plist"])
        .output();
    let Ok(output) = output else {
        return Vec::new();
    };
    let xml = String::from_utf8_lossy(&output.stdout);
    // `diskutil list -plist` does not include mount points. Enrich from `diskutil info`.
    let mut parts = Vec::new();
    for ident in device_identifiers(&xml) {
        if let Some(part) = info_partition(&ident) {
            parts.push(part);
        }
    }
    if parts.is_empty() {
        parts = parse_diskutil_plist(&xml);
    }
    parts
}

fn device_identifiers(xml: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for chunk in xml.split("<key>DeviceIdentifier</key>").skip(1) {
        if let Some(start) = chunk.find("<string>") {
            let rest = &chunk[start + 8..];
            if let Some(end) = rest.find("</string>") {
                ids.push(rest[..end].to_string());
            }
        }
    }
    ids
}

fn info_partition(ident: &str) -> Option<Partition> {
    let output = Command::new("diskutil")
        .args(["info", "-plist", ident])
        .output()
        .ok()?;
    let xml = String::from_utf8_lossy(&output.stdout);
    let wrapped = format!("<dict>{xml}</dict>");
    parse_diskutil_plist(&wrapped).into_iter().next()
}

pub fn mount_device(devnode: &str) -> Result<(std::path::PathBuf, bool), String> {
    let ident = devnode.trim_start_matches("/dev/");
    let output = Command::new("diskutil")
        .args(["mount", ident])
        .output()
        .map_err(|err| err.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    let text = String::from_utf8_lossy(&output.stdout);
    if let Some(path) = text.split("mounted at").nth(1) {
        return Ok((std::path::PathBuf::from(path.trim()), true));
    }
    Err(format!("diskutil mount did not report a mount point for {devnode}"))
}

pub fn release(mountpoint: &Path, devnode: Option<&str>, eject: bool) -> bool {
    let target = devnode.unwrap_or_else(|| mountpoint.to_str().unwrap_or(""));
    let unmounted = Command::new("diskutil")
        .args(["unmount", target])
        .status()
        .map(|status| status.success())
        .unwrap_or(false);
    if !eject {
        return unmounted;
    }
    let ejected = Command::new("diskutil")
        .args(["eject", target])
        .status()
        .map(|status| status.success())
        .unwrap_or(false);
    ejected
}

pub fn announce_safe_to_remove(ok: bool) {
    if ok {
        log::info!("SAFE TO REMOVE card");
        let _ = Command::new("osascript")
            .args([
                "-e",
                "display notification \"Safe to remove card\" with title \"Wardrive Uploader\"",
            ])
            .status();
    } else {
        log::warn!("card is not safe to remove yet");
    }
}

pub fn safe_remove_message(ejected: bool) -> &'static str {
    if ejected {
        "SAFE TO REMOVE card"
    } else {
        "card is not safe to remove yet"
    }
}
