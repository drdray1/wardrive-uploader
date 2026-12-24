//! USB and removable volume discovery.

use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone)]
pub struct Partition {
    pub name: String,
    pub path: String,
    pub size_bytes: u64,
    pub label: String,
    pub fstype: String,
    pub mountpoint: String,
    pub tran: String,
    pub removable: bool,
    pub hotplug: bool,
}

impl Partition {
    pub fn mounted(&self) -> bool {
        !self.mountpoint.is_empty()
    }

    pub fn size_human(&self) -> String {
        format_size(self.size_bytes)
    }

    pub fn summary(&self) -> String {
        let label = if self.label.is_empty() {
            "(no label)"
        } else {
            &self.label
        };
        let mount = if self.mounted() {
            self.mountpoint.as_str()
        } else {
            "(unmounted)"
        };
        let fs = if self.fstype.is_empty() {
            "?"
        } else {
            &self.fstype
        };
        format!(
            "{}  {label}  {}  {fs}  {mount}",
            self.path,
            self.size_human()
        )
    }
}

pub fn format_size(n: u64) -> String {
    let mut value = n as f64;
    for unit in ["B", "K", "M", "G", "T"] {
        if value < 1024.0 || unit == "T" {
            if unit == "B" {
                return format!("{value:.0}{unit}");
            }
            return format!("{value:.1}{unit}");
        }
        value /= 1024.0;
    }
    format!("{value:.1}T")
}

pub fn parse_lsblk(data: &Value) -> Vec<Partition> {
    let devices = data
        .get("blockdevices")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut parts = walk_lsblk(&devices, "", false, false);
    parts.sort_by(|a, b| (!a.mounted(), &a.path).cmp(&(!b.mounted(), &b.path)));
    parts
}

fn walk_lsblk(nodes: &[Value], parent_tran: &str, parent_rm: bool, parent_hotplug: bool) -> Vec<Partition> {
    let mut found = Vec::new();
    for node in nodes {
        let tran = node
            .get("tran")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(parent_tran)
            .to_string();
        let removable = truthy(node.get("rm")) || parent_rm;
        let hotplug = truthy(node.get("hotplug")) || parent_hotplug;
        let children = node
            .get("children")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if !children.is_empty() {
            found.extend(walk_lsblk(&children, &tran, removable, hotplug));
        }
        let kind = node.get("type").and_then(Value::as_str).unwrap_or("");
        let fstype = node.get("fstype").and_then(Value::as_str).unwrap_or("");
        let mut is_volume = !fstype.is_empty() && matches!(kind, "part" | "disk" | "rom" | "");
        if !children.is_empty() && kind == "disk" {
            is_volume = false;
        }
        if !is_volume {
            continue;
        }
        let name = node
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let path = node
            .get("path")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("/dev/{name}"));
        let part = Partition {
            name,
            path,
            size_bytes: node_size(node.get("size")),
            label: node
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            fstype: fstype.to_string(),
            mountpoint: first_mount(node),
            tran,
            removable,
            hotplug,
        };
        if is_candidate(&part) {
            found.push(part);
        }
    }
    found
}

