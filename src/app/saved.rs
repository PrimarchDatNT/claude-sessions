//! What is kept between two runs: the open tabs (tabs.json), how the window looks (ui.json).
use crate::app::tab::{State, Tool, Tools};
use crate::gitui;
use crate::shells::SavedShells;
use crate::tokens::Account;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Serialize, Deserialize)]
pub(super) struct Saved {
    pub(super) cwd: String,
    pub(super) session: Option<String>,
    /// the tab's id and its keeper session: a restarted app takes the session back into this tab
    #[serde(default)]
    pub(super) tab: u64,
    #[serde(default)]
    pub(super) sid: Option<u64>,
    /// Claude started at least once in this tab (a fresh "New session" tab is `false`: nothing to resume)
    #[serde(default)]
    pub(super) seen: bool,
    /// the token the tab runs on, and what the machine's was called when it started (old files have neither)
    #[serde(default)]
    pub(super) account: Account,
    #[serde(default)]
    pub(super) started_with: Option<String>,
    /// unknown (an old file) is not stale
    #[serde(default)]
    pub(super) started_key: Option<String>,
    #[serde(default)]
    pub(super) window: SavedWindow,
}

/// A tab's tool window as it was.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub(super) struct SavedWindow {
    /// its shells, which the keeper holds
    pub(super) shells: SavedShells,
    pub(super) tools: Tools,
    /// what the first builds with them wrote (30-12-2026), when only one showed at a time
    #[serde(skip_serializing)]
    pub(super) tool: Option<Tool>,
    #[serde(skip_serializing)]
    pub(super) tool_max: bool,
    pub(super) git_pick: Option<String>,
}

/// A tab's own state across a restart (with its screen, in the keeper's snapshot): what the hooks had said.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub(super) struct Kept {
    pub(super) cwd: String,
    pub(super) session: Option<String>,
    pub(super) state: State,
    pub(super) attention: bool,
    pub(super) failed: bool,
    pub(super) started: bool,
    pub(super) claude_seen: bool,
    pub(super) bg: Vec<crate::hooks::BgTask>,
    pub(super) crons: usize,
    #[serde(alias = "stopped_ms")] // its name before 24-12-2026
    pub(super) changed_ms: u64,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub(super) struct UiPrefs {
    pub(super) folded: [bool; 2],
    pub(super) tree_hidden: bool,
    /// the MACHINE section (above OPEN) folded to its one-line summary
    pub(super) machine_folded: bool,
    /// the tool window's width, px (0: never dragged; toolwin::width)
    pub(super) tool_w: f32,
    /// Git's share of its height, with the shells under it (0: never dragged; toolwin::upper)
    pub(super) git_share: f32,
    /// the Git window's columns
    pub(super) git: gitui::Cols,
    /// the folder the last patch file was put in
    pub(super) patch_dir: Option<String>,
    /// repo → the commit message being written in it
    pub(super) drafts: HashMap<String, String>,
}

/// the MACHINE section's process list, by what it's sorted
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Sort {
    Cpu,
    Mem,
}

pub(super) fn home() -> String {
    std::env::var("HOME").unwrap_or_default()
}

pub(super) fn ui_file() -> PathBuf {
    PathBuf::from(home()).join(".local/state/claude-sessions/ui.json")
}

pub(super) fn state_file() -> PathBuf {
    PathBuf::from(home()).join(".local/state/claude-sessions/tabs.json")
}
