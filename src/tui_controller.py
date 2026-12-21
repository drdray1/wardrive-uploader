"""Headless TUI controller: device selection, scan preview, archive, upload.

The curses UI (tui.py) only renders snapshots from this module. Tests drive
the controller directly against a mock card directory.
"""
import logging
import os
import threading
import time
from collections import deque

import devices
import merge
import stats
import pending
import storage

log = logging.getLogger("wardrive.tui")

STAGE_IDLE = "idle"
STAGE_SCANNING = "scanning"
STAGE_COPYING = "copying"
STAGE_SAFE_REMOVE = "safe_remove"
STAGE_MERGING = "merging"
STAGE_UPLOADING = "uploading"
STAGE_DONE = "done"
STAGE_ERROR = "error"
STAGE_NONE = "none"

_DISPLAY_TO_STAGE = {
    "idle": STAGE_IDLE,
    "scanning": STAGE_SCANNING,
    "copying": STAGE_COPYING,
    "merging": STAGE_MERGING,
    "uploading": STAGE_UPLOADING,
    "safe_remove": STAGE_SAFE_REMOVE,
    "success": STAGE_DONE,
    "error": STAGE_ERROR,
    "none": STAGE_NONE,
}

USER_ARCHIVE_DIR = os.path.expanduser("~/.local/share/wardrive-uploader/archive")
LOG_LIMIT = 200


def credential_status(cfg):
    """Return configured/missing for each service. Never includes secret values."""
    wigle_on = cfg.getbool("wigle", "enabled")
    wars_on = cfg.getbool("wdgowars", "enabled")
    wigle_ok = bool(cfg.get("wigle", "api_name") and cfg.get("wigle", "api_token"))
    wars_ok = bool(cfg.get("wdgowars", "api_key"))
    return {
        "wigle": {
            "enabled": wigle_on,
            "configured": wigle_ok,
            "label": ("configured" if wigle_ok else "missing") if wigle_on else "disabled",
        },
        "wdgowars": {
            "enabled": wars_on,
            "configured": wars_ok,
            "label": ("configured" if wars_ok else "missing") if wars_on else "disabled",
        },
    }


def resolve_local_dir(cfg):
    """Use the configured archive dir when writable; otherwise a user fallback."""
    local_dir = cfg.get("archive", "local_dir")
    if _dir_writable(local_dir):
        return local_dir
    if _dir_writable(USER_ARCHIVE_DIR):
        log.info("archive dir %s not writable; using %s", local_dir, USER_ARCHIVE_DIR)
        return USER_ARCHIVE_DIR
    return local_dir


class LocalDirConfig:
    """Config wrapper that reports a writable local_dir to UploadManager."""

    def __init__(self, cfg, local_dir):
        self._cfg = cfg
        self._local_dir = local_dir

    def get(self, section, key):
        if section == "archive" and key == "local_dir":
            return self._local_dir
        return self._cfg.get(section, key)

    def getbool(self, section, key):
        return self._cfg.getbool(section, key)

    def getint(self, section, key):
        return self._cfg.getint(section, key)

    def getlist(self, section, key):
        return self._cfg.getlist(section, key)


def _dir_writable(path):
    try:
        os.makedirs(path, exist_ok=True)
        probe = os.path.join(path, ".write_test")
        with open(probe, "w", encoding="utf-8") as f:
            f.write("ok")
        os.remove(probe)
        return True
    except OSError:
        return False


def preview_card(mountpoint, exclude_dirs):
    """Scan a mounted card (or any directory) and summarise WiGLE logs."""
    sources = merge.discover(mountpoint, exclude_dirs)
    total = 0
    files = []
    for path in sources:
        try:
            size = os.path.getsize(path)
        except OSError:
            size = 0
        total += size
        files.append({
            "path": path,
            "name": os.path.relpath(path, mountpoint),
            "size": size,
        })
    version = merge.detect_version(sources[0]) if sources else None
    device = merge.device_for_version(version) if version else "unknown"
    return {
        "mountpoint": mountpoint,
        "files": files,
        "count": len(files),
        "total_bytes": total,
        "total_human": devices.format_size(total),
        "version": version,
        "device": device,
        "device_label": _device_label(device, version),
    }


def _device_label(device, version):
    if device == "marauder":
        return "Marauder {}".format(version or "1.4")
    if device == "piglet":
        return "Piglet {}".format(version or "1.6")
    if version:
        return "WiGLE {}".format(version)
    return "unknown"


