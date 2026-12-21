#!/usr/bin/env bash
# One-shot, idempotent installer for the wardrive upload appliance.
# Usage:
#   sudo ./install.sh                 # Pi Zero W + Scroll pHAT appliance
#   sudo ./install.sh --tui-only      # SSH TUI, no I2C / systemd / automount changes
#   sudo ./install.sh --no-appliance  # alias for --tui-only
#   ./install.sh --tui-only           # unprivileged user install (venv + user config)
set -euo pipefail

APP_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
VENV="$APP_DIR/.venv"
VENV_PY="$VENV/bin/python"
CONFIG_DIR="/etc/wardrive-uploader"
CONFIG="$CONFIG_DIR/config.ini"
SERVICE="/etc/systemd/system/wardrive-uploader.service"
STATE_DIR="/var/lib/wardrive-uploader"
USER_CONFIG_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/wardrive-uploader"
USER_CONFIG="$USER_CONFIG_DIR/config.ini"
USER_STATE_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/wardrive-uploader"
USER_ARCHIVE="$USER_STATE_DIR/archive"

c_green='\033[0;32m'; c_yellow='\033[1;33m'; c_red='\033[0;31m'; c_off='\033[0m'
info() { echo -e "${c_green}==>${c_off} $*"; }
warn() { echo -e "${c_yellow}!! ${c_off} $*"; }
err()  { echo -e "${c_red}xx ${c_off} $*" >&2; }

TUI_ONLY=0
for arg in "$@"; do
  case "$arg" in
    --tui-only|--no-appliance) TUI_ONLY=1 ;;
    -h|--help)
      sed -n '2,7p' "$0"
      exit 0
      ;;
    *)
      err "Unknown option: $arg"
      err "Usage: sudo ./install.sh [--tui-only|--no-appliance]"
      exit 1
      ;;
  esac
done

if [[ $EUID -ne 0 && "$TUI_ONLY" -ne 1 ]]; then
  err "Please run with sudo:  sudo ./install.sh"
  err "For a user-level SSH TUI install (no root):  ./install.sh --tui-only"
  exit 1
fi

# The user who invoked sudo - used for the i2c group + config ownership hints.
RUN_USER="${SUDO_USER:-${USER:-root}}"

prompt_keys() {
  local cfg="$1"
  echo
  warn "Add your API keys now (or edit $cfg later)."
  warn "Blank keys are skipped until you fill them in; older runs then backfill automatically."
  read -r -p "    WiGLE API name  (blank to skip): " WN || true
  read -r -p "    WiGLE API token (blank to skip): " WT || true
  read -r -p "    wdgowars API key (blank to skip): " WK || true
  [[ -n "${WN:-}" ]] && sed -i "s|^api_name =.*|api_name = ${WN}|" "$cfg"
  [[ -n "${WT:-}" ]] && sed -i "s|^api_token =.*|api_token = ${WT}|" "$cfg"
  [[ -n "${WK:-}" ]] && sed -i "s|^api_key =.*|api_key = ${WK}|" "$cfg"
  chmod 600 "$cfg"
}

install_venv() {
  local system_site="$1"
  info "Creating virtualenv at $VENV ..."
  if [[ "$system_site" == "1" ]]; then
    python3 -m venv --system-site-packages "$VENV"
    sed -i 's/^include-system-site-packages = false/include-system-site-packages = true/' \
        "$VENV/pyvenv.cfg" 2>/dev/null || true
  else
    python3 -m venv "$VENV"
  fi
  "$VENV/bin/pip" install --upgrade pip >/dev/null
  if [[ "$TUI_ONLY" -eq 1 ]]; then
    # TUI uses stdlib curses; skip Scroll pHAT packages.
    "$VENV/bin/pip" install 'requests>=2.25' 'pyudev>=0.22'
  else
    "$VENV/bin/pip" install -r "$APP_DIR/requirements.txt"
  fi
}

# --- user-level TUI install (no root) ---------------------------------------
if [[ "$TUI_ONLY" -eq 1 && $EUID -ne 0 ]]; then
  info "User-level TUI install (no I2C, no systemd, no automount changes)"
  if ! python3 -c "import venv" 2>/dev/null; then
    err "python3-venv is required. On Debian/Raspberry Pi OS: sudo apt-get install python3-venv python3-pip"
    exit 1
  fi
  install_venv 0
  mkdir -p "$USER_CONFIG_DIR" "$USER_ARCHIVE"
  if [[ -f "$USER_CONFIG" ]]; then
    info "Keeping existing $USER_CONFIG"
  else
    install -m 600 "$APP_DIR/config.example.ini" "$USER_CONFIG"
    sed -i "s|^local_dir =.*|local_dir = ${USER_ARCHIVE}|" "$USER_CONFIG"
    info "Created $USER_CONFIG (chmod 600)"
    prompt_keys "$USER_CONFIG"
  fi
  echo
  info "TUI ready. Run:"
  info "  WARDRIVE_CONFIG=$USER_CONFIG $VENV_PY $APP_DIR/src/main.py --tui"
  info "If the USB card is not auto-mounted, re-run the TUI with sudo so it can mount."
  exit 0
fi

# --- 1. sanity-check platform (warn only) -----------------------------------
if [[ -r /etc/os-release ]]; then
  . /etc/os-release
  info "OS: ${PRETTY_NAME:-unknown}  ($(uname -m))"
  case "${VERSION_CODENAME:-}" in
    trixie|bookworm|bullseye) : ;;
    *) warn "Untested OS '${VERSION_CODENAME:-?}'. Continuing anyway." ;;
  esac
