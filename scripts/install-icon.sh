#!/bin/sh
# Renders assets/app-icon.svg into the user's hicolor theme (like the file manager's install.sh) and
# refreshes the embedded 512 px PNG. Run after editing scripts/app-icon.py.
set -e
cd "$(dirname "$0")/.."
python3 scripts/app-icon.py assets/app-icon.svg
rsvg-convert -w 512 -h 512 assets/app-icon.svg -o assets/app-icon-512.png
ICONS="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor"
for s in 16 24 32 48 64 128 256 512; do
  mkdir -p "$ICONS/${s}x${s}/apps"
  rsvg-convert -w $s -h $s assets/app-icon.svg -o "$ICONS/${s}x${s}/apps/claude-sessions.png"
done
mkdir -p "$ICONS/scalable/apps"
cp assets/app-icon.svg "$ICONS/scalable/apps/claude-sessions.svg"
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -qtf "$ICONS" 2>/dev/null || true
echo "icon installed in $ICONS"