def list_pending_runs(local_dir, cfg=None):
    """Runs that still need upload work, newest last.

    With cfg, a finished run is pending again when a currently configured
    uploader has not succeeded yet (credential backfill). Dry-run archives
    are never listed. Without cfg, only unfinished non-dry-run archives count.
    """
    found = []
    if not os.path.isdir(local_dir):
        return found
    names = None
    max_attempts = 10
    if cfg is not None and hasattr(cfg, "getbool"):
        names = pending.configured_uploader_names(cfg)
        max_attempts = cfg.getint("upload", "max_attempts") or 10
    for device in sorted(os.listdir(local_dir)):
        dpath = os.path.join(local_dir, device)
        if not os.path.isdir(dpath):
            continue
        for run in sorted(os.listdir(dpath)):
            rpath = os.path.join(dpath, run)
            meta = storage.load_meta(rpath)
            if pending.run_is_pending(meta, names, max_attempts):
                found.append({
                    "path": rpath,
                    "device": meta.get("device", device),
                    "stamp": meta.get("stamp", run),
                    "attempts": meta.get("attempts", 0),
                    "dry_run": bool(meta.get("dry_run")),
                })
    return found


def service_results_from_meta(meta, uploader_names):
    """Per-service ok/fail/pending from a run's meta.json."""
    results = {}
    parts = (meta or {}).get("parts") or []
    uploads = (meta or {}).get("uploads") or {}
    if not isinstance(uploads, dict):
        uploads = {}
    for name in uploader_names:
        if not parts:
            results[name] = "pending"
            continue
        flags = [uploads.get(p, {}).get(name, {}).get("ok") for p in parts]
        if all(flags):
            results[name] = "ok"
        elif any(f is False for f in flags):
            results[name] = "fail"
        else:
            results[name] = "pending"
    return results


class StatusDisplay:
    """UploadManager/Appliance display stand-in that writes into the TUI state."""

    def __init__(self, controller):
        self.controller = controller

    def set_state(self, state, progress=None):
        self.controller._on_display_state(state, progress)

    def set_progress(self, progress):
        self.controller._on_display_progress(progress)

    def set_result(self, state, marks):
        self.controller._on_display_result(state, marks)

    def set_message(self, text):
        self.controller._on_display_message(text)

    def stop(self):
        pass


class ListLogHandler(logging.Handler):
    def __init__(self, controller):
        super().__init__()
        self.controller = controller

    def emit(self, record):
        try:
            msg = self.format(record)
        except Exception:
            msg = record.getMessage()
        self.controller.append_log(msg)


class MountOps:
    """Injectable mount backend so tests can use a plain directory."""

    def find_mountpoint(self, devnode):
        return storage.find_mountpoint(devnode)

    def ensure_mounted(self, devnode):
        return storage.ensure_mounted(devnode)

    def release_mount(self, mountpoint, devnode=None, we_mounted=False,
                      was_mounted=False):
        return storage.release_mount(
            mountpoint, devnode=devnode, we_mounted=we_mounted,
            was_mounted=was_mounted)

    def is_dir(self, path):
        return os.path.isdir(path)


