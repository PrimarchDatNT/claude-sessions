#!/bin/sh
# Installs assets/app-icon.png (the 1024 px master, made by scripts/app-icon.py) into the user's hicolor theme
# at the usual sizes, PNG only. Not as a scalable SVG wrapping the PNG: an SVG renderer that doesn't decode embedded
# images (TRE's bar: resvg without raster-images) prefers it and draws nothing. A scalable icon from before is
# removed, so it can't win over the PNGs. Needs rsvg-convert (it resizes through the wrapper SVG).
set -e
cd "$(dirname "$0")/.."
ICONS="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor"
T="$(mktemp -d)"
{
  printf '<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="1024" height="1024" viewBox="0 0 1024 1024"><image width="1024" height="1024" xlink:href="data:image/png;base64,'
  base64 <assets/app-icon.png | tr -d '\n'
  printf '"/></svg>\n'
} >"$T/claude-sessions.svg"
for s in 16 24 32 48 64 128 256 512; do
  mkdir -p "$ICONS/${s}x${s}/apps"
  rsvg-convert -w $s -h $s "$T/claude-sessions.svg" -o "$ICONS/${s}x${s}/apps/claude-sessions.png"
done
rm -f "$ICONS/scalable/apps/claude-sessions.svg"
rm -rf "$T"
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -qtf "$ICONS" 2>/dev/null || true
echo "icon installed in $ICONS"
