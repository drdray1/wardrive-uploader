"""Tests for credential gating, pending detection, and uploader backfill.

Run from the repo root:   python3 tests/test_upload.py
No network: uploaders are fakes that record which files they were asked to send.
"""
import logging
import os
import sys
import tempfile

sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "src"))

import storage  # noqa: E402
import pending  # noqa: E402
import upload  # noqa: E402
import upload_manager  # noqa: E402
from wuconfig import Config  # noqa: E402

PART = "wardrive_marauder_20260101-000000.csv.gz"


class FakeUploader:
    def __init__(self, name, ok=True):
        self.name = name
        self.ok = ok
        self.calls = []

    def upload(self, path):
        self.calls.append(os.path.basename(path))
        return upload.Result(self.name, self.ok, "ok" if self.ok else "nope")


class RecDisplay:
    def __init__(self):
        self.results = []

    def set_state(self, state, progress=None):
        pass

    def set_progress(self, progress):
        pass

    def set_result(self, state, marks):
        self.results.append((state, dict(marks or {})))

    def set_message(self, text):
        pass


def _cfg(local_dir, wigle=True, wars=True, required="wigle"):
    path = os.path.join(tempfile.mkdtemp(), "config.ini")
    with open(path, "w", encoding="utf-8") as f:
        f.write(
            "[wigle]\n"
            "enabled = true\n"
            "api_name = {name}\n"
            "api_token = {token}\n"
            "[wdgowars]\n"
            "enabled = true\n"
            "api_key = {key}\n"
            "[upload]\n"
            "required = {required}\n"
            "retries = 1\n"
            "max_attempts = 10\n"
            "max_upload_mb = 55\n"
            "gzip = true\n"
            "gzip_level = 1\n"
            "[archive]\n"
            "local_dir = {local_dir}\n"
            "[merge]\n"
            "dedup = lines\n".format(
                name="WigleUser" if wigle else "",
                token="WigleToken" if wigle else "",
                key="WarsKey" if wars else "",
                required=required,
                local_dir=local_dir,
            )
        )
    return Config(path)


def _run_dir(local_dir, meta, with_part=True):
    rpath = os.path.join(local_dir, "marauder", meta.get("stamp", "20260101-000000"))
    os.makedirs(rpath, exist_ok=True)
    if with_part:
        with open(os.path.join(rpath, PART), "wb") as f:
            f.write(b"gz")
    storage.update_meta(rpath, meta)
    return rpath


def _manager(cfg, uploaders):
    upload_manager.RESULT_HOLD_SECONDS = 0
    mgr = upload_manager.UploadManager(cfg, RecDisplay(), autostart=False)
    mgr.uploaders = list(uploaders)
    return mgr


def test_backfill_uploads_only_the_new_service():
    """A run finished on wdgowars only is uploaded to WiGLE later, not resent."""
    local = tempfile.mkdtemp()
    cfg = _cfg(local, wigle=True, wars=True)
    rpath = _run_dir(local, {
        "stamp": "20260101-000000",
        "device": "marauder",
        "parts": [PART],
        "sources": ["wardrive_0.log"],
        "uploads": {PART: {"wdgowars": {"ok": True, "uploader": "wdgowars"}}},
        "attempts": 10,
        "upload_complete": True,
        "dry_run": False,
    })
    wigle = FakeUploader("wigle")
    wars = FakeUploader("wdgowars")
    mgr = _manager(cfg, [wigle, wars])

    assert pending.run_is_pending(
        storage.load_meta(rpath), ["wigle", "wdgowars"], 10)
    mgr.scan_pending()
    # autostart is off, so drive the queued job ourselves.
    archive_dir = mgr._q.get_nowait()
    mgr._process(archive_dir)

    assert wars.calls == [], "already-uploaded wdgowars must not be sent again"
    assert wigle.calls == [PART]
    meta = storage.load_meta(rpath)
    assert meta["uploads"][PART]["wigle"]["ok"] is True
    assert meta["uploads"][PART]["wdgowars"]["ok"] is True
    assert meta["upload_complete"] is True
    # The new service starts its own attempt count; the old global counter
    # must not have exhausted it before the first try.
    assert meta["uploader_attempts"]["wigle"] == 1
    assert mgr.display.results[-1][0] == "success"


def test_backfill_not_blocked_by_old_attempts_after_a_failure():
    local = tempfile.mkdtemp()
    cfg = _cfg(local)
    rpath = _run_dir(local, {
        "stamp": "20260101-000000",
        "device": "marauder",
        "parts": [PART],
        "sources": ["wardrive_0.log"],
        "uploads": {PART: {"wdgowars": {"ok": True}}},
        "attempts": 10,
        "upload_complete": True,
    })
    wigle = FakeUploader("wigle", ok=False)
    wars = FakeUploader("wdgowars")
    mgr = _manager(cfg, [wigle, wars])
    mgr._process(rpath)
    meta = storage.load_meta(rpath)
    assert wars.calls == []
    assert wigle.calls == [PART]
    assert meta["uploader_attempts"]["wigle"] == 1
    assert meta["upload_complete"] is False
    assert pending.run_is_pending(meta, ["wigle", "wdgowars"], 10)


