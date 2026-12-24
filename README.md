# Wardrive Uploader

A standalone, plug-and-walk-away appliance built on a **Raspberry Pi Zero W** with a
**Pimoroni Scroll pHAT**. Insert an SD card full of wardrive logs, and it automatically
finds them, merges + compresses them, uploads to **WiGLE** and **wdgowars**, and archives
the originals — all signalled live on the little LED matrix. No keyboard, no monitor, no menu.

**Plug card in → wait a few seconds → unplug when it shows the ⬆ (safe to remove).** The
merge and uploads finish on their own in the background, with the card already out.

Prefer a keyboard? An **SSH terminal UI** (`--tui`) does the same discover / archive / merge /
upload flow on a Cardputer Zero or any Linux box with a USB SD reader — no Scroll pHAT, no
I²C, and no systemd appliance required. See [SSH TUI](#ssh-tui-cardputer-zero--no-scroll-phat).

## Features

- **Minimal card time** — while the card is in, it only copies the logs off and archives the
  originals (an instant rename), then says "safe to remove." Merge + upload happen after.
- **Fast, low-memory merge** — streaming line-dedup, sized for a 512 MB Zero W.
- **gzip + smart splitting** — uploads are gzipped (`~6–8×`) and capped per file, so even a
  200 MB capture is usually a single upload per service.
- **Parallel uploads** to WiGLE + wdgowars, **resumable** across failures and reboots
  (per-part, per-service status tracked on disk). Add a service's API keys later
  and already-archived runs **backfill** that service automatically.
- **Live status** on the Scroll pHAT, plus an **idle ticker** showing local archive stats
  (total networks captured, runs, last run) — no network calls.
- **Two copies of every run** — archived on the card *and* permanently on the Pi.
- **One-command install** + systemd service; runs headless on boot.
- **SSH TUI** (`--tui`) for Cardputer Zero and other Linux boxes with no Scroll pHAT.

---

## What you need

| Item | Notes |
|------|-------|
| Raspberry Pi Zero W | ARMv6, runs Raspberry Pi OS **Bookworm or Trixie 32‑bit** |
| Pimoroni Scroll pHAT | [Adafruit #3017](https://www.adafruit.com/product/3017) — 11×5 **white** LEDs (no color) |
| USB SD‑card reader | Plugs into the Pi's data **micro‑USB OTG** port (with an OTG adapter) |
| Wi‑Fi | 2.4 GHz network the Pi can reach to upload |
| WiGLE account | API token from <https://wigle.net/account> |
| wdgowars account | API key from <https://wdgwars.pl/profile> *(optional / non‑blocking)* |

Works with WiGLE‑CSV cards from an **ESP32 Marauder** (WigleWifi‑1.4) and a **Piglet**
(WigleWifi‑1.6). Use **one card at a time** — one device per card.

---

## Wiring

1. Seat the **Scroll pHAT** on the Pi's 40‑pin GPIO header (it uses I²C).
2. Plug the **USB SD‑card reader** into the Pi's **data** micro‑USB port (the inner one,
   via a micro‑USB‑OTG → USB‑A adapter).
3. Power the Pi from the **PWR** micro‑USB port.

Uploads go over the Pi's built‑in Wi‑Fi, so the single USB port is dedicated to the card
reader.

---

## Install

```bash
ssh <user>@wardrive-uploader.local
git clone https://github.com/drdray1/wardrive-uploader.git
cd wardrive-uploader
sudo ./install.sh
```

The runtime is a Rust binary. Python sources remain in `src/` until the Pi and Mac hardware
checklist has passed; do not run the old Python service and the new binary against the same
archive at the same time.

The installer is idempotent: it installs a prebuilt binary from `dist/` (or builds one with
`--from-source`), enables I²C, disables desktop auto-mount of USB storage, creates the config
and archive directory, and installs + starts the systemd service. It prompts for your
WiGLE / wdgowars keys (you can skip and edit later). **If it enables I²C for the first time,
reboot once** so the display lights up:

```bash
sudo reboot
```

---

## SSH TUI (Cardputer Zero / no Scroll pHAT)

Use this path when you SSH into an arm64 Linux device or a Mac, plug in a USB SD-card dongle,
and want an interactive menu. The TUI works in a normal SSH session, including modest
terminal sizes.

It does **not** need a Scroll pHAT, I²C, disabled desktop automount, or the background
systemd service.

### Cardputer Zero setup

```bash
ssh <user>@cardputer-zero.local
git clone https://github.com/drdray1/wardrive-uploader.git
cd wardrive-uploader

# User install: binary + ~/.config/wardrive-uploader/config.ini
./install.sh --tui-only --from-source

# Or system-wide config at /etc/wardrive-uploader (still no I2C / systemd):
# sudo ./install.sh --tui-only
# --no-appliance is an alias for --tui-only
```

`--tui-only` skips I²C enable, the USB automount udev rule, Scroll pHAT packages, and the
systemd unit. Desktop automount under `/media/...` or `/run/media/...` is fine: the TUI
reuses an existing mount and does not mount the same card twice.

Linux TUI installs still need `exfatprogs` for exFAT cards. macOS reads FAT and exFAT itself.

### Run the TUI

```bash
# Card already auto-mounted (typical desktop / Cardputer / Mac session):
wardrive-uploader --tui

# Need to mount an unmounted partition:
sudo wardrive-uploader --tui

# Start on a known mountpoint:
wardrive-uploader --tui --path /media/$USER/WARDRIVE

# Pending runs, last result, and whether credentials are configured:
wardrive-uploader status
```

User installs read `~/.config/wardrive-uploader/config.ini` when `/etc/wardrive-uploader/config.ini`
is absent. `WARDRIVE_CONFIG` overrides both.

### TUI keys

| Key | Action |
|-----|--------|
| `r` | Refresh USB / removable volumes |
| `j` / `k` or arrows | Select a partition |
| `Enter` / `s` | Scan the selection and preview WiGLE files |
| `p` | Type a mounted path instead of a device node |
| `d` | Dry run: copy + merge locally; leave originals on the card; no upload |
| `u` | Process & upload: copy, archive originals into `oncard_folder`, sync/unmount, then merge + gzip + upload |
| `t` | Retry pending / failed uploads |
| `q` | Quit (pending uploads resume the next time the TUI starts) |

The header shows whether WiGLE and wdgowars credentials are **configured** or **missing**
(never the key values), plus local archive stats and any pending runs. After a successful
process run the TUI prints **Safe to remove card** once the volume is synced and unmounted.
If unmount needs extra permission, it tells you to eject first.

Stages: Scanning → Copying → Safe to remove → Merging → Uploading (progress bar) → Done/Error,
with per-service WiGLE vs wdgowars results and a live log pane.

The original appliance flags (`--once`, `--dry-run`, `--test-display`, and the systemd
service) are unchanged.

---

## Configure

Secrets live only in `/etc/wardrive-uploader/config.ini` (mode `600`) — never in this repo.

- **WiGLE token:** <https://wigle.net/account> → *Show my token* → copy **API Name** and
  **API Token** into the `[wigle]` section.
- **wdgowars key:** <https://wdgwars.pl/profile> → *Generate API key* → put it in `[wdgowars]`.

Key options (see `config.example.ini` for the full list):

| Option | Meaning |
|--------|---------|
| `[upload] required` | Uploaders that **must** succeed **when configured** (default `wigle`; wdgowars is best‑effort). Blank keys are skipped, not a failure. |
| `[upload] max_upload_mb` / `gzip` / `gzip_level` | Per‑file cap (default 55), gzip on/off (default on, caps the *compressed* size), and gzip level 1–9 (default 6 — the speed/size sweet spot on ARMv6). |
| `[upload] retries` / `max_attempts` | Per‑pass retries (default 3) and background retry passes before giving up (default 10). |
| `[merge] dedup` | `lines` (fast exact‑line, default), `none` (concatenate), or `fields` (MAC+FirstSeen, smallest/slowest). |
| `[wdgowars] min_interval_seconds` | Cooldown the uploader waits between wdgowars uploads (default 60). |
| `[archive] oncard_folder` | Folder created on the card for uploaded originals (default `archive`). |
| `[archive] local_dir` | Permanent copy kept on the Pi (default `/var/lib/wardrive-uploader/archive`). |
| `[archive] retention_runs` / `retention_mb` | Prune oldest local runs so the Pi never fills up. Each is independent; `0` = unlimited (default prunes by total size only). |
| `[display] brightness` / `rotate` | Panel brightness (0–255, scales the whole UI) and `180` if mounted upside‑down. |
| `[stats] enabled` / `refresh_minutes` | Scroll local archive stats (networks/runs/last) when idle (default on; also refreshes after each run). |

> wdgowars uses its documented REST API (`POST /api/upload-csv`, header `X-API-Key`, field
> `file`, 60 MB cap, `.gz` accepted). It's non‑blocking by default, so even if it has a hiccup
> WiGLE still succeeds and your logs are safe in the archives.

You can leave either service's keys blank. As long as **one** enabled uploader has
credentials, uploads go to that service and the log notes the one that was skipped.
When you add the missing keys later (no need to flip `enabled` or edit `required`),
the next launch — or `t` in the TUI — backfills every archived run that service
hasn't successfully uploaded yet. A service that already succeeded is not sent
again. Dry-run archives stay local and are not queued for a live upload.

---

## Usage

1. Power the Pi. When idle it scrolls your stats (or a dim dot if stats are off/unavailable).
2. Insert a card. The card is only needed for a few seconds — long enough to copy
   the logs off and archive the originals. Then it shows the **eject ⬆** and the
   rest (merge + upload) happens in the background while the card is already out.

| State | Scroll pHAT shows | Card needed? |
|-------|-------------------|:---:|
| Idle / waiting | Scrolls local archive stats (e.g. `NETS 2239616  RUNS 9  LAST 26053`), or a dim dot if stats are off | — |
| Scanning card | Dot circling a ring | yes |
| Copying logs off | Bright comet sweeping right | yes |
| **Safe to remove** | Steady **⬆** arrow, gentle pulse | **pull it now** |
| Merging (background) | Dots growing 1→2→3 | no |
| Uploading (background) | **Progress bar** filling left→right | no |
| ✅ Success | Bright **✓** + side bars (see below) | no |
| ❌ Upload failed | Bright **✗** + side bars; auto‑retries | no |
| No logs found | Dim steady centre dash | — |

**Which service uploaded?** On the ✓/✗ result, the two edge columns are per‑service
flags: **left edge lit = WiGLE OK**, **right edge lit = wdgowars OK**. So ✓ with both
edges lit = both succeeded; ✓ with only the left edge = WiGLE went up but wdgowars
didn't (it'll keep retrying in the background).

