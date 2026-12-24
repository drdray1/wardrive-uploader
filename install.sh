#!/usr/bin/env bash
# Install the wardrive upload appliance.
# Usage:
#   sudo ./install.sh                 # Pi appliance
#   sudo ./install.sh --tui-only      # TUI, no I2C / systemd / automount changes
#   sudo ./install.sh --no-appliance  # alias for --tui-only
#   ./install.sh --tui-only           # unprivileged user install
#   ./install.sh --from-source        # build the Rust binary locally
set -euo pipefail

APP_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CONFIG_DIR="/etc/wardrive-uploader"
CONFIG="$CONFIG_DIR/config.ini"
SERVICE="/etc/systemd/system/wardrive-uploader.service"
STATE_DIR="/var/lib/wardrive-uploader"
ARCHIVE="$STATE_DIR/archive"
USER_CONFIG_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/wardrive-uploader"
USER_CONFIG="$USER_CONFIG_DIR/config.ini"
USER_STATE_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/wardrive-uploader"
USER_ARCHIVE="$USER_STATE_DIR/archive"
BIN_DST="/usr/local/bin/wardrive-uploader"

c_green='\033[0;32m'; c_yellow='\033[1;33m'; c_red='\033[0;31m'; c_off='\033[0m'
info() { echo -e "${c_green}==>${c_off} $*"; }
warn() { echo -e "${c_yellow}!! ${c_off} $*"; }
err()  { echo -e "${c_red}xx ${c_off} $*" >&2; }

TUI_ONLY=0
FROM_SOURCE=0
for arg in "$@"; do
  case "$arg" in
    --tui-only|--no-appliance) TUI_ONLY=1 ;;
    --from-source) FROM_SOURCE=1 ;;
    -h|--help)
      sed -n '2,8p' "$0"
      exit 0
      ;;
    *)
      err "Unknown option: $arg"
      exit 1
      ;;
  esac
done

if [[ $EUID -ne 0 && "$TUI_ONLY" -ne 1 ]]; then
  err "Please run with sudo:  sudo ./install.sh"
  err "For a user-level TUI install (no root):  ./install.sh --tui-only"
  exit 1
fi

RUN_USER="${SUDO_USER:-${USER:-root}}"

prompt_keys() {
  local cfg="$1"
  echo
  warn "Add your API keys now (or edit $cfg later)."
  warn "Blank keys are skipped until you fill them in; older runs then backfill automatically."
  read -r -p "    WiGLE API name  (blank to skip): " WN || true
  read -r -p "    WiGLE API token (blank to skip): " WT || true
  read -r -p "    wdgowars API key (blank to skip): " WK || true
  [[ -n "${WN:-}" ]] && sed -i.bak "s|^api_name =.*|api_name = ${WN}|" "$cfg" && rm -f "$cfg.bak"
  [[ -n "${WT:-}" ]] && sed -i.bak "s|^api_token =.*|api_token = ${WT}|" "$cfg" && rm -f "$cfg.bak"
  [[ -n "${WK:-}" ]] && sed -i.bak "s|^api_key =.*|api_key = ${WK}|" "$cfg" && rm -f "$cfg.bak"
  chmod 600 "$cfg"
}

artifact_name() {
  local os arch
  os="$(uname -s)"
  arch="$(uname -m)"
  if [[ "$os" == "Darwin" ]]; then
    if [[ "$arch" == "arm64" ]]; then
      echo "wardrive-uploader-aarch64-apple-darwin"
    else
      echo "wardrive-uploader-x86_64-apple-darwin"
    fi
  elif [[ "$arch" == "aarch64" || "$arch" == "arm64" ]]; then
    echo "wardrive-uploader-aarch64-unknown-linux-gnu"
  else
    echo "wardrive-uploader-armv6-unknown-linux-gnueabihf"
  fi
}

resolve_binary() {
  if [[ "$FROM_SOURCE" -eq 1 ]]; then
    info "Building from source..."
    (cd "$APP_DIR" && cargo build --release)
    echo "$APP_DIR/target/release/wardrive-uploader"
    return
  fi
  local name
  name="$(artifact_name)"
  if [[ -x "$APP_DIR/dist/$name" ]]; then
    echo "$APP_DIR/dist/$name"
    return
  fi
  if [[ -x "$APP_DIR/target/release/wardrive-uploader" ]]; then
    echo "$APP_DIR/target/release/wardrive-uploader"
    return
  fi
  err "No prebuilt binary at dist/$name."
  err "Download a release artifact, or re-run with --from-source."
  exit 1
}

install_binary() {
  local src="$1"
  local dst="$2"
  install -m 755 "$src" "$dst"
  info "Installed $dst"
}

