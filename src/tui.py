"""Interactive curses TUI for wardrive-uploader (SSH / Cardputer Zero friendly).

Stdlib curses only - no extra packages, works on modest terminals over SSH.
"""
import curses
import logging
import sys

from tui_controller import (
    ListLogHandler, LocalDirConfig, STAGE_COPYING, STAGE_DONE, STAGE_ERROR,
    STAGE_IDLE, STAGE_MERGING, STAGE_NONE, STAGE_SAFE_REMOVE, STAGE_SCANNING,
    STAGE_UPLOADING, StatusDisplay, TuiController, resolve_local_dir,
)

log = logging.getLogger("wardrive.tui")

HELP = "r refresh  j/k select  enter scan  p path  d dry-run  u upload  t retry  q quit"


def run_tui(cfg, initial_path=None):
    if not sys.stdin.isatty() or not sys.stdout.isatty():
        sys.stderr.write("TUI mode needs a terminal (SSH with a TTY).\n")
        return 2

    from upload_manager import UploadManager

    cfg = LocalDirConfig(cfg, resolve_local_dir(cfg))
    controller = TuiController(cfg)
    display = StatusDisplay(controller)
    manager = UploadManager(cfg, display)
    controller.manager = manager

    handler = ListLogHandler(controller)
    handler.setFormatter(logging.Formatter("%(levelname)s %(name)s: %(message)s"))
    root = logging.getLogger()
    # Keep curses clean: capture logs into the pane instead of stderr.
    for h in list(root.handlers):
        root.removeHandler(h)
    root.addHandler(handler)
    root.setLevel(logging.INFO)

    if initial_path:
        controller.set_manual_path(initial_path)
    elif controller.devices:
        controller.scan()

    try:
        curses.wrapper(lambda stdscr: _loop(stdscr, controller))
    finally:
        root.removeHandler(handler)
        logging.basicConfig(
            level=logging.INFO,
            format="%(asctime)s %(levelname)s %(name)s: %(message)s",
        )
    return 0


def _loop(stdscr, controller):
    curses.curs_set(0)
    stdscr.nodelay(True)
    stdscr.timeout(150)
    if curses.has_colors():
        curses.start_color()
        curses.use_default_colors()
        curses.init_pair(1, curses.COLOR_GREEN, -1)
        curses.init_pair(2, curses.COLOR_YELLOW, -1)
        curses.init_pair(3, curses.COLOR_RED, -1)
        curses.init_pair(4, curses.COLOR_CYAN, -1)

    path_mode = False
    path_buf = ""

    while True:
        snap = controller.snapshot()
        _draw(stdscr, snap, path_mode, path_buf)
        try:
            ch = stdscr.getch()
        except curses.error:
            ch = -1
        if ch == -1:
            continue
        if path_mode:
            path_mode, path_buf = _handle_path_key(ch, path_buf, controller)
            continue
        if ch in (ord("q"), ord("Q"), 27):
            if snap["busy"] or (controller.manager and controller.manager.is_active()):
                controller.append_log(
                    "upload still running; pending runs resume next launch")
            break
        if ch in (ord("r"), ord("R"), curses.KEY_F5):
            controller.refresh_devices()
            controller.scan()
        elif ch in (curses.KEY_UP, ord("k"), ord("K")):
            controller.move_selection(-1)
        elif ch in (curses.KEY_DOWN, ord("j"), ord("J")):
            controller.move_selection(1)
        elif ch in (curses.KEY_ENTER, 10, 13, ord("s"), ord("S")):
            controller.scan()
        elif ch in (ord("p"), ord("P")):
            path_mode = True
            path_buf = snap.get("manual_path") or ""
        elif ch in (ord("d"), ord("D")):
            if not snap["busy"]:
                controller.start_dry_run()
        elif ch in (ord("u"), ord("U")):
            if not snap["busy"]:
                controller.start_process()
        elif ch in (ord("t"), ord("T")):
            controller.retry_pending()
        elif ch == curses.KEY_RESIZE:
            stdscr.clear()


def _handle_path_key(ch, buf, controller):
    if ch in (27,):  # Esc
        return False, ""
    if ch in (curses.KEY_ENTER, 10, 13):
        controller.set_manual_path(buf)
        return False, ""
    if ch in (curses.KEY_BACKSPACE, 127, 8):
        return True, buf[:-1]
    if 32 <= ch < 127:
        return True, buf + chr(ch)
    return True, buf