3. As soon as you see the **⬆**, pull the card and insert the next one — you don't
   have to wait for the upload. Originals are archived on the card *before* upload,
   so a failed upload never strands your logs; it just retries (every 10 min, and on
   reboot) until it succeeds or hits `max_attempts`.

---

## Where your files go

- **On the card:** uploaded originals are moved to `…/archive/<UTC-timestamp>/`, leaving the
  wardrive folder empty.
- **On the Pi:** a permanent copy of the originals (`sources/`) + the merged part file(s) + a
  `meta.json` (device, version, row counts, per‑part upload results) under
  `/var/lib/wardrive-uploader/archive/<device>/<ts>/`.
- **Logs:** `journalctl -u wardrive-uploader -f`

---

## Updating

```bash
cd wardrive-uploader
git pull
sudo ./install.sh --from-source
sudo systemctl restart wardrive-uploader
```

---

## Troubleshooting

| Symptom | Fix |
|---------|-----|
| Display stays dark | `i2cdetect -y 1` should show `74`. If not, enable I²C (`sudo raspi-config`) and **reboot**. |
| `scrollphat` import error | Harmless — the built‑in `smbus2` fallback driver takes over. Status still shows. |
| Card not detected / won't mount | Ensure it's FAT32/exFAT/ext4; `exfatprogs` is installed by the installer. Check `dmesg`. |
| "No logs found" but logs are there | It matches `.csv`/`.wiglecsv`/`.log` with a `WigleWifi-` first line. Logs inside `archive/` or `combined/` (or `[scan] exclude_dirs`) are skipped by design. |
| Uploads fail with auth error | Re‑check WiGLE API **name + token** in `/etc/wardrive-uploader/config.ini`. |
| `413 Payload Too Large` | Uploads are gzipped + capped at `[upload] max_upload_mb` (55) and auto‑split; if it still trips, lower that value. |
| wdgowars `429` / cooldown | Expected — it self‑paces `min_interval_seconds` (default 60) between uploads. |
| Uploads fail, clock looks wrong | Zero W has no RTC — give it a minute on Wi‑Fi to sync NTP (`timedatectl`). |
| Want to test without a card | `sudo wardrive-uploader --test-display` cycles every status. |
| Dry run a real card | `sudo wardrive-uploader --dry-run /dev/sda1` (no upload, no archive). |
| Check pending uploads | `wardrive-uploader status` (never prints API keys). |
| TUI: card unmounted and not root | Re-run with `sudo`, or mount the card first (`/media` / `/run/media` is reused as-is). |
| TUI: no Scroll pHAT / I²C | Expected on Cardputer Zero. `--tui` never opens I²C; appliance mode falls back to a no-op display. |
| Want TUI only, no appliance | `./install.sh --tui-only` (or `--no-appliance`). Does not enable I²C or install systemd. |

