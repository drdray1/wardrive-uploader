"""Discover USB / removable storage partitions for the TUI.

Uses `lsblk` JSON when available, with a sysfs fallback. Pure parsing helpers
are injectable so tests can run without real block devices.
"""
import json
import logging
import os
import subprocess

log = logging.getLogger("wardrive.devices")

_SYSTEM_MOUNTS = {"/", "/boot", "/boot/firmware", "/usr", "/var", "/home"}
_SKIP_TRAN = {"nvme", "sata", "ata", "virtio", "mmc"}  # mmc handled separately
_LSBLK_COLS = "NAME,PATH,SIZE,LABEL,FSTYPE,MOUNTPOINT,RM,TRAN,TYPE,HOTPLUG,PKNAME"


class Partition:
    """One candidate volume the TUI can scan."""

    def __init__(self, name, path, size_bytes=0, label="", fstype="",
                 mountpoint="", tran="", removable=False, hotplug=False,
                 kind="part"):
        self.name = name or ""
        self.path = path or ""
        self.size_bytes = int(size_bytes or 0)
        self.label = label or ""
        self.fstype = fstype or ""
        self.mountpoint = mountpoint or ""
        self.tran = tran or ""
        self.removable = bool(removable)
        self.hotplug = bool(hotplug)
        self.kind = kind or "part"

    @property
    def mounted(self):
        return bool(self.mountpoint)

    @property
    def size_human(self):
        return format_size(self.size_bytes)

    def as_dict(self):
        return {
            "name": self.name,
            "path": self.path,
            "size_bytes": self.size_bytes,
            "size": self.size_human,
            "label": self.label,
            "fstype": self.fstype,
            "mountpoint": self.mountpoint,
            "mounted": self.mounted,
            "tran": self.tran,
            "removable": self.removable,
        }

    def summary(self):
        label = self.label or "(no label)"
        mount = self.mountpoint if self.mounted else "(unmounted)"
        fs = self.fstype or "?"
        return "{path}  {label}  {size}  {fs}  {mount}".format(
            path=self.path, label=label, size=self.size_human, fs=fs, mount=mount)


def format_size(n):
    n = float(n or 0)
    for unit in ("B", "K", "M", "G", "T"):
        if n < 1024 or unit == "T":
            if unit == "B":
                return "{:.0f}{}".format(n, unit)
            return "{:.1f}{}".format(n, unit)
        n /= 1024.0
    return "{:.1f}T".format(n)


def _truthy(value):
    if isinstance(value, bool):
        return value
    if value is None:
        return False
    if isinstance(value, (int, float)):
        return value != 0
    return str(value).strip().lower() in ("1", "true", "yes", "on")


def _first_mount(node):
    mp = node.get("mountpoint")
    if mp:
        return mp
    mps = node.get("mountpoints") or []
    if isinstance(mps, list):
        for item in mps:
            if item:
                return item
    return ""


def _is_system_mount(mountpoint):
    if not mountpoint:
        return False
    mp = os.path.normpath(mountpoint)
    if mp in _SYSTEM_MOUNTS:
        return True
    return mp.startswith("/boot/")


def _is_candidate(part):
    """USB dongles, hotplug/removable volumes, or anything already under
    /media or /run/media (desktop automount). Never the root/boot volumes."""
    if not part.fstype:
        return False
    if _is_system_mount(part.mountpoint):
        return False
    if part.path.startswith("/dev/loop") or part.path.startswith("/dev/ram"):
        return False
    mp = part.mountpoint or ""
    if mp.startswith("/media/") or mp.startswith("/run/media/"):
        return True
    if part.tran == "usb":
        return True
    if part.hotplug or part.removable:
        # Internal Pi SD is often mmc + removable; skip unless USB-like.
        if part.tran in _SKIP_TRAN and part.tran != "usb":
            return mp.startswith("/media/") or mp.startswith("/run/media/")
        return True
    return False


def _walk_lsblk(nodes, parent_tran="", parent_rm=False, parent_hotplug=False):
    found = []
    for node in nodes or []:
        tran = node.get("tran") or parent_tran or ""
        removable = _truthy(node.get("rm")) or parent_rm
        hotplug = _truthy(node.get("hotplug")) or parent_hotplug
        children = node.get("children") or []
        kind = node.get("type") or ""
        fstype = node.get("fstype") or ""
        path = node.get("path") or ""
        name = node.get("name") or os.path.basename(path)
        mountpoint = _first_mount(node)

        if children:
            found.extend(_walk_lsblk(children, tran, removable, hotplug))

        # Superfloppy (filesystem on the disk itself) or a partition with a FS.
        # If the disk has children, the children carry the filesystems.
        is_volume = bool(fstype) and kind in ("part", "disk", "rom", "")
        if children and kind == "disk":
            is_volume = False
        if not is_volume:
            continue
        part = Partition(
            name=name, path=path or ("/dev/" + name),
            size_bytes=node.get("size") or 0,
            label=node.get("label") or "",
            fstype=fstype, mountpoint=mountpoint, tran=tran,
            removable=removable, hotplug=hotplug, kind=kind or "part",
        )
        if _is_candidate(part):
            found.append(part)
    return found


