#!/bin/sh
# macOS: builds both binaries and installs them for this user: "Claude Sessions.app" (in /Applications, or
# ~/Applications when that isn't writable), ~/.local/bin symlinks, and the Claude Code hook
# (claude-sessions install-hooks: adds to ~/.claude/settings.json, keeps others, backup next to it).
# Needs rsvg-convert (brew install librsvg) for the icon; without it the app has the generic icon.
set -e
cd "$(dirname "$0")/.."
cargo build --release

APPS=/Applications
[ -w "$APPS" ] || APPS="$HOME/Applications"
APP="$APPS/Claude Sessions.app"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
# a copy, not a symlink: the bundle's signature and macOS privacy permissions belong to its own executable
cp -f target/release/claude-sessions "$APP/Contents/MacOS/claude-sessions"

if command -v rsvg-convert >/dev/null 2>&1; then
  SET="$(mktemp -d)/AppIcon.iconset"
  mkdir -p "$SET"
  for s in 16 32 128 256 512; do
    rsvg-convert -w $s -h $s assets/app-icon.svg -o "$SET/icon_${s}x${s}.png"
    rsvg-convert -w $((s * 2)) -h $((s * 2)) assets/app-icon.svg -o "$SET/icon_${s}x${s}@2x.png"
  done
  iconutil -c icns "$SET" -o "$APP/Contents/Resources/AppIcon.icns"
  rm -rf "$(dirname "$SET")"
fi

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
cat > "$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Claude Sessions</string>
  <key>CFBundleDisplayName</key><string>Claude Sessions</string>
  <key>CFBundleIdentifier</key><string>local.claude-sessions</string>
  <key>CFBundleExecutable</key><string>claude-sessions</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSDesktopFolderUsageDescription</key><string>Các phiên Claude Code chạy trong thư mục của chúng.</string>
  <key>NSDocumentsFolderUsageDescription</key><string>Các phiên Claude Code chạy trong thư mục của chúng.</string>
  <key>NSDownloadsFolderUsageDescription</key><string>Các phiên Claude Code chạy trong thư mục của chúng.</string>
</dict>
</plist>
EOF
codesign --force --sign - "$APP" >/dev/null 2>&1 || true
touch "$APP"
# refresh Launch Services so Spotlight/Launchpad show the new icon and name
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$APP" >/dev/null 2>&1 || true

BIN="$HOME/.local/bin"
mkdir -p "$BIN"
ln -sf "$APP/Contents/MacOS/claude-sessions" "$BIN/claude-sessions"
ln -sf "$PWD/target/release/cs" "$BIN/cs"
"$BIN/claude-sessions" install-hooks
echo "installed: $APP, $BIN/claude-sessions, $BIN/cs"
