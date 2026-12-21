"""Background post-processing: merge + upload, decoupled from the SD card.

Once the card has been copied to the local archive and unmounted, a run is
queued here. A worker thread merges the copied sources off-card, then uploads
the combined file to all enabled uploaders with retries. Progress/result drive
the Scroll pHAT. Incomplete runs are persisted (meta.json) and re-queued on
startup and on a periodic timer, so uploads survive failures and reboots.
"""
import glob
import logging
import os
import queue
import threading
import time

import display as disp
import merge
import stats
import storage
import pending
import upload

log = logging.getLogger("wardrive.uploadmgr")

RESCAN_SECONDS = 600          # re-check for pending runs every 10 min
RESULT_HOLD_SECONDS = 6       # how long to show the final ✓/✗ before idle


class UploadManager:
    def __init__(self, cfg, display, autostart=True):
        self.cfg = cfg
        self.display = display
        self.uploaders = upload.build_uploaders(cfg)
        self.required = set(cfg.getlist("upload", "required"))
        self.local_dir = cfg.get("archive", "local_dir")
        self.retries = cfg.getint("upload", "retries") or 3
        self.max_attempts = cfg.getint("upload", "max_attempts") or 10
        self._q = queue.Queue()
        self._inflight = set()          # archive_dirs queued or processing
        self._lock = threading.Lock()
        self._active = threading.Event()  # set while a job is being processed
        self._warned_none = False

        if not self.uploaders:
            self._warn_no_uploaders()
        if autostart:
            threading.Thread(target=self._run, daemon=True).start()
            threading.Thread(target=self._periodic_rescan, daemon=True).start()
            self.scan_pending()

    # -- public API ---------------------------------------------------------
    def enqueue(self, archive_dir):
        with self._lock:
            if archive_dir in self._inflight:
                return
            self._inflight.add(archive_dir)
        self._q.put(archive_dir)
        log.info("queued for upload: %s", archive_dir)

    def is_active(self):
        """True if a job is being processed or any are queued."""
        return self._active.is_set() or not self._q.empty()

    def _warn_no_uploaders(self):
        if self._warned_none:
            return
        self._warned_none = True
        log.error(
            "no uploaders configured (add WiGLE or wdgowars API keys); "
            "nothing will be uploaded until credentials are set"
        )

    def _uploader_names(self):
        return [u.name for u in self.uploaders]

    def scan_pending(self):
        """Queue runs that still need a configured uploader.

        Includes unfinished runs and runs marked upload_complete before a
        service's credentials existed (backfill). Dry-run archives are skipped.
        With zero configured uploaders, log once and leave the archives alone.
        """
        if not self.uploaders:
            self._warn_no_uploaders()
            return
        if not os.path.isdir(self.local_dir):
            return
        names = self._uploader_names()
        for device in sorted(os.listdir(self.local_dir)):
            dpath = os.path.join(self.local_dir, device)
            if not os.path.isdir(dpath):
                continue
            for run in sorted(os.listdir(dpath)):
                rpath = os.path.join(dpath, run)
                meta = storage.load_meta(rpath)
                if pending.run_is_pending(meta, names, self.max_attempts):
                    self.enqueue(rpath)

    # -- worker -------------------------------------------------------------
    def _periodic_rescan(self):
        while True:
            time.sleep(RESCAN_SECONDS)
            self.scan_pending()

    def _run(self):
        while True:
            archive_dir = self._q.get()
            self._active.set()
            try:
                self._process(archive_dir)
            except Exception as e:
                log.exception("upload job error for %s: %s", archive_dir, e)
                self.display.set_result(disp.ERROR, {})
                time.sleep(RESULT_HOLD_SECONDS)
                self.display.set_state(disp.IDLE)
            finally:
                with self._lock:
                    self._inflight.discard(archive_dir)
                self._active.clear()

    def _process(self, archive_dir):
        meta = storage.load_meta(archive_dir)
        if not meta:
            log.error("no meta.json in %s; skipping", archive_dir)
            return
        # Dry-run archives stay local. upload_complete alone is not enough to
        # stop: a configured uploader added later still needs a backfill pass.
        if not pending.run_is_pending(
                meta, self._uploader_names(), self.max_attempts):
            return
        if not self.uploaders:
            self._warn_no_uploaders()
            self.display.set_result(disp.ERROR, {})
            time.sleep(RESULT_HOLD_SECONDS)
            self.display.set_state(disp.IDLE)
            return

        # Merge off-card into size-capped parts (if not already merged).
        parts = meta.get("parts")
        part_paths = [os.path.join(archive_dir, n) for n in parts] if parts else []
        if not part_paths or not all(os.path.exists(p) for p in part_paths):
            sources = sorted(glob.glob(os.path.join(archive_dir, "sources", "*")))
            if not sources:
                log.error("no source files in %s; cannot merge", archive_dir)
                return
            self.display.set_state(disp.MERGING)
            base = f"wardrive_{meta.get('device', 'run')}_{meta.get('stamp', 'run')}"
            max_bytes = max(1, self.cfg.getint("upload", "max_upload_mb")) * 1024 * 1024
            part_paths, stats = merge.merge_split(
                sources, archive_dir, base, max_bytes,
                dedup=self.cfg.get("merge", "dedup"),
                gzip_out=self.cfg.getbool("upload", "gzip"),
                compresslevel=self.cfg.getint("upload", "gzip_level") or 6)
            meta["parts"] = [os.path.basename(p) for p in part_paths]
            meta["stats"] = stats
            meta.pop("combined_file", None)
            storage.update_meta(archive_dir, meta)
        parts = meta["parts"]

        # Upload every part to every enabled uploader, skipping (part, uploader)
        # pairs that already succeeded. Each uploader runs in its OWN thread so
        # the services upload in parallel (WiGLE overlaps wdgowars' cooldown).
        # wdgowars still self-paces its own cooldown within its thread.
        status = meta.get("uploads")
        if not isinstance(status, dict):
            status = {}                       # migrate/ignore any old list format
        # Per-uploader attempts. Seed from the legacy global counter only for
        # services that already ran, so a newly configured uploader starts at 0
        # even when upload_complete / attempts came from an earlier service.
        per = meta.get("uploader_attempts")
        if not isinstance(per, dict):
            per = {}
        for up in self.uploaders:
            if up.name not in per and pending.uploader_seen(meta, up.name):
                per[up.name] = pending.uploader_attempt_count(meta, up.name)
        to_try = []
        for up in self.uploaders:
            if pending.uploader_succeeded({"parts": parts, "uploads": status}, up.name):
                continue
            used = int(per.get(up.name) or 0)
            if used >= self.max_attempts:
                log.info("%s exhausted %s attempts for %s; not retrying",
                         up.name, self.max_attempts, os.path.basename(archive_dir))
                continue
            per[up.name] = used + 1
            to_try.append(up)
        meta["uploader_attempts"] = per
        # Keep the legacy field as the busiest service's count (display/logs).
        meta["attempts"] = max([int(meta.get("attempts") or 0)] +
                               [int(v or 0) for v in per.values()]) if per else int(
                                   meta.get("attempts") or 0)
        skipped = pending.skipped_uploader_names(self.cfg)
        if skipped:
            log.info(
                "unconfigured uploader(s) skipped for %s: %s - "
                "will backfill automatically once keys are added",
                os.path.basename(archive_dir), ", ".join(skipped))
        self.display.set_state(disp.UPLOADING, progress=0.0)
        units = max(1, len(parts) * max(1, len(to_try)))
        progress = {"done": 0}
        lock = threading.Lock()

        def _upload_one(up):
            for pname in parts:
                with lock:
                    already = status.get(pname, {}).get(up.name, {}).get("ok")
                if not already:
                    res = upload.upload_with_retry(
                        up, os.path.join(archive_dir, pname), retries=self.retries)
                    with lock:
                        status.setdefault(pname, {})[up.name] = res.as_dict()
                        storage.update_meta(archive_dir, {**meta, "uploads": status,
                                                          "uploader_attempts": per})
                with lock:
                    progress["done"] += 1
                    frac = progress["done"] / units
                self.display.set_progress(frac)

        threads = [threading.Thread(target=_upload_one, args=(up,), daemon=True)
                   for up in to_try]
        for t in threads:
            t.start()
        for t in threads:
            t.join()

        meta["uploads"] = status
        meta["uploader_attempts"] = per
        ok_names = {u.name for u in self.uploaders
                    if all(status.get(pn, {}).get(u.name, {}).get("ok") for pn in parts)}
        # `required` applies only to uploaders that are actually configured.
        # A required service with blank keys is skipped, not a failure.
        configured = {u.name for u in self.uploaders}
        active_required = self.required & configured
        if active_required:
            required_ok = active_required.issubset(ok_names)
        else:
            required_ok = bool(ok_names)

        still_open = [
            u.name for u in self.uploaders
            if u.name not in ok_names and int(per.get(u.name) or 0) < self.max_attempts
        ]
        meta["upload_complete"] = not still_open
        storage.update_meta(archive_dir, meta)

        marks = {u.name: (u.name in ok_names) for u in self.uploaders}
        if required_ok:
            log.info("upload result for %s: %s (attempts %s)", os.path.basename(archive_dir),
                     marks, per)
            self.display.set_result(disp.SUCCESS, marks)
        else:
            log.warning("required upload failed for %s: %s (attempts %s, max %s)",
                        os.path.basename(archive_dir), marks,
                        per, self.max_attempts)
            self.display.set_result(disp.ERROR, marks)
        time.sleep(RESULT_HOLD_SECONDS)
        # Refresh the idle ticker so the new run's count shows immediately.
        try:
            self.display.set_message(stats.build_message(self.cfg))
        except Exception as e:
            log.debug("ticker refresh failed: %s", e)
        self.display.set_state(disp.IDLE)