---

## How it works

```
 CARD MOUNTED (seconds)                    BACKGROUND (card already removed)
┌───────────────────────────────┐        ┌──────────────────────────────────────┐
│ MOUNT ▶ DISCOVER ▶ COPY to Pi  │        │ MERGE ▶ UPLOAD(WiGLE+wdgowars,retry)  │
│        ▶ archive on card       │──────▶ │   ▶ update meta ▶ ✓/✗                  │
│        ▶ unmount ▶ ⬆ SAFE      │ enqueue│   (retries every 10 min + on reboot)  │
└───────────────────────────────┘        └──────────────────────────────────────┘
```

- **Discovery** scans the whole card for `.csv` / `.wiglecsv` / `.log` files whose first line
  starts with `WigleWifi-` (Marauder writes `wardrive_*.log`), so it finds logs regardless of
  folder. OS metadata/trash dirs and macOS `._` sidecar files are ignored automatically.
- **Card time is minimized**: while mounted it only *copies* the logs to the Pi and
  moves the originals into the on‑card `archive/` (an instant same‑filesystem rename),
  then unmounts and tells you it's safe to remove. The slow **merge and upload run
  afterwards**, off‑card.
- **Merge** streams the logs together, de‑duping (default `[merge] dedup = lines`: drop
  byte‑identical rows, fast + constant‑memory; or `none`/`fields`), then writes **gzipped,
  size‑capped parts** (`.csv.gz`, default ≤55 MB each — wdgowars caps at 60 MB, WiGLE at
  ~180 MiB; both accept gzip). gzip shrinks WiGLE CSV ~6–8×, so a typical capture — even a
  200 MB one — fits in **a single part / single upload**. Marauder writes WigleWifi‑1.4 and
  Piglet 1.6; one card = one device so no mixing (a 1.4→1.6 normalizer exists for safety).