def _draw(stdscr, snap, path_mode, path_buf):
    stdscr.erase()
    height, width = stdscr.getmaxyx()
    width = max(1, width)
    height = max(1, height)

    def put(y, x, text, attr=0):
        if y < 0 or y >= height:
            return
        text = text if text is not None else ""
        try:
            stdscr.addnstr(y, x, text, max(0, width - x - 1), attr)
        except curses.error:
            pass

    bold = curses.A_BOLD
    green = curses.color_pair(1) if curses.has_colors() else 0
    yellow = curses.color_pair(2) if curses.has_colors() else 0
    red = curses.color_pair(3) if curses.has_colors() else 0
    cyan = curses.color_pair(4) if curses.has_colors() else 0

    creds = snap["creds"]
    header = "Wardrive TUI   WiGLE:{}  wdgowars:{}".format(
        creds["wigle"]["label"], creds["wdgowars"]["label"])
    put(0, 0, header[: width - 1], bold | cyan)

    arch = snap["archive"]
    stats_line = "Archive NETS {nets}  RUNS {runs}  LAST {last}  PENDING {pending}".format(
        **arch)
    put(1, 0, stats_line, 0)

    y = 2
    put(y, 0, "USB / removable volumes  (r refresh)", bold)
    y += 1
    devices = snap["devices"]
    max_dev_rows = 4 if height >= 20 else 2
    if not devices:
        put(y, 0, "  (none found - plug in a USB SD reader, or press p for a path)")
        y += 1
    else:
        start = 0
        if snap["selected"] >= max_dev_rows:
            start = snap["selected"] - max_dev_rows + 1
        for i, dev in enumerate(devices[start:start + max_dev_rows]):
            idx = start + i
            mark = ">" if idx == snap["selected"] and not snap["manual_path"] else " "
            mount = dev["mountpoint"] if dev["mounted"] else "unmounted"
            line = "{m} {path}  {label}  {size}  {fs}  {mount}".format(
                m=mark, path=dev["path"], label=dev["label"] or "-",
                size=dev["size"], fs=dev["fstype"] or "?", mount=mount)
            attr = curses.A_REVERSE if mark == ">" else 0
            put(y, 0, line, attr)
            y += 1

    if snap["manual_path"]:
        put(y, 0, "Path: {}".format(snap["manual_path"]), yellow)
        y += 1

    preview = snap["preview"]
    put(y, 0, "Card preview", bold)
    y += 1
    if preview:
        put(y, 0, "  {count} file(s)  {total_human}  {device_label}".format(**preview))
        y += 1
        file_rows = 3 if height >= 22 else 1
        for item in preview.get("files", [])[:file_rows]:
            put(y, 2, item["name"])
            y += 1
        extra = preview["count"] - file_rows
        if extra > 0:
            put(y, 2, "... {} more".format(extra))
            y += 1
    else:
        put(y, 0, "  (press Enter to scan the selected volume)")
        y += 1

    stage = snap["stage"]
    stage_attr = bold
    if stage == STAGE_ERROR:
        stage_attr |= red
    elif stage in (STAGE_DONE, STAGE_SAFE_REMOVE):
        stage_attr |= green
    elif stage in (STAGE_UPLOADING, STAGE_MERGING, STAGE_COPYING, STAGE_SCANNING):
        stage_attr |= yellow
    put(y, 0, "Stage: {}".format(_stage_label(stage)), stage_attr)
    y += 1
    put(y, 0, _bar(snap["progress"], min(30, width - 12)))
    y += 1

    results = snap.get("service_results") or {}
    wigle_r = results.get("wigle", "-")
    wars_r = results.get("wdgowars", "-")
    put(y, 0, "WiGLE: {}    wdgowars: {}".format(wigle_r, wars_r))
    y += 1

    if snap["safe_to_remove"] or snap["safe_message"]:
        msg = snap["safe_message"] or "Safe to remove card"
        put(y, 0, msg, bold | green)
        y += 1
    if snap["error"]:
        put(y, 0, "Error: {}".format(snap["error"]), red)
        y += 1

    pending = snap["pending"]
    if pending and y < height - 4:
        put(y, 0, "Pending uploads: {}  (t to retry)".format(len(pending)), yellow)
        y += 1

    # Log pane fills the rest, minus help/footer.
    footer_rows = 2 if not path_mode else 3
    log_top = y
    log_bottom = height - footer_rows
    if log_bottom > log_top:
        put(log_top, 0, "Log", bold)
        log_top += 1
        lines = snap["log"]
        avail = max(0, log_bottom - log_top)
        for i, line in enumerate(lines[-avail:]):
            put(log_top + i, 0, line)

    if path_mode:
        put(height - 2, 0, "Path: {}_".format(path_buf), yellow)
        put(height - 1, 0, "Enter to scan path, Esc to cancel")
    else:
        busy = "  [busy]" if snap["busy"] else ""
        put(height - 2, 0, HELP + busy, cyan)
        hint = "d=dry-run (no archive/upload)   u=copy, archive, merge, upload"
        put(height - 1, 0, hint)

    stdscr.refresh()


def _stage_label(stage):
    return {
        STAGE_IDLE: "Idle",
        STAGE_SCANNING: "Scanning",
        STAGE_COPYING: "Copying",
        STAGE_SAFE_REMOVE: "Safe to remove",
        STAGE_MERGING: "Merging",
        STAGE_UPLOADING: "Uploading",
        STAGE_DONE: "Done",
        STAGE_ERROR: "Error",
        STAGE_NONE: "No logs found",
    }.get(stage, stage)


def _bar(progress, width):
    width = max(8, width)
    filled = int(round(max(0.0, min(1.0, progress)) * width))
    pct = int(round(max(0.0, min(1.0, progress)) * 100))
    return "[{}{}] {:3d}%".format("#" * filled, "-" * (width - filled), pct)