# --- user-level TUI install -------------------------------------------------
if [[ "$TUI_ONLY" -eq 1 && $EUID -ne 0 ]]; then
  info "User-level TUI install (no I2C, no systemd, no automount changes)"
  BIN="$(resolve_binary)"
  mkdir -p "$HOME/.local/bin" "$USER_CONFIG_DIR" "$USER_ARCHIVE"
  install_binary "$BIN" "$HOME/.local/bin/wardrive-uploader"
  if [[ -f "$USER_CONFIG" ]]; then
    info "Keeping existing $USER_CONFIG"
  else
    install -m 600 "$APP_DIR/config.example.ini" "$USER_CONFIG"
    if [[ "$(uname -s)" == "Darwin" ]]; then
      sed -i.bak "s|^local_dir =.*|local_dir = ${USER_ARCHIVE}|" "$USER_CONFIG" && rm -f "$USER_CONFIG.bak"
    else
      sed -i "s|^local_dir =.*|local_dir = ${USER_ARCHIVE}|" "$USER_CONFIG"
    fi
    info "Created $USER_CONFIG (chmod 600)"
    prompt_keys "$USER_CONFIG"
  fi
  echo
  info "TUI ready. Run:"
  info "  $HOME/.local/bin/wardrive-uploader --tui"
  info "  $HOME/.local/bin/wardrive-uploader status"
  exit 0
fi

# --- macOS automatic install (user LaunchAgent) -----------------------------
if [[ "$(uname -s)" == "Darwin" ]]; then
  info "macOS install: user LaunchAgent, no Scroll pHAT"
  BIN="$(resolve_binary)"
  mkdir -p "$HOME/.local/bin" "$USER_CONFIG_DIR" "$USER_ARCHIVE" "$HOME/Library/Logs" "$HOME/Library/LaunchAgents"
  install_binary "$BIN" "$HOME/.local/bin/wardrive-uploader"
  if [[ ! -f "$USER_CONFIG" ]]; then
    install -m 600 "$APP_DIR/config.example.ini" "$USER_CONFIG"
    sed -i.bak "s|^local_dir =.*|local_dir = ${USER_ARCHIVE}|" "$USER_CONFIG" && rm -f "$USER_CONFIG.bak"
    prompt_keys "$USER_CONFIG"
  fi
  LOG="$HOME/Library/Logs/wardrive-uploader.log"
  PLIST="$HOME/Library/LaunchAgents/com.wardrive.uploader.plist"
  sed -e "s|__BIN__|$HOME/.local/bin/wardrive-uploader|g" -e "s|__LOG__|$LOG|g" \
    "$APP_DIR/packaging/launchd/com.wardrive.uploader.plist" > "$PLIST"
  launchctl unload "$PLIST" 2>/dev/null || true
  launchctl load "$PLIST"
  info "LaunchAgent loaded. Logs: $LOG"
  exit 0
fi

if [[ -r /etc/os-release ]]; then
  . /etc/os-release
  info "OS: ${PRETTY_NAME:-unknown}  ($(uname -m))"
fi

info "Installing apt packages..."
apt-get update -qq
if [[ "$TUI_ONLY" -eq 1 ]]; then
  apt-get install -y exfatprogs >/dev/null
else
  apt-get install -y i2c-tools exfatprogs >/dev/null
fi
apt-get install -y exfat-fuse >/dev/null 2>&1 || true

if [[ "$TUI_ONLY" -eq 0 ]]; then
  info "Enabling I2C..."
  if command -v raspi-config >/dev/null 2>&1; then
    raspi-config nonint do_i2c 0 || warn "raspi-config do_i2c failed; check manually"
  fi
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

BIN="$(resolve_binary)"
install_binary "$BIN" "$BIN_DST"

mkdir -p "$CONFIG_DIR" "$ARCHIVE"
if [[ -f "$CONFIG" ]]; then
  info "Keeping existing $CONFIG"
else
  install -m 600 "$APP_DIR/config.example.ini" "$CONFIG"
  info "Created $CONFIG (chmod 600)"
  prompt_keys "$CONFIG"
fi

if [[ "$TUI_ONLY" -eq 0 ]]; then
  if systemctl list-unit-files wardrive-uploader.service >/dev/null 2>&1; then
    systemctl stop wardrive-uploader 2>/dev/null || true
  fi
  info "Installing systemd service..."
  sed -e "s|__BIN__|$BIN_DST|g" \
      "$APP_DIR/systemd/wardrive-uploader.service.tmpl" > "$SERVICE"
  systemctl daemon-reload
  systemctl enable wardrive-uploader >/dev/null
  systemctl restart wardrive-uploader
fi

echo
if [[ "$TUI_ONLY" -eq 1 ]]; then
  info "TUI-only install complete (no systemd service)."
  info "Start the TUI:   $BIN_DST --tui"
else
  info "Installed. Service status:"
  systemctl --no-pager --lines=0 status wardrive-uploader || true
  echo
  info "Follow logs with:   journalctl -u wardrive-uploader -f"
  info "Status:             $BIN_DST status"
  info "Test the display:   $BIN_DST --test-display"
  if [[ "${NEED_REBOOT:-0}" == "1" ]]; then
    echo
    warn "I2C was just enabled - reboot before the Scroll pHAT will light up:  sudo reboot"
  fi
fi
