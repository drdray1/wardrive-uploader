//! Platform mount, eject, and card watch.

#[cfg(target_os = "macos")]
pub mod macos;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;

pub const MOUNT_BASE: &str = "/run/wardrive-mnt";

pub fn mount_linux(devnode: &str) -> Result<PathBuf, String> {
    let mountpoint = Path::new(MOUNT_BASE).join(
        Path::new(devnode)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "card".into()),
    );
    std::fs::create_dir_all(&mountpoint).map_err(|err| err.to_string())?;
    let output = Command::new("mount")
        .arg(devnode)
        .arg(&mountpoint)
        .output()
        .map_err(|err| err.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(mountpoint)
}

pub fn unmount_path(mountpoint: &Path) -> bool {
    let _ = Command::new("sync").status();
    for _ in 0..3 {
        let output = Command::new("umount").arg(mountpoint).output();
        if output.map(|o| o.status.success()).unwrap_or(false) {
            return true;
        }
        thread::sleep(Duration::from_secs(1));
    }
    false
}

pub fn ensure_mounted(devnode: &str) -> Result<(PathBuf, bool), String> {
    if let Some(existing) = crate::devices::find_mountpoint(devnode) {
        return Ok((PathBuf::from(existing), false));
    }
    #[cfg(target_os = "macos")]
    {
        return crate::platform::macos::mount_device(devnode);
    }
    #[cfg(not(target_os = "macos"))]
    {
        match mount_linux(devnode) {
            Ok(path) => Ok((path, true)),
            Err(err) => {
                if !is_root() {
                    Err(format!(
                        "Cannot mount {devnode}: need root/sudo, or mount the card first (desktop automount under /media or /run/media is fine). {err}"
                    ))
                } else {
                    Err(err)
                }
            }
        }
    }
}

pub fn release_mount(mountpoint: &Path, devnode: Option<&str>, eject: bool) -> bool {
    let _ = Command::new("sync").status();
    #[cfg(target_os = "macos")]
    {
        return crate::platform::macos::release(mountpoint, devnode, eject);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = eject;
        if unmount_path(mountpoint) {
            return true;
        }
        if let Some(devnode) = devnode {
            let _ = Command::new("udisksctl")
                .args(["unmount", "-b", devnode])
                .status();
        }
        crate::devices::find_mountpoint(devnode.unwrap_or(""))
            .map(|mp| mp != mountpoint.to_string_lossy())
            .unwrap_or(true)
            && !mountpoint.exists()
            || crate::devices::find_mountpoint(&mountpoint.to_string_lossy()).is_none()
    }
}

fn is_root() -> bool {
    #[cfg(unix)]
    {
        unsafe { libc_geteuid() == 0 }
    }
    #[cfg(not(unix))]
    {
        false
    }
}

#[cfg(unix)]
extern "C" {
    fn geteuid() -> u32;
}

#[cfg(unix)]
unsafe fn libc_geteuid() -> u32 {
    geteuid()
}

pub fn macos_safe_message(ejected: bool) -> &'static str {
    if ejected {
        "SAFE TO REMOVE card"
    } else {
        "card is not safe to remove yet"
    }
}

/// Volumes that appeared since `previous`, used by the automatic watcher.
pub fn newly_present(previous: &[String], current: &[crate::devices::Partition]) -> Vec<crate::devices::Partition> {
    current
        .iter()
        .filter(|part| !previous.iter().any(|path| path == &part.path))
        .cloned()
        .collect()
}
