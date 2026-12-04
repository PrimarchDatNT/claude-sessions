#!/bin/sh
# Builds both binaries and installs them for this user: ~/.local/bin symlinks, app icon, launcher entry,
# and the Claude Code hook (claude-sessions install-hooks: adds to ~/.claude/settings.json, keeps others).
set -e
cd "$(dirname "$0")/.."
cargo build --release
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