def parse_lsblk(data):
    """Parse lsblk JSON (dict or string) into candidate Partition objects."""
    if isinstance(data, str):
        data = json.loads(data)
    devices = data.get("blockdevices") if isinstance(data, dict) else data
    parts = _walk_lsblk(devices or [])
    # Stable order: mounted first, then by path.
    parts.sort(key=lambda p: (not p.mounted, p.path))
    return parts


def _run_lsblk():
    try:
        proc = subprocess.run(
            ["lsblk", "-J", "-b", "-o", _LSBLK_COLS],
            check=True, capture_output=True, text=True,
        )
        return proc.stdout
    except (OSError, subprocess.CalledProcessError) as e:
        log.debug("lsblk unavailable: %s", e)
        return None


def _sysfs_fallback():
    """Minimal discovery from /sys/block when lsblk is missing."""
    parts = []
    block = "/sys/block"
    if not os.path.isdir(block):
        return parts
    for disk in sorted(os.listdir(block)):
        if disk.startswith(("loop", "ram", "zram")):
            continue
        disk_path = os.path.join(block, disk)
        tran = _sysfs_tran(disk_path)
        removable = _read_sysfs(os.path.join(disk_path, "removable")) == "1"
        # Child partitions live as /sys/block/sda/sda1
        children = []
        try:
            children = [n for n in os.listdir(disk_path)
                        if n.startswith(disk) and os.path.isdir(os.path.join(disk_path, n))]
        except OSError:
            children = []
        targets = children or [disk]
        for name in targets:
            devnode = "/dev/" + name
            fstype, label, mountpoint = _blkid_info(devnode)
            size_bytes = _sysfs_size_bytes(
                os.path.join(disk_path, name) if name != disk else disk_path)
            part = Partition(
                name=name, path=devnode, size_bytes=size_bytes, label=label,
                fstype=fstype, mountpoint=mountpoint, tran=tran,
                removable=removable, hotplug=(tran == "usb"),
                kind="part" if name != disk else "disk",
            )
            if _is_candidate(part):
                parts.append(part)
    parts.sort(key=lambda p: (not p.mounted, p.path))
    return parts


def _read_sysfs(path):
    try:
        with open(path, "r", encoding="utf-8") as f:
            return f.read().strip()
    except OSError:
        return ""


def _sysfs_tran(disk_path):
    # Walk up looking for a USB ancestor.
    cur = os.path.realpath(disk_path)
    for _ in range(8):
        if "/usb" in cur or os.path.basename(cur).startswith("usb"):
            return "usb"
        parent = os.path.dirname(cur)
        if parent == cur:
            break
        cur = parent
    if "mmc" in disk_path:
        return "mmc"
    return ""


def _sysfs_size_bytes(path):
    raw = _read_sysfs(os.path.join(path, "size"))
    try:
        return int(raw) * 512
    except (TypeError, ValueError):
        return 0


def _blkid_info(devnode):
    fstype = label = mountpoint = ""
    try:
        proc = subprocess.run(
            ["lsblk", "-n", "-o", "FSTYPE,LABEL,MOUNTPOINT", devnode],
            check=False, capture_output=True, text=True,
        )
        line = (proc.stdout or "").strip().splitlines()
        if line:
            cols = line[0].split(None, 2)
            fstype = cols[0] if cols else ""
            label = cols[1] if len(cols) > 1 else ""
            mountpoint = cols[2] if len(cols) > 2 else ""
    except OSError:
        pass
    if not mountpoint:
        mountpoint = find_mountpoint(devnode) or ""
    return fstype, label, mountpoint


def find_mountpoint(devnode):
    """Return the current mountpoint for a device node, or None."""
    if not devnode:
        return None
    try:
        real = os.path.realpath(devnode)
    except OSError:
        real = devnode
    try:
        with open("/proc/mounts", "r", encoding="utf-8") as f:
            for line in f:
                bits = line.split()
                if len(bits) < 2:
                    continue
                src, mp = bits[0], bits[1].replace("\\040", " ")
                try:
                    src_real = os.path.realpath(src)
                except OSError:
                    src_real = src
                if src == devnode or src_real == real:
                    return mp
    except OSError:
        pass
    try:
        proc = subprocess.run(
            ["findmnt", "-n", "-o", "TARGET", "--source", devnode],
            check=False, capture_output=True, text=True,
        )
        target = (proc.stdout or "").strip().splitlines()
        if target:
            return target[0]
    except OSError:
        pass
    return None


def list_usb_partitions(lsblk_json=None):
    """Return candidate USB/removable partitions.

    Pass `lsblk_json` (dict or JSON string) to skip live probing (tests).
    """
    if lsblk_json is not None:
        return parse_lsblk(lsblk_json)
    raw = _run_lsblk()
    if raw:
        try:
            parts = parse_lsblk(raw)
            # Refresh mountpoints from /proc in case lsblk is stale.
            for p in parts:
                live = find_mountpoint(p.path)
                if live:
                    p.mountpoint = live
            return parts
        except (ValueError, TypeError) as e:
            log.warning("failed to parse lsblk JSON: %s", e)
    return _sysfs_fallback()
