#!/bin/sh
# Builds both binaries and installs them for this user: ~/.local/bin symlinks, app icon, launcher entry,
# and the Claude Code hook (claude-sessions install-hooks: adds to ~/.claude/settings.json, keeps others).
# --no-build: install the binaries already in target/release (the HP gets them built on the desktop: scripts/deploy.sh).
set -e
cd "$(dirname "$0")/.."
if [ "${1:-}" = --no-build ]; then
  [ -x target/release/claude-sessions ] && [ -x target/release/cs ] || { echo "install.sh --no-build: no binaries in target/release" >&2; exit 1; }
else
  cargo build --release
fi
BIN="$HOME/.local/bin"
mkdir -p "$BIN"
ln -sf "$PWD/target/release/claude-sessions" "$BIN/claude-sessions"
ln -sf "$PWD/target/release/cs" "$BIN/cs"
./scripts/install-icon.sh
APPS="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
mkdir -p "$APPS"
sed "s|^Exec=claude-sessions|Exec=$BIN/claude-sessions|" assets/claude-sessions.desktop > "$APPS/claude-sessions.desktop"
"$BIN/claude-sessions" install-hooks
echo "installed: $BIN/claude-sessions, $BIN/cs, $APPS/claude-sessions.desktop"