fi

# --- 2. apt dependencies ----------------------------------------------------
info "Installing apt packages..."
apt-get update -qq
if [[ "$TUI_ONLY" -eq 1 ]]; then
  apt-get install -y python3-venv python3-pip exfatprogs >/dev/null
else
  # python3-smbus provides the `smbus` module the scrollphat lib imports.
  apt-get install -y python3-venv python3-pip python3-smbus i2c-tools exfatprogs >/dev/null
fi
# exfat-fuse only exists on older releases; install if available, ignore if not.
apt-get install -y exfat-fuse >/dev/null 2>&1 || true

# --- 3. enable I2C (appliance only) -----------------------------------------
if [[ "$TUI_ONLY" -eq 0 ]]; then
  info "Enabling I2C..."
  if command -v raspi-config >/dev/null 2>&1; then
    raspi-config nonint do_i2c 0 || warn "raspi-config do_i2c failed; check manually"
  fi
  # Belt-and-suspenders: ensure the overlay + module are present.
  BOOT_CFG="/boot/firmware/config.txt"
  [[ -f "$BOOT_CFG" ]] || BOOT_CFG="/boot/config.txt"
  if [[ -f "$BOOT_CFG" ]] && ! grep -q "^dtparam=i2c_arm=on" "$BOOT_CFG"; then
    echo "dtparam=i2c_arm=on" >> "$BOOT_CFG"
    warn "Enabled i2c in $BOOT_CFG - a REBOOT is required for the display."
    NEED_REBOOT=1
  fi
  grep -q "^i2c-dev" /etc/modules 2>/dev/null || echo "i2c-dev" >> /etc/modules
  if [[ "$RUN_USER" != "root" ]]; then
    usermod -aG i2c "$RUN_USER" 2>/dev/null || true
  fi

  # --- 3b. stop the desktop from auto-mounting cards --------------------------
  # This appliance mounts cards itself; a desktop auto-mount would race it (two
  # read-write mounts of one FAT card). Tell udisks/the file manager to ignore
  # USB block devices. Our pyudev-based service still sees + mounts them.
  info "Disabling desktop auto-mount for USB storage..."
  UDEV_RULE="/etc/udev/rules.d/99-wardrive-no-automount.rules"
  cat > "$UDEV_RULE" <<'EOF'
# Wardrive appliance: don't let the desktop auto-mount USB storage; the
# wardrive-uploader service mounts inserted cards itself.
SUBSYSTEM=="block", SUBSYSTEMS=="usb", ENV{UDISKS_IGNORE}="1"
EOF
  udevadm control --reload 2>/dev/null || true
  udevadm trigger 2>/dev/null || true
else
  info "TUI-only: leaving I2C, desktop USB automount, and systemd unchanged"
fi

# --- 4. python venv + deps --------------------------------------------------
# --system-site-packages so the venv can see apt's python3-smbus (the scrollphat
# lib imports the system `smbus` module, which isn't pip-installable).
if [[ "$TUI_ONLY" -eq 1 ]]; then
  install_venv 0
else
  install_venv 1
fi

# --- 5. verify scrollphat imports (appliance only) --------------------------
if [[ "$TUI_ONLY" -eq 0 ]]; then
  info "Checking display library..."
  if "$VENV_PY" -c "import scrollphat" 2>/dev/null; then
    info "scrollphat OK"
  else
    warn "scrollphat did not import. The smbus2 fallback driver will be used"
    warn "(set [display] backend if needed). Status display still works."
  fi
fi

# --- 6. config --------------------------------------------------------------
mkdir -p "$CONFIG_DIR" "$STATE_DIR"
if [[ -f "$CONFIG" ]]; then
  info "Keeping existing $CONFIG"
else
  install -m 600 "$APP_DIR/config.example.ini" "$CONFIG"
  info "Created $CONFIG (chmod 600)"
  prompt_keys "$CONFIG"
fi

# --- 7. systemd service (appliance only) ------------------------------------
if [[ "$TUI_ONLY" -eq 0 ]]; then
  info "Installing systemd service..."
  sed -e "s|__VENV_PYTHON__|$VENV_PY|g" \
      -e "s|__APP_DIR__|$APP_DIR|g" \
      "$APP_DIR/systemd/wardrive-uploader.service.tmpl" > "$SERVICE"
  systemctl daemon-reload
  systemctl enable wardrive-uploader >/dev/null
  systemctl restart wardrive-uploader
fi

# --- 8. done ----------------------------------------------------------------
echo
if [[ "$TUI_ONLY" -eq 1 ]]; then
  info "TUI-only install complete (no systemd service)."
  info "Start the TUI:   sudo $VENV_PY $APP_DIR/src/main.py --tui"
  info "Or without sudo if the card is already mounted under /media or /run/media."
else
  info "Installed. Service status:"
  systemctl --no-pager --lines=0 status wardrive-uploader || true
  echo
  info "Follow logs with:   journalctl -u wardrive-uploader -f"
  info "Test the display:   sudo $VENV_PY $APP_DIR/src/main.py --test-display"
  info "SSH TUI (optional): sudo $VENV_PY $APP_DIR/src/main.py --tui"
  if [[ "${NEED_REBOOT:-0}" == "1" ]]; then
    echo
    warn "I2C was just enabled - reboot before the Scroll pHAT will light up:  sudo reboot"
  fi
fi