- **Uploads** run the two services **in parallel** (one thread each). wdgowars enforces a
  cooldown, so its thread self‑paces (`[wdgowars] min_interval_seconds`, default 60) — only
  relevant when a capture is big enough to need multiple parts. Per‑part, per‑service success
  is tracked in `meta.json`, so retries only re‑send what actually failed.
- **Durable uploads**: each run's status is tracked in `meta.json`. Failed/incomplete
  uploads are re‑queued automatically (periodically and on reboot) until they succeed
  or hit `max_attempts`, so a flaky network never loses data. Attempts are counted
  **per uploader**, so adding WiGLE keys after a wdgowars-only run (or the reverse)
  backfills just the new service — an older `upload_complete: true` or a used-up
  `attempts` counter does not block it, and the service that already returned
  `ok: true` is not uploaded again.

Run the offline tests with `cargo test`. The older Python tests remain available with
`python3 tests/test_merge.py`, `python3 tests/test_tui.py`, and `python3 tests/test_upload.py`
until the Python sources are removed.

Release binaries are built for `arm-unknown-linux-gnueabihf` (Pi Zero W),
`aarch64-unknown-linux-gnu`, `aarch64-apple-darwin`, and `x86_64-apple-darwin`.
The Pi binary must report `Tag_CPU_arch: v6` and must not require a glibc newer than
Bookworm's 2.36. Hardware checks on a real Pi Zero W and a Mac are still required
before calling a release done.

---

## Credits / License

Built for archiving wardrive logs from ESP32 Marauder and Piglet devices.
Uploads to [WiGLE](https://wigle.net) and [wdgowars](https://wdgwars.pl).
Licensed under the MIT License — see [LICENSE](LICENSE).
