"""Tests for USB discovery, TUI controller, and headless/TUI helpers.

Run from the repo root:   python3 tests/test_tui.py
These avoid real USB hardware and network uploads.
"""
import os
import shutil
import sys
import tempfile
import time

sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "src"))

import devices  # noqa: E402
import display  # noqa: E402
import storage  # noqa: E402
from tui_controller import (  # noqa: E402
    TuiController, credential_status, list_pending_runs, preview_card,
)
from wuconfig import Config  # noqa: E402

SAMPLES = os.path.join(os.path.dirname(__file__), "samples")
M1 = os.path.join(SAMPLES, "marauder1.csv")
P1 = os.path.join(SAMPLES, "piglet1.csv")

LSBLK_FIXTURE = {
    "blockdevices": [
        {
            "name": "mmcblk0", "path": "/dev/mmcblk0", "type": "disk",
            "tran": "mmc", "rm": False, "hotplug": False, "fstype": None,
            "children": [
                {
                    "name": "mmcblk0p1", "path": "/dev/mmcblk0p1", "type": "part",
                    "fstype": "vfat", "label": "boot", "size": 268435456,
                    "mountpoint": "/boot/firmware", "rm": False,
                },
                {
                    "name": "mmcblk0p2", "path": "/dev/mmcblk0p2", "type": "part",
                    "fstype": "ext4", "label": "rootfs", "size": 32000000000,
                    "mountpoint": "/", "rm": False,
                },
            ],
        },
        {
            "name": "sda", "path": "/dev/sda", "type": "disk",
            "tran": "usb", "rm": True, "hotplug": True, "fstype": None,
            "children": [
                {
                    "name": "sda1", "path": "/dev/sda1", "type": "part",
                    "fstype": "vfat", "label": "WARDRIVE", "size": 31914983424,
                    "mountpoint": "/media/pi/WARDRIVE", "rm": True,
                },
            ],
        },
        {
            "name": "sdb", "path": "/dev/sdb", "type": "disk",
            "tran": "usb", "rm": True, "hotplug": True, "fstype": None,
            "children": [
                {
                    "name": "sdb1", "path": "/dev/sdb1", "type": "part",
                    "fstype": "exfat", "label": None, "size": 8000000000,
                    "mountpoint": None, "rm": True,
                },
            ],
        },
        {
            "name": "vda", "path": "/dev/vda", "type": "disk",
            "tran": "virtio", "rm": False, "fstype": "ext4",
            "mountpoint": "/", "size": 1000,
        },
    ]
}


class FakeCfg:
    def __init__(self, local_dir, wigle=True, wars=True):
        self.local_dir = local_dir
        self._wigle = wigle
        self._wars = wars

    def get(self, section, key):
        table = {
            ("archive", "local_dir"): self.local_dir,
            ("archive", "oncard_folder"): "archive",
            ("merge", "dedup"): "lines",
            ("wigle", "api_name"): "WigleUser" if self._wigle else "",
            ("wigle", "api_token"): "SECRET_WIGLE_TOKEN" if self._wigle else "",
            ("wdgowars", "api_key"): "SECRET_WDGOWARS_KEY" if self._wars else "",
        }
        return table.get((section, key), "")

    def getbool(self, section, key):
        if key == "gzip":
            return True
        if key == "enabled":
            return True
        return False

    def getint(self, section, key):
        return {
            "retention_runs": 0,
            "retention_mb": 500,
            "max_upload_mb": 55,
            "gzip_level": 1,
            "max_attempts": 10,
            "retries": 1,
        }.get(key, 0)

    def getlist(self, section, key):
        if key == "exclude_dirs":
            return ["archive", "combined"]
        if key == "required":
            return ["wigle"]
        return []


class FakeMount:
    def __init__(self, mapping=None):
        self.mapping = dict(mapping or {})
        self.mount_calls = []
        self.release_calls = []

    def find_mountpoint(self, devnode):
        return self.mapping.get(devnode)

    def ensure_mounted(self, devnode):
        self.mount_calls.append(devnode)
        mp = self.mapping.get(devnode)
        if not mp:
            raise PermissionError("need sudo to mount {}".format(devnode))
        return mp, True

    def release_mount(self, mountpoint, devnode=None, we_mounted=False,
                      was_mounted=False):
        self.release_calls.append(mountpoint)
        return True

    def is_dir(self, path):
        return os.path.isdir(path)


def _card_dir(sample=M1, name="wardrive_0.log"):
    base = tempfile.mkdtemp()
    shutil.copy(sample, os.path.join(base, name))
    return base


def test_parse_lsblk_usb_only():
    parts = devices.parse_lsblk(LSBLK_FIXTURE)
    paths = [p.path for p in parts]
    assert "/dev/sda1" in paths
    assert "/dev/sdb1" in paths
    assert "/dev/mmcblk0p1" not in paths
    assert "/dev/mmcblk0p2" not in paths
    assert "/dev/vda" not in paths
    mounted = [p for p in parts if p.path == "/dev/sda1"][0]
    assert mounted.mounted
    assert mounted.label == "WARDRIVE"
    assert mounted.fstype == "vfat"
    assert mounted.mountpoint == "/media/pi/WARDRIVE"
    unmounted = [p for p in parts if p.path == "/dev/sdb1"][0]
    assert not unmounted.mounted
    assert unmounted.fstype == "exfat"