class TuiController:
    def __init__(self, cfg, manager=None, mount_ops=None, list_devices=None):
        self.cfg = cfg
        self.manager = manager
        self.mount_ops = mount_ops or MountOps()
        self._list_devices = list_devices or devices.list_usb_partitions
        self.local_dir = resolve_local_dir(cfg)
        self._lock = threading.Lock()
        self._busy = False
        self._log = deque(maxlen=LOG_LIMIT)
        self.devices = []
        self.selected = 0
        self.manual_path = ""
        self.preview = None
        self.stage = STAGE_IDLE
        self.progress = 0.0
        self.safe_to_remove = False
        self.safe_message = ""
        self.error = ""
        self.marks = {}
        self.service_results = {}
        self.last_archive = ""
        self.message = ""
        self.refresh_devices()
        self.refresh_archive()

    # -- logging / display callbacks ----------------------------------------
    def append_log(self, line):
        line = (line or "").rstrip()
        if not line:
            return
        with self._lock:
            self._log.append(line)

    def _on_display_state(self, state, progress=None):
        with self._lock:
            mapped = _DISPLAY_TO_STAGE.get(state, state)
            # Don't clobber SAFE_REMOVE with idle while the card-stage just finished.
            if mapped == STAGE_IDLE and self.stage in (
                    STAGE_SAFE_REMOVE, STAGE_MERGING, STAGE_UPLOADING, STAGE_DONE):
                if self._busy:
                    return
            self.stage = mapped
            if progress is not None:
                self.progress = max(0.0, min(1.0, float(progress)))
            if mapped == STAGE_SAFE_REMOVE:
                self.safe_to_remove = True
                self.safe_message = "Safe to remove card"

    def _on_display_progress(self, progress):
        with self._lock:
            self.progress = max(0.0, min(1.0, float(progress)))

    def _on_display_result(self, state, marks):
        with self._lock:
            self.marks = dict(marks or {})
            self.service_results = {
                name: ("ok" if ok else "fail") for name, ok in self.marks.items()
            }
            self.stage = STAGE_DONE if state == "success" else STAGE_ERROR

    def _on_display_message(self, text):
        with self._lock:
            self.message = text or ""

    # -- snapshot for the UI ------------------------------------------------
    def snapshot(self):
        with self._lock:
            creds = credential_status(self.cfg)
            archive = stats.local_stats(self.local_dir, self.cfg)
            pending = list_pending_runs(self.local_dir, self.cfg)
            selected = None
            if self.devices and 0 <= self.selected < len(self.devices):
                selected = self.devices[self.selected]
            return {
                "devices": [p.as_dict() if hasattr(p, "as_dict") else p
                            for p in self.devices],
                "selected": self.selected,
                "selected_device": (selected.as_dict()
                                    if selected is not None and hasattr(selected, "as_dict")
                                    else selected),
                "manual_path": self.manual_path,
                "preview": self.preview,
                "stage": self.stage,
                "progress": self.progress,
                "safe_to_remove": self.safe_to_remove,
                "safe_message": self.safe_message,
                "error": self.error,
                "busy": self._busy,
                "marks": dict(self.marks),
                "service_results": dict(self.service_results),
                "creds": creds,
                "archive": archive,
                "pending": pending,
                "log": list(self._log),
                "local_dir": self.local_dir,
                "message": self.message,
                "last_archive": self.last_archive,
            }

    # -- selection ----------------------------------------------------------
    def refresh_devices(self):
        try:
            found = list(self._list_devices())
        except Exception as e:
            log.warning("device refresh failed: %s", e)
            found = []
        with self._lock:
            self.devices = found
            if self.selected >= len(self.devices):
                self.selected = max(0, len(self.devices) - 1)
        self.append_log("found {} USB/removable volume(s)".format(len(found)))
        return found

    def refresh_archive(self):
        # snapshot() recomputes stats; this exists so the UI can request it.
        return stats.local_stats(self.local_dir)

    def move_selection(self, delta):
        with self._lock:
            if not self.devices:
                return
            self.selected = (self.selected + delta) % len(self.devices)
            self.manual_path = ""

    def set_manual_path(self, path):
        path = (path or "").strip()
        with self._lock:
            self.manual_path = path
        if path:
            self.append_log("manual path: {}".format(path))
            self.scan()

    def selected_target(self):
        with self._lock:
            if self.manual_path:
                return {"kind": "path", "path": self.manual_path, "devnode": None,
                        "mountpoint": self.manual_path if os.path.isdir(self.manual_path) else ""}
            if self.devices and 0 <= self.selected < len(self.devices):
                part = self.devices[self.selected]
                return {"kind": "device", "path": part.path, "devnode": part.path,
                        "mountpoint": part.mountpoint, "part": part}
        return None

    # -- scan / preview -----------------------------------------------------
    def scan(self):
        target = self.selected_target()
        if not target:
            self._set_error("no USB partition or path selected")
            return None
        self._set_stage(STAGE_SCANNING, progress=0.0, error="")
        mountpoint = None
        we_mounted = False
        was_mounted = False
        devnode = target.get("devnode")
        try:
            mountpoint, we_mounted, was_mounted = self._resolve_mount(target)
            preview = preview_card(mountpoint, self.cfg.getlist("scan", "exclude_dirs"))
            preview["devnode"] = devnode
            preview["we_mounted"] = we_mounted
            with self._lock:
                self.preview = preview
            if preview["count"]:
                self.append_log("found {} WiGLE file(s), {}, {}".format(
                    preview["count"], preview["total_human"], preview["device_label"]))
            else:
                self.append_log("no WiGLE CSVs on {}".format(mountpoint))
            self._set_stage(STAGE_IDLE)
            return preview
        except Exception as e:
            self._set_error(str(e))
            return None
        finally:
            # Preview should not eject a card the user is still inspecting.
            if we_mounted and mountpoint:
                self.mount_ops.release_mount(
                    mountpoint, devnode=devnode, we_mounted=True, was_mounted=False)

    # -- jobs ---------------------------------------------------------------
    def start_dry_run(self):
        return self._start_job(dry_run=True)

    def start_process(self):
        allowed, message = pending.upload_gate(self.cfg)
        if not allowed:
            self._set_error(message)
            return False
        if message:
            self.append_log(message)
            log.info("%s", message)
        return self._start_job(dry_run=False)

    def retry_pending(self):
        if not self.manager:
            self._set_error("upload manager is not running")
            return False
        pending = list_pending_runs(self.local_dir)
        if not pending:
            self.append_log("no pending uploads")
            return False
        self.append_log("retrying {} pending run(s)".format(len(pending)))
        self.manager.scan_pending()
        self._set_stage(STAGE_UPLOADING, progress=0.0)
        return True

    def _start_job(self, dry_run):
        with self._lock:
            if self._busy:
                return False
            self._busy = True
            self.safe_to_remove = False
            self.safe_message = ""
            self.error = ""
            self.marks = {}
            self.service_results = {}
        thread = threading.Thread(
            target=self._run_job, args=(dry_run,), daemon=True)
        thread.start()
        return True

    def run_job_sync(self, dry_run=False, upload=True):
        """Synchronous card-stage used by tests (and internally by the worker)."""
        return self._run_job(dry_run=dry_run, upload=upload, already_busy=False)

    def _run_job(self, dry_run=False, upload=True, already_busy=True):
        if not already_busy:
            with self._lock:
                if self._busy:
                    return None
                self._busy = True
        target = self.selected_target()
        result = None
        try:
            if not target:
                raise RuntimeError("no USB partition or path selected")
            result = self._card_stage(target, dry_run=dry_run)
            if not result:
                return None
            archive_dir = result["archive_dir"]
            copied = result["copied"]
            if dry_run or not upload:
                self._dry_merge(archive_dir, copied, result["meta"])
                self._set_stage(STAGE_DONE, progress=1.0)
                self.append_log("[DRY-RUN] merged locally; originals left on card"
                                if dry_run else "archived; upload skipped")
                return result
            # Card is safe to remove; merge + upload continue off-card.
            with self._lock:
                self.stage = STAGE_SAFE_REMOVE
                self.safe_to_remove = True
                if not self.safe_message:
                    self.safe_message = "Safe to remove card"
            self.append_log(self.safe_message)
            if self.manager:
                self.manager.enqueue(archive_dir)
                self._wait_for_manager(archive_dir)
            else:
                self.append_log("no upload manager; run left pending")
                self._set_stage(STAGE_DONE, progress=1.0)
            return result
        except Exception as e:
            log.exception("TUI job failed: %s", e)
            self._set_error(str(e))
            return None
        finally:
            with self._lock:
                self._busy = False
            self.refresh_archive()

    def _card_stage(self, target, dry_run):
        self._set_stage(STAGE_SCANNING, progress=0.0, error="")
        mountpoint = None
        we_mounted = False
        was_mounted = False
        released = True
        devnode = target.get("devnode")
        try:
            mountpoint, we_mounted, was_mounted = self._resolve_mount(target)
            exclude = self.cfg.getlist("scan", "exclude_dirs")
            sources = merge.discover(mountpoint, exclude)
            preview = preview_card(mountpoint, exclude)
            preview["devnode"] = devnode
            with self._lock:
                self.preview = preview
            if not sources:
                self._set_stage(STAGE_NONE)
                self.append_log("no WiGLE CSVs found")
                return None
            device = merge.device_for_version(merge.detect_version(sources[0]))
            self.append_log("device={} files={}".format(device, len(sources)))
            self._set_stage(STAGE_COPYING)
            stamp = time.strftime("%Y%m%d-%H%M%S", time.gmtime())
            required = set(self.cfg.getlist("upload", "required"))
            meta = {
                "stamp": stamp, "device": device,
                "devnode": devnode or mountpoint,
                "sources": [os.path.basename(s) for s in sources],
                "uploads": [], "attempts": 0, "upload_complete": False,
                "required": sorted(required), "dry_run": dry_run,
            }
            archive_dir, copied = storage.start_local_archive(
                self.local_dir, device, stamp, sources, meta)
            storage.prune_local_archive(
                self.local_dir,
                self.cfg.getint("archive", "retention_runs"),
                self.cfg.getint("archive", "retention_mb"))
            if not dry_run:
                folder = self.cfg.get("archive", "oncard_folder")
                storage.archive_on_card(sources, mountpoint, folder, stamp)
            with self._lock:
                self.last_archive = archive_dir
            return {
                "archive_dir": archive_dir,
                "copied": copied,
                "meta": meta,
                "sources": sources,
                "device": device,
                "stamp": stamp,
                "mountpoint": mountpoint,
            }
        finally:
            if mountpoint and (we_mounted or was_mounted or
                               (devnode and not dry_run)):
                # Dry-run of an already-mounted desktop card: leave it mounted.
                if dry_run and was_mounted and not we_mounted:
                    storage.sync_storage()
                else:
                    released = self.mount_ops.release_mount(
                        mountpoint, devnode=devnode,
                        we_mounted=we_mounted, was_mounted=was_mounted)
                    with self._lock:
                        if released:
                            self.safe_to_remove = True
                            self.safe_message = "Safe to remove card"
                        else:
                            self.safe_to_remove = False
                            self.safe_message = (
                                "Synced. Eject/unmount {}, then it is safe to remove."
                                .format(mountpoint))
                    self.append_log(self.safe_message)

    def _resolve_mount(self, target):
        path = target.get("path") or ""
        devnode = target.get("devnode")
        # Explicit directory: a desktop mountpoint, --path, or a mock card folder.
        if path and not str(path).startswith("/dev/") and self.mount_ops.is_dir(path):
            return path, False, True
        if not devnode:
            raise RuntimeError("path is not a directory: {}".format(path))
        existing = self.mount_ops.find_mountpoint(devnode)
        if existing:
            return existing, False, True
        # Partition list may already know the desktop mountpoint.
        known = target.get("mountpoint") or ""
        if known and self.mount_ops.is_dir(known):
            return known, False, True
        mountpoint, we_mounted = self.mount_ops.ensure_mounted(devnode)
        return mountpoint, we_mounted, False

    def _dry_merge(self, archive_dir, copied, meta):
        self._set_stage(STAGE_MERGING)
        base = "wardrive_{}_{}".format(meta.get("device", "run"), meta.get("stamp", "run"))
        max_bytes = max(1, self.cfg.getint("upload", "max_upload_mb")) * 1024 * 1024
        part_paths, merge_stats = merge.merge_split(
            copied, archive_dir, base, max_bytes,
            dedup=self.cfg.get("merge", "dedup"),
            gzip_out=self.cfg.getbool("upload", "gzip"),
            compresslevel=self.cfg.getint("upload", "gzip_level") or 6)
        meta["stats"] = merge_stats
        meta["parts"] = [os.path.basename(p) for p in part_paths]
        storage.update_meta(archive_dir, meta)
        self.append_log("merged {} rows into {} part(s)".format(
            merge_stats.get("kept_rows"), merge_stats.get("num_parts")))

    def _wait_for_manager(self, archive_dir):
        names = [u.name for u in getattr(self.manager, "uploaders", [])]
        deadline = time.time() + 1800
        while time.time() < deadline:
            meta = storage.load_meta(archive_dir) or {}
            if meta.get("parts"):
                with self._lock:
                    if self.stage not in (STAGE_UPLOADING, STAGE_DONE, STAGE_ERROR):
                        self.stage = STAGE_MERGING
            results = service_results_from_meta(meta, names)
            with self._lock:
                if results:
                    self.service_results = results
            if meta.get("upload_complete") or (
                    not self.manager.is_active() and meta.get("parts")):
                required = set(self.cfg.getlist("upload", "required"))
                # Blank-key required services are skipped, not treated as a
                # failure. A configured required uploader that fails still is.
                active_required = required & set(names)
                if active_required:
                    ok_required = all(results.get(n) == "ok" for n in active_required)
                elif names:
                    ok_required = any(results.get(n) == "ok" for n in names)
                else:
                    ok_required = False
                if meta.get("upload_complete") and ok_required:
                    self._set_stage(STAGE_DONE, progress=1.0)
                elif meta.get("attempts", 0) and not ok_required:
                    self._set_stage(STAGE_ERROR)
                elif not self.manager.is_active():
                    self._set_stage(STAGE_DONE if ok_required else STAGE_ERROR,
                                    progress=1.0)
                break
            time.sleep(0.2)
        else:
            self.append_log("upload still running in background")

    def _set_stage(self, stage, progress=None, error=None):
        with self._lock:
            self.stage = stage
            if progress is not None:
                self.progress = progress
            if error is not None:
                self.error = error

    def _set_error(self, message):
        with self._lock:
            self.stage = STAGE_ERROR
            self.error = message
        self.append_log("error: {}".format(message))
        log.error("%s", message)