def test_dry_run_is_not_queued_for_live_upload():
    local = tempfile.mkdtemp()
    cfg = _cfg(local)
    rpath = _run_dir(local, {
        "stamp": "20260101-000000",
        "device": "marauder",
        "parts": [PART],
        "sources": ["wardrive_0.log"],
        "uploads": {},
        "attempts": 0,
        "upload_complete": False,
        "dry_run": True,
    })
    wigle = FakeUploader("wigle")
    mgr = _manager(cfg, [wigle])
    assert not pending.run_is_pending(storage.load_meta(rpath), ["wigle"], 10)
    mgr.scan_pending()
    assert mgr._q.empty()
    mgr._process(rpath)
    assert wigle.calls == []


def test_partial_credentials_upload_succeeds():
    """WiGLE blank, wdgowars keyed, required=wigle: upload wdgowars and succeed."""
    local = tempfile.mkdtemp()
    cfg = _cfg(local, wigle=False, wars=True, required="wigle")
    allowed, message = pending.upload_gate(cfg)
    assert allowed is True
    assert "wigle" in message
    assert "backfill" in message

    rpath = _run_dir(local, {
        "stamp": "20260101-000000",
        "device": "marauder",
        "parts": [PART],
        "sources": ["wardrive_0.log"],
        "uploads": {},
        "attempts": 0,
        "upload_complete": False,
        "dry_run": False,
    })
    wars = FakeUploader("wdgowars")
    mgr = _manager(cfg, [wars])
    # required is still wigle in config; it is unconfigured, so not a failure.
    assert mgr.required == {"wigle"}

    logs = []

    class _Cap(logging.Handler):
        def emit(self, record):
            logs.append(record.getMessage())

    handler = _Cap()
    mgr_log = logging.getLogger("wardrive.uploadmgr")
    old_level = mgr_log.level
    mgr_log.setLevel(logging.INFO)
    mgr_log.addHandler(handler)
    try:
        mgr._process(rpath)
    finally:
        mgr_log.removeHandler(handler)
        mgr_log.setLevel(old_level)

    assert wars.calls == [PART]
    meta = storage.load_meta(rpath)
    assert meta["uploads"][PART]["wdgowars"]["ok"] is True
    assert "wigle" not in meta["uploads"][PART]
    assert meta["upload_complete"] is True
    assert mgr.display.results[-1][0] == "success"
    assert any("wigle" in line and "backfill" in line for line in logs)


def test_configured_required_uploader_failure_is_still_an_error():
    local = tempfile.mkdtemp()
    cfg = _cfg(local, wigle=True, wars=True, required="wigle")
    rpath = _run_dir(local, {
        "stamp": "20260101-000000",
        "device": "marauder",
        "parts": [PART],
        "sources": ["wardrive_0.log"],
        "uploads": {},
        "attempts": 0,
        "upload_complete": False,
    })
    wigle = FakeUploader("wigle", ok=False)
    wars = FakeUploader("wdgowars", ok=True)
    mgr = _manager(cfg, [wigle, wars])
    mgr._process(rpath)
    assert mgr.display.results[-1][0] == "error"
    meta = storage.load_meta(rpath)
    assert meta["uploads"][PART]["wigle"]["ok"] is False
    assert meta["uploads"][PART]["wdgowars"]["ok"] is True
    assert meta["upload_complete"] is False


def test_zero_configured_uploaders_fail_cleanly():
    local = tempfile.mkdtemp()
    cfg = _cfg(local, wigle=False, wars=False)
    allowed, message = pending.upload_gate(cfg)
    assert allowed is False
    assert "no uploaders configured" in message

    rpath = _run_dir(local, {
        "stamp": "20260101-000000",
        "device": "marauder",
        "parts": [PART],
        "sources": ["wardrive_0.log"],
        "uploads": {},
        "attempts": 0,
        "upload_complete": False,
    })
    mgr = _manager(cfg, [])
    mgr._process(rpath)
    assert mgr.display.results[-1][0] == "error"
    meta = storage.load_meta(rpath)
    # Left unfinished so a later key can backfill it.
    assert meta.get("upload_complete") is False
    assert meta.get("uploads") == {}


if __name__ == "__main__":
    fns = [v for k, v in sorted(globals().items()) if k.startswith("test_")]
    passed = 0
    for fn in fns:
        try:
            fn()
            print("PASS {}".format(fn.__name__))
            passed += 1
        except AssertionError as e:
            print("FAIL {}: {}".format(fn.__name__, e))
        except Exception as e:
            print("ERROR {}: {}".format(fn.__name__, e))
    print("\n{}/{} passed".format(passed, len(fns)))
    sys.exit(0 if passed == len(fns) else 1)