def test_list_usb_partitions_injectable():
    parts = devices.list_usb_partitions(lsblk_json=LSBLK_FIXTURE)
    assert len(parts) == 2


def test_format_size():
    assert devices.format_size(512) == "512B"
    assert devices.format_size(2048).endswith("K")


def test_credential_status_hides_secrets():
    cfg = FakeCfg(tempfile.mkdtemp(), wigle=True, wars=False)
    status = credential_status(cfg)
    blob = str(status)
    assert "SECRET_WIGLE_TOKEN" not in blob
    assert "SECRET_WDGOWARS_KEY" not in blob
    assert status["wigle"]["label"] == "configured"
    assert status["wdgowars"]["label"] == "missing"
    assert status["wigle"]["configured"] is True
    assert status["wdgowars"]["configured"] is False


def test_preview_marauder_log():
    card = _card_dir()
    preview = preview_card(card, ["archive", "combined"])
    assert preview["count"] == 1
    assert preview["device"] == "marauder"
    assert preview["version"] == "1.4"
    assert "Marauder" in preview["device_label"]
    assert preview["total_bytes"] > 0


def test_preview_piglet():
    card = _card_dir(P1, "piglet.csv")
    preview = preview_card(card, ["archive"])
    assert preview["device"] == "piglet"
    assert preview["version"] == "1.6"


def test_controller_scan_manual_path():
    card = _card_dir()
    archive = tempfile.mkdtemp()
    ctl = TuiController(FakeCfg(archive), mount_ops=FakeMount(),
                        list_devices=lambda: [])
    ctl.set_manual_path(card)
    snap = ctl.snapshot()
    assert snap["preview"]["count"] == 1
    assert snap["preview"]["device"] == "marauder"
    assert "SECRET" not in str(snap["creds"])


def test_dry_run_leaves_originals_and_merges():
    card = _card_dir()
    archive = tempfile.mkdtemp()
    original = os.path.join(card, "wardrive_0.log")
    ctl = TuiController(FakeCfg(archive), mount_ops=FakeMount(),
                        list_devices=lambda: [])
    ctl.set_manual_path(card)
    result = ctl.run_job_sync(dry_run=True, upload=False)
    assert result is not None
    assert os.path.exists(original), "dry-run must not move originals"
    assert os.path.isdir(os.path.join(result["archive_dir"], "sources"))
    meta = storage.load_meta(result["archive_dir"])
    assert meta["dry_run"] is True
    assert meta.get("parts")
    snap = ctl.snapshot()
    assert snap["stage"] == "done"


def test_process_archives_originals_on_card():
    card = _card_dir()
    archive = tempfile.mkdtemp()
    original = os.path.join(card, "wardrive_0.log")
    mounts = FakeMount()
    ctl = TuiController(FakeCfg(archive), mount_ops=mounts,
                        list_devices=lambda: [])
    ctl.set_manual_path(card)
    result = ctl.run_job_sync(dry_run=False, upload=False)
    assert result is not None
    assert not os.path.exists(original), "originals should move into on-card archive"
    archived = os.listdir(os.path.join(card, "archive"))
    assert archived, "on-card archive stamp dir missing"
    copied = os.path.join(result["archive_dir"], "sources", "wardrive_0.log")
    assert os.path.exists(copied)
    snap = ctl.snapshot()
    assert snap["safe_to_remove"] is True
    assert "Safe to remove" in snap["safe_message"]


def test_already_mounted_device_is_not_remounted():
    card = _card_dir()
    archive = tempfile.mkdtemp()
    part = devices.Partition(
        name="sda1", path="/dev/sda1", size_bytes=1000, label="WARDRIVE",
        fstype="vfat", mountpoint=card, tran="usb", removable=True, hotplug=True)
    mounts = FakeMount(mapping={"/dev/sda1": card})
    ctl = TuiController(FakeCfg(archive), mount_ops=mounts,
                        list_devices=lambda: [part])
    preview = ctl.scan()
    assert preview["count"] == 1
    assert mounts.mount_calls == [], "already-mounted volumes must not be remounted"
    result = ctl.run_job_sync(dry_run=True, upload=False)
    assert result is not None
    assert mounts.mount_calls == []


def test_unmounted_without_permission_sets_error():
    archive = tempfile.mkdtemp()
    part = devices.Partition(
        name="sdb1", path="/dev/sdb1", size_bytes=1000, label="",
        fstype="vfat", mountpoint="", tran="usb", removable=True)
    mounts = FakeMount(mapping={})  # ensure_mounted raises PermissionError
    ctl = TuiController(FakeCfg(archive), mount_ops=mounts,
                        list_devices=lambda: [part])
    preview = ctl.scan()
    assert preview is None
    snap = ctl.snapshot()
    assert snap["stage"] == "error"
    assert "sudo" in snap["error"] or "mount" in snap["error"].lower()


