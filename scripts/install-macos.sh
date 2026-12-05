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
# a copy, not a symlink: the bundle's signature and macOS privacy permissions belong to its own executable.
# A new file rather than one written over: an app still running keeps its old one (macOS kills a process whose
# signed code changes under it)
rm -f "$APP/Contents/MacOS/claude-sessions"
cp target/release/claude-sessions "$APP/Contents/MacOS/claude-sessions"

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
  <key>NSDesktopFolderUsageDescription</key><string>Claude Code sessions run in their own folders.</string>
  <key>NSDocumentsFolderUsageDescription</key><string>Claude Code sessions run in their own folders.</string>
  <key>NSDownloadsFolderUsageDescription</key><string>Claude Code sessions run in their own folders.</string>
</dict>
</plist>
EOF
# Sign with a local self-signed identity, made once: macOS keeps privacy grants (Desktop, Documents…) for the
# signer, so they survive rebuilds; an ad-hoc signature changes with every build and macOS asks again.
# It lives in a keychain of its own, outside the search list (Keychain Access doesn't show it), with an empty
# password so signing needs no prompt. To remove it: security delete-keychain "$KC". Ad-hoc when this fails.
KC="$HOME/Library/Keychains/claude-sessions-signing.keychain-db"
ID="Claude Sessions Local Signing"
if [ ! -f "$KC" ]; then
  T="$(mktemp -d)"
  printf '[req]\ndistinguished_name=dn\nx509_extensions=ext\nprompt=no\n[dn]\nCN=%s\n[ext]\nbasicConstraints=critical,CA:false\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=critical,codeSigning\n' "$ID" >"$T/c.cnf"
  # /usr/bin/openssl (LibreSSL) writes a .p12 that `security import` reads; Homebrew's OpenSSL 3 defaults may not
  /usr/bin/openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -config "$T/c.cnf" -keyout "$T/k.pem" -out "$T/c.pem" >/dev/null 2>&1 &&
    /usr/bin/openssl pkcs12 -export -inkey "$T/k.pem" -in "$T/c.pem" -out "$T/id.p12" -passout pass:cs &&
    security create-keychain -p "" "$KC" &&
    security set-keychain-settings "$KC" &&
    security unlock-keychain -p "" "$KC" &&
    security import "$T/id.p12" -k "$KC" -P cs -T /usr/bin/codesign >/dev/null &&
    security set-key-partition-list -S apple-tool:,apple: -s -k "" "$KC" >/dev/null ||
    { echo "warning: could not create the signing identity, signing ad-hoc" >&2; security delete-keychain "$KC" 2>/dev/null || true; }
  rm -rf "$T"
fi
if [ -f "$KC" ] && security unlock-keychain -p "" "$KC" && codesign --force --keychain "$KC" --sign "$ID" "$APP" 2>/dev/null; then
  echo "signed: $ID"
else
  codesign --force --sign - "$APP" >/dev/null 2>&1 || true
fi
touch "$APP"
# refresh Launch Services so Spotlight/Launchpad show the new icon and name
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$APP" >/dev/null 2>&1 || true

BIN="$HOME/.local/bin"
mkdir -p "$BIN"
ln -sf "$APP/Contents/MacOS/claude-sessions" "$BIN/claude-sessions"
ln -sf "$PWD/target/release/cs" "$BIN/cs"
"$BIN/claude-sessions" install-hooks
echo "installed: $APP, $BIN/claude-sessions, $BIN/cs"