fn node_size(value: Option<&Value>) -> u64 {
    match value {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
        Some(Value::String(s)) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

fn first_mount(node: &Value) -> String {
    if let Some(mp) = node.get("mountpoint").and_then(Value::as_str) {
        if !mp.is_empty() {
            return mp.to_string();
        }
    }
    if let Some(list) = node.get("mountpoints").and_then(Value::as_array) {
        for item in list {
            if let Some(mp) = item.as_str() {
                if !mp.is_empty() {
                    return mp.to_string();
                }
            }
        }
    }
    String::new()
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(v)) => *v,
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        Some(Value::String(s)) => matches!(s.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"),
        _ => false,
    }
}

fn is_system_mount(mountpoint: &str) -> bool {
    matches!(
        mountpoint,
        "/" | "/boot" | "/boot/firmware" | "/usr" | "/var" | "/home"
    ) || mountpoint.starts_with("/boot/")
}

pub fn is_candidate(part: &Partition) -> bool {
    if part.fstype.is_empty() || is_system_mount(&part.mountpoint) {
        return false;
    }
    if part.path.starts_with("/dev/loop") || part.path.starts_with("/dev/ram") {
        return false;
    }
    if part.mountpoint.starts_with("/media/") || part.mountpoint.starts_with("/run/media/") {
        return true;
    }
    if part.tran == "usb" {
        return true;
    }
    if part.hotplug || part.removable {
        if matches!(part.tran.as_str(), "nvme" | "sata" | "ata" | "virtio" | "mmc") {
            return part.mountpoint.starts_with("/media/")
                || part.mountpoint.starts_with("/run/media/");
        }
        return true;
    }
    false
}

pub fn list_usb_partitions() -> Vec<Partition> {
    #[cfg(target_os = "macos")]
    {
        return crate::platform::macos::list_volumes();
    }
    #[cfg(not(target_os = "macos"))]
    {
        if let Some(raw) = run_lsblk() {
            if let Ok(data) = serde_json::from_str::<Value>(&raw) {
                let mut parts = parse_lsblk(&data);
                for part in &mut parts {
                    if let Some(live) = find_mountpoint(&part.path) {
                        part.mountpoint = live;
                    }
                }
                return parts;
            }
        }
        sysfs_fallback()
    }
}

fn run_lsblk() -> Option<String> {
    let output = Command::new("lsblk")
        .args([
            "-J",
            "-b",
            "-o",
            "NAME,PATH,SIZE,LABEL,FSTYPE,MOUNTPOINT,RM,TRAN,TYPE,HOTPLUG,PKNAME",
        ])
        .output()
        .ok()?;
    if output.status.success() {
        Some(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        None
    }
}

pub fn find_mountpoint(devnode: &str) -> Option<String> {
    let text = fs::read_to_string("/proc/mounts").ok()?;
    let real = fs::canonicalize(devnode).unwrap_or_else(|_| Path::new(devnode).to_path_buf());
    for line in text.lines() {
        let mut bits = line.split_whitespace();
        let src = bits.next()?;
        let mp = bits.next()?.replace("\\040", " ");
        let src_real = fs::canonicalize(src).unwrap_or_else(|_| Path::new(src).to_path_buf());
        if src == devnode || src_real == real {
            return Some(mp);
        }
    }
    None
}

fn sysfs_fallback() -> Vec<Partition> {
    let mut parts = Vec::new();
    let Ok(entries) = fs::read_dir("/sys/block") else {
        return parts;
    };
    for entry in entries.flatten() {
        let disk = entry.file_name().to_string_lossy().into_owned();
        if disk.starts_with("loop") || disk.starts_with("ram") {
            continue;
        }
        let disk_path = entry.path();
        let removable = fs::read_to_string(disk_path.join("removable"))
            .map(|s| s.trim() == "1")
            .unwrap_or(false);
        let devnode = format!("/dev/{disk}");
        let part = Partition {
            name: disk.clone(),
            path: devnode.clone(),
            size_bytes: 0,
            label: String::new(),
            fstype: String::new(),
            mountpoint: find_mountpoint(&devnode).unwrap_or_default(),
            tran: if disk.starts_with("mmc") { "mmc".into() } else { String::new() },
            removable,
            hotplug: removable,
        };
        if is_candidate(&part) {
            parts.push(part);
        }
    }
    parts
}

/// Parse a `diskutil list -plist` document into candidate volumes.
/// Fixtures use this on every OS so Mac discovery can be tested on Linux.
pub fn parse_diskutil_plist(xml: &str) -> Vec<Partition> {
    let mut parts = Vec::new();
    for block in xml.split("<dict>").skip(1) {
        let ident = plist_string(block, "DeviceIdentifier").unwrap_or_default();
        if ident.is_empty() {
            continue;
        }
        let internal = plist_bool(block, "Internal").unwrap_or(true);
        let removable = plist_bool(block, "Removable").unwrap_or(false) || plist_bool(block, "Ejectable").unwrap_or(false);
        let fstype = plist_string(block, "FilesystemType")
            .or_else(|| plist_string(block, "FilesystemName"))
            .unwrap_or_default();
        let mount = plist_string(block, "MountPoint").unwrap_or_default();
        let whole = plist_bool(block, "WholeDisk").unwrap_or(false);
        if whole || internal || fstype.is_empty() {
            continue;
        }
        if mount == "/" || mount.starts_with("/System/") {
            continue;
        }
        let content = plist_string(block, "Content").unwrap_or_default();
        if content.contains("APFS") && mount.starts_with("/System") {
            continue;
        }
        parts.push(Partition {
            name: ident.clone(),
            path: format!("/dev/{ident}"),
            size_bytes: plist_u64(block, "Size").or_else(|| plist_u64(block, "TotalSize")).unwrap_or(0),
            label: plist_string(block, "VolumeName").unwrap_or_default(),
            fstype,
            mountpoint: mount,
            tran: "usb".into(),
            removable,
            hotplug: true,
        });
    }
    parts
}

fn plist_string(block: &str, key: &str) -> Option<String> {
    let needle = format!("<key>{key}</key>");
    let rest = block.split(&needle).nth(1)?;
    let start = rest.find("<string>")? + 8;
    let end = rest[start..].find("</string>")?;
    Some(rest[start..start + end].to_string())
}

fn plist_bool(block: &str, key: &str) -> Option<bool> {
    let needle = format!("<key>{key}</key>");
    let rest = block.split(&needle).nth(1)?;
    let window = &rest[..rest.len().min(40)];
    if window.contains("<true") {
        Some(true)
    } else if window.contains("<false") {
        Some(false)
    } else {
        None
    }
}

fn plist_u64(block: &str, key: &str) -> Option<u64> {
    let needle = format!("<key>{key}</key>");
    let rest = block.split(&needle).nth(1)?;
    let start = rest.find("<integer>")? + 9;
    let end = rest[start..].find("</integer>")?;
    rest[start..start + end].trim().parse().ok()
}
