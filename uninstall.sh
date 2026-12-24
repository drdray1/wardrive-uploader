#!/usr/bin/env bash
# Remove the wardrive uploader service. Keeps config + archives unless --purge.
set -euo pipefail

SERVICE="/etc/systemd/system/wardrive-uploader.service"
CONFIG_DIR="/etc/wardrive-uploader"
STATE_DIR="/var/lib/wardrive-uploader"
UDEV_RULE="/etc/udev/rules.d/99-wardrive-no-automount.rules"
PLIST="$HOME/Library/LaunchAgents/com.wardrive.uploader.plist"

if [[ "$(uname -s)" == "Darwin" ]]; then
  if [[ -f "$PLIST" ]]; then
    launchctl unload "$PLIST" 2>/dev/null || true
    rm -f "$PLIST"
    echo "==> LaunchAgent removed"
  fi
  if [[ "${1:-}" == "--purge" ]]; then
    rm -rf "${XDG_CONFIG_HOME:-$HOME/.config}/wardrive-uploader"
    rm -rf "${XDG_DATA_HOME:-$HOME/.local/share}/wardrive-uploader"
    echo "==> purged user config and archives"
  else
    echo "==> kept user config and archives (use --purge to remove)"
  fi
  exit 0
fi

if [[ $EUID -ne 0 ]]; then
  echo "Run with sudo: sudo ./uninstall.sh [--purge]" >&2
  exit 1
fi

systemctl stop wardrive-uploader 2>/dev/null || true
systemctl disable wardrive-uploader 2>/dev/null || true
rm -f "$SERVICE" "$UDEV_RULE"
systemctl daemon-reload
udevadm control --reload 2>/dev/null || true
echo "==> service removed"

if [[ "${1:-}" == "--purge" ]]; then
  rm -rf "$CONFIG_DIR" "$STATE_DIR"
  echo "==> purged config and local archives"
else
  echo "==> kept $CONFIG_DIR and $STATE_DIR (use --purge to remove)"
fi