def test_pending_runs_listed():
    archive = tempfile.mkdtemp()
    storage.update_meta(os.path.join(archive, "marauder", "20260101-000000"),
                        {"stamp": "20260101-000000", "device": "marauder",
                         "upload_complete": False, "attempts": 2})
    storage.update_meta(os.path.join(archive, "piglet", "20260102-000000"),
                        {"stamp": "20260102-000000", "device": "piglet",
                         "upload_complete": True})
    pending = list_pending_runs(archive)
    assert len(pending) == 1
    assert pending[0]["device"] == "marauder"
    ctl = TuiController(FakeCfg(archive), list_devices=lambda: [])
    snap = ctl.snapshot()
    assert snap["archive"]["pending"] == 1
    assert len(snap["pending"]) == 1


def test_pending_backfill_when_second_uploader_is_configured():
    archive = tempfile.mkdtemp()
    part = "wardrive_marauder_20260101-000000.csv.gz"
    storage.update_meta(os.path.join(archive, "marauder", "20260101-000000"), {
        "stamp": "20260101-000000", "device": "marauder",
        "parts": [part], "sources": ["wardrive_0.log"],
        "uploads": {part: {"wdgowars": {"ok": True}}},
        "attempts": 10, "upload_complete": True,
    })
    storage.update_meta(os.path.join(archive, "marauder", "20260102-000000"), {
        "stamp": "20260102-000000", "device": "marauder",
        "parts": [part], "sources": ["wardrive_0.log"],
        "uploads": {}, "upload_complete": False, "dry_run": True,
    })
    # Both services configured: the finished wdgowars-only run needs WiGLE.
    pending = list_pending_runs(archive, FakeCfg(archive, wigle=True, wars=True))
    assert len(pending) == 1
    assert pending[0]["stamp"] == "20260101-000000"
    # Only wdgowars configured: that run already succeeded there, and the
    # dry-run archive is never queued for a live upload.
    pending_wars = list_pending_runs(archive, FakeCfg(archive, wigle=False, wars=True))
    assert pending_wars == []
    ctl = TuiController(FakeCfg(archive, wigle=True, wars=True), list_devices=lambda: [])
    snap = ctl.snapshot()
    assert snap["archive"]["pending"] == 1
    assert len(snap["pending"]) == 1


def test_partial_credentials_do_not_block_upload():
    card = _card_dir()
    archive = tempfile.mkdtemp()
    ctl = TuiController(FakeCfg(archive, wigle=False, wars=True),
                        mount_ops=FakeMount(), list_devices=lambda: [])
    ctl.set_manual_path(card)
    assert ctl.start_process() is True
    deadline = time.time() + 5
    while ctl.snapshot()["busy"] and time.time() < deadline:
        time.sleep(0.05)
    snap = ctl.snapshot()
    assert not snap["busy"]
    assert "missing credentials" not in (snap["error"] or "")
    assert snap["stage"] != "error"
    assert any("wigle" in line and "backfill" in line for line in snap["log"])


def test_zero_credentials_refuse_upload():
    archive = tempfile.mkdtemp()
    ctl = TuiController(FakeCfg(archive, wigle=False, wars=False),
                        list_devices=lambda: [])
    assert ctl.start_process() is False
    snap = ctl.snapshot()
    assert snap["stage"] == "error"
    assert "no uploaders configured" in snap["error"]


def test_display_null_without_i2c():
    backend = display.make_backend()
    # On this CI/dev box there is typically no I2C; either way make_backend
    # must return a usable backend and never raise.
    assert hasattr(backend, "show")
    if not display.i2c_bus_present():
        assert isinstance(backend, display.NullBackend)


def test_config_user_fallback(tmp_path=None):
    user_cfg = tempfile.mkdtemp()
    path = os.path.join(user_cfg, "config.ini")
    with open(path, "w") as f:
        f.write("[archive]\nlocal_dir = /tmp/wardrive-test-archive\n")
    old = os.environ.get("WARDRIVE_CONFIG")
    os.environ["WARDRIVE_CONFIG"] = path
    try:
        cfg = Config()
        assert cfg.path == path
        assert cfg.get("archive", "local_dir") == "/tmp/wardrive-test-archive"
    finally:
        if old is None:
            os.environ.pop("WARDRIVE_CONFIG", None)
        else:
            os.environ["WARDRIVE_CONFIG"] = old


def test_main_help_includes_tui():
    import subprocess
    main_py = os.path.join(os.path.dirname(__file__), "..", "src", "main.py")
    proc = subprocess.run(
        [sys.executable, main_py, "--help"],
        check=True, capture_output=True, text=True)
    assert "--tui" in proc.stdout
    assert "--once" in proc.stdout
    assert "--dry-run" in proc.stdout
    assert "--test-display" in proc.stdout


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
