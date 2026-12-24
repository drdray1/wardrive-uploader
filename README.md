# Wardrive Uploader

`wardrive-uploader` copies WiGLE logs off an SD card, archives the originals, then merges, gzips, and uploads them to **WiGLE** and **wdgowars**. The card is only needed for the copy and the on-card archive. Merge and upload continue after the card is out.

The runtime is one Rust binary. Python sources remain in `src/` until the hardware checklist below has passed. Do not run the old Python service and this binary against the same archive at the same time.

Pick the section for the machine you are installing on:

- [Raspberry Pi Zero W](#raspberry-pi-zero-w) — automatic mode, boot service, optional Scroll pHAT
- [Cardputer Zero and other arm64 Linux](#cardputer-zero-and-arm64-linux) — SSH TUI
- [Mac](#mac) — TUI, or automatic LaunchAgent mode

Shared topics: [config](#config), [status](#status), [dry-run](#dry-run), and [hardware checks still outstanding](#hardware-checks-still-outstanding).

Works with WiGLE-CSV cards from an **ESP32 Marauder** (WigleWifi-1.4) and a **Piglet** (WigleWifi-1.6). Use one card at a time.

## What every install shares

The normal install uses a prebuilt binary. The installer looks for an executable at `dist/<artifact>`:

| Machine | Artifact in `dist/` |
|---------|---------------------|
| Pi Zero W, Raspberry Pi OS 32-bit | `wardrive-uploader-armv6-unknown-linux-gnueabihf` |
| Cardputer Zero or other arm64 Linux | `wardrive-uploader-aarch64-unknown-linux-gnu` |
| Mac, Apple Silicon | `wardrive-uploader-aarch64-apple-darwin` |
| Mac, Intel | `wardrive-uploader-x86_64-apple-darwin` |

`--from-source` builds `target/release/wardrive-uploader` with Cargo. Use that only for development. If neither the `dist/` artifact nor a release build is present, `install.sh` stops and says so.

The card stage is the same on every device: find `.csv`, `.wiglecsv`, and `.log` files whose first line starts with `WigleWifi-`, copy them into the local archive, record a size and SHA-256 for each copy, move the originals into the card's `archive/<UTC-timestamp>/` folder, then release the card. Merge and upload run afterward. A failed upload retries every 10 minutes and again on the next start. Blank API keys skip that service; adding the keys later backfills runs that service has not uploaded.

On start, the binary checks the config. An unreadable secrets file, a bad `archive.local_dir`, or a missing archive directory exits with a message that names the path. It does not print key values.

## Raspberry Pi Zero W

Automatic mode. The Pi boots, the service starts, and a card that is already in the reader is processed without being removed and inserted again.

### What you need

| Item | Notes |
|------|-------|
| Raspberry Pi Zero W | ARMv6, Raspberry Pi OS Bookworm or Trixie 32-bit |
| Pimoroni Scroll pHAT | Optional. 11×5 white LEDs, I²C address `0x74`. Without it, status goes to the journal. |
| USB SD-card reader | Data micro-USB port, with an OTG adapter |
| Wi-Fi | 2.4 GHz network the Pi can reach to upload |
| WiGLE account | API name and token from <https://wigle.net/account> |
| wdgowars account | API key from <https://wdgwars.pl/profile> (optional) |

### Wiring

1. Seat the Scroll pHAT on the 40-pin header if you are using one.
2. Plug the USB SD-card reader into the data micro-USB port.
3. Power the Pi from the PWR micro-USB port.

### Install

Copy the ARMv6 artifact to `dist/wardrive-uploader-armv6-unknown-linux-gnueabihf` and make it executable, then:

```bash
ssh <user>@wardrive-uploader.local
git clone https://github.com/drdray1/wardrive-uploader.git
cd wardrive-uploader
sudo ./install.sh
```

Development fallback, when you are building on the Pi or another machine:

```bash
sudo ./install.sh --from-source
```

`sudo ./install.sh` installs the binary at `/usr/local/bin/wardrive-uploader`, installs `exfatprogs` and `i2c-tools`, enables I²C, adds a udev rule so the desktop does not auto-mount USB storage, creates the config and archive directory, and enables the systemd unit. It keeps an existing config. It prompts for API keys only when it creates a new one. If it enables I²C for the first time, reboot once:

```bash
sudo reboot
```

The unit starts `/usr/local/bin/wardrive-uploader` with no arguments, as root, after `network-online.target` and `time-sync.target`. `Restart=always`.

### Use

1. Power the Pi. If a card is already in the reader, the service processes it at start.
2. Otherwise insert a card. Leave it in until the Scroll pHAT shows the up arrow, or until the journal says `SAFE TO REMOVE card`.
3. Pull the card. Merge and upload continue in the background.

| State | Scroll pHAT | Card needed? |
|-------|-------------|:---:|
| Idle | Scrolls local archive stats, or a dim dot if stats are off | — |
| Scanning | Dot circling a ring | yes |
| Copying | Comet sweeping right | yes |
| Safe to remove | Up arrow | pull it now |
| Merging | Dots growing 1→2→3 | no |
| Uploading | Progress bar | no |
| Success | Check, plus edge marks | no |
| Upload failed | X, plus edge marks; retries in the background | no |
| No logs found | Dim center dash | — |

On the success or error glyph, the left edge lit means WiGLE succeeded and the right edge lit means wdgowars succeeded.

The Zero has no RTC. The service can copy and archive a card before the clock is trusted, but it waits before the first upload. If the clock is still wrong, the journal says `clock is still wrong` and the run stays pending. It does not count that wait as a failed upload attempt.

`--test-display` cycles the panel states and exits:

```bash
sudo wardrive-uploader --test-display
```

### Paths and logs

- Config: `/etc/wardrive-uploader/config.ini` (mode `600`)
- Local archive: `/var/lib/wardrive-uploader/archive/<device>/<timestamp>/`
- On the card: originals move to `archive/<UTC-timestamp>/`
- Logs: `journalctl -u wardrive-uploader -f`
- Status: `wardrive-uploader status`

### Update and remove

```bash
cd wardrive-uploader
git pull
# Replace the file in dist/, or rebuild:
sudo ./install.sh --from-source
```

```bash
sudo ./uninstall.sh          # keeps config and archives
sudo ./uninstall.sh --purge  # removes them
```

Uninstall also removes the USB automount udev rule.

## Cardputer Zero and arm64 Linux

SSH TUI. No Scroll pHAT, no I²C, and no systemd service.

### Install

Copy `wardrive-uploader-aarch64-unknown-linux-gnu` into `dist/` and make it executable.

User install, no root:

```bash
ssh <user>@cardputer-zero.local
git clone https://github.com/drdray1/wardrive-uploader.git
cd wardrive-uploader
./install.sh --tui-only
```

System install, still without I²C, the automount rule, or systemd:

```bash
sudo ./install.sh --tui-only
```

`--no-appliance` is the same as `--tui-only`. Add `--from-source` to build instead of using `dist/`.

The user install writes `~/.local/bin/wardrive-uploader`, `~/.config/wardrive-uploader/config.ini`, and `~/.local/share/wardrive-uploader/archive`. The system TUI install writes `/usr/local/bin/wardrive-uploader` and uses `/etc/wardrive-uploader/config.ini` plus `/var/lib/wardrive-uploader/archive`.

Linux still needs `exfatprogs` for exFAT cards. A root `--tui-only` install installs that package. A user install does not run apt.

Desktop automount under `/media/...` or `/run/media/...` is fine. The TUI reuses an existing mount.

### Run

The TUI needs a terminal.

```bash
# User install:
~/.local/bin/wardrive-uploader --tui

# Card already mounted:
wardrive-uploader --tui

# Unmounted partition, if this user cannot mount it:
sudo wardrive-uploader --tui

# Start on a directory:
wardrive-uploader --tui --path /media/$USER/WARDRIVE
```

`--path` requires `--tui`.

| Key | Action |
|-----|--------|
| `r` | Refresh USB / removable volumes |
| `j` / `k` or arrows | Select a volume |
| `Enter` / `s` | Scan the selection and preview WiGLE files |
| `d` | Dry run: copy and merge locally; leave originals on the card; no upload |
| `u` | Copy, archive originals on the card, release the volume, then merge and upload |
| `t` | Retry pending uploads |
| `q` or Esc | Quit. Pending uploads resume the next time the TUI starts |

The header shows WiGLE and wdgowars as configured, missing, or disabled. It never prints the key values. After a process run, the TUI says the card is safe to remove only after the volume is released. If it cannot unmount, it tells you to eject first.

## Mac

macOS has no Scroll pHAT. Use the TUI when you want a menu, or the LaunchAgent when you want the Mac to handle a card on its own.

### TUI install and usage

Copy the matching Mac artifact into `dist/` and make it executable:

- Apple Silicon: `dist/wardrive-uploader-aarch64-apple-darwin`
- Intel: `dist/wardrive-uploader-x86_64-apple-darwin`

```bash
git clone https://github.com/drdray1/wardrive-uploader.git
cd wardrive-uploader
./install.sh --tui-only
~/.local/bin/wardrive-uploader --tui
```

`--from-source` is the development fallback. The user install writes:

- Binary: `~/.local/bin/wardrive-uploader`
- Config: `~/.config/wardrive-uploader/config.ini`
- Archive: `~/.local/share/wardrive-uploader/archive`

macOS mounts removable cards under `/Volumes`. The TUI lists those volumes, reuses a mount that is already there, and after a process run unmounts and ejects the card. The keys are the same as the Linux TUI. `--tui --path /Volumes/WARDRIVE` starts on a known volume.

`wardrive-uploader status` uses the same config search order as on Linux.

### Automatic LaunchAgent

Without `--tui-only`, `install.sh` on a Mac installs the user LaunchAgent. The installer refuses to do that unless it is run as root:

```bash
sudo ./install.sh
```

That copies the binary to `~/.local/bin/wardrive-uploader`, creates the user config and archive if they are missing, writes `~/Library/LaunchAgents/com.wardrive.uploader.plist`, and loads it. The agent runs the binary with no arguments, starts at login (`RunAtLoad`), and is kept alive.

At login the agent looks for a card that is already mounted. A card left in the reader is processed without being unplugged. Later inserts are picked up while the agent is running. A volume with no WiGLE logs is ignored and logged.

After a successful copy and on-card archive, the agent ejects the card. Only then does it log `SAFE TO REMOVE card` and post a notification with that meaning. If eject fails, it logs that the card is not safe to remove yet, and it does not send the safe notification.

Logs: `~/Library/Logs/wardrive-uploader.log`

Remove the agent, keeping config and archives:

```bash
./uninstall.sh
```

`./uninstall.sh --purge` also removes the user config and archive.

## Config

Search order:

1. `WARDRIVE_CONFIG`, if set
2. `/etc/wardrive-uploader/config.ini`, if that file exists
3. `~/.config/wardrive-uploader/config.ini`, if that file exists
4. Otherwise `/etc/wardrive-uploader/config.ini`, using built-in defaults

Secrets stay in the config file, mode `600`. See `config.example.ini` for every key.

- WiGLE: <https://wigle.net/account> → Show my token → `[wigle]` `api_name` and `api_token`
- wdgowars: <https://wdgwars.pl/profile> → `[wdgowars]` `api_key`

| Option | Meaning |
|--------|---------|
| `[upload] required` | Services that must succeed when they are configured. Default `wigle`. A configured service with blank keys is skipped, not failed. |
| `[upload] max_upload_mb` / `gzip` / `gzip_level` | Per-file cap (default 55), gzip on by default, gzip level default 6 |
| `[upload] retries` / `max_attempts` | Retries inside one pass (default 3) and background passes before giving up (default 10) |
| `[merge] dedup` | `lines` (default), `none`, or `fields` |
| `[wdgowars] min_interval_seconds` | Cooldown between wdgowars uploads (default 60) |
| `[archive] oncard_folder` | Folder on the card for originals (default `archive`) |
| `[archive] local_dir` | Permanent archive. Pi appliance default `/var/lib/wardrive-uploader/archive`. User installs rewrite this to `~/.local/share/wardrive-uploader/archive`. |
| `[archive] retention_runs` / `retention_mb` | Independent limits. `0` means unlimited. Default is size-only, 500 MB. |
| `[display] brightness` / `rotate` | Scroll pHAT brightness and `180` if the panel is upside down |
| `[stats] enabled` / `refresh_minutes` | Idle stats ticker. Default on, every 15 minutes. Local only. |

You can leave either service's keys blank. When you add them later, the next start, or `t` in the TUI, backfills runs that service has not uploaded. A service that already succeeded is not sent again.

## Status

```bash
wardrive-uploader status
```

Prints whether WiGLE and wdgowars are configured, missing, or disabled, the local archive counts, pending runs, and the last result. It does not print API names, tokens, or keys. The same startup config check runs first. An empty archive is a normal result.

## Dry-run

```bash
sudo wardrive-uploader --dry-run /dev/sda1
```

Copies the logs into the local archive and merges them. It does not move the originals on the card and does not upload. Dry-run archives are not queued for a later live upload.

`--once DEV` processes one device node, waits for the background upload, and exits.

## Troubleshooting

| Symptom | Fix |
|---------|-----|
| Installer says no prebuilt binary | Put the matching artifact in `dist/` and make it executable, or re-run with `--from-source`. |
| `archive directory is missing` | Create the directory named in the message, or re-run the installer. The binary does not create a missing archive directory at start. |
| Display stays dark | `i2cdetect -y 1` should show `74`. Enable I²C and reboot. With no panel, the service keeps running and logs status. |
| Card not detected on the Pi | Use FAT32, exFAT, or ext. The appliance installer installs `exfatprogs`. Check `dmesg`. |
| No logs found, but logs are there | The first line must start with `WigleWifi-`. Files under `archive/`, `combined/`, or `[scan] exclude_dirs` are skipped. macOS `._` files are skipped. |
| Upload auth error | Check the WiGLE API name and token, or the wdgowars key, in the config file for that install. |
| `413` | Lower `[upload] max_upload_mb`. |
| Clock still wrong on the Zero | Wait for NTP (`timedatectl`). The journal says `clock is still wrong` until the upload can start. |
| TUI says it needs a terminal | Run it over SSH with a TTY, or in a local terminal. |
| TUI cannot mount the card | On Linux, re-run with `sudo`, or mount the card first. On a Mac, `/Volumes` mounts are reused. |
| Mac automatic mode ignores the card | The agent skips a volume that has no WiGLE logs. |

## Hardware checks still outstanding

`cargo test` covers the offline behavior. These checks still need the real machines before a release is called done:

- Pi Zero W: boot with the service enabled and a card already inserted; Scroll pHAT states, including with the panel detached; pull the card at the safe-to-remove arrow; power loss during copy; boot with the clock unset; `wardrive-uploader status`
- Mac: TUI insert and eject; LaunchAgent with the card already mounted at login; `SAFE TO REMOVE card` in `~/Library/Logs/wardrive-uploader.log` and the notification; a failed eject must not say the card is safe
- Release binaries: the Pi artifact must be ARMv6 (`Tag_CPU_arch: v6`) and must not require a glibc newer than Bookworm's 2.36. Also ship the arm64 Linux, Apple Silicon, and Intel Mac artifacts.

## License

Built for archiving wardrive logs from ESP32 Marauder and Piglet devices.
Uploads to [WiGLE](https://wigle.net) and [wdgowars](https://wdgwars.pl).
Licensed under the MIT License. See [LICENSE](LICENSE).
