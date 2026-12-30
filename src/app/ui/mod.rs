//! What is drawn: only `impl Draw`, which holds the model shared and records what the person does as Acts.
mod cleanup;
mod details;
mod dialogs;
mod icon_picker;
mod machine;
mod new_dialog;
mod parts;
mod rows;
mod shortcuts;
mod status_bar;
mod toasts;
mod tool_windows;
mod tree;

use crate::app::model::Model;
use crate::app::view::View;

/// One frame's drawing (App::draw lends it the model and the view): it reads the model, keeps what is on screen in
/// the view, and records what the person did as Acts, applied after the frame. It holds the model shared, so the
/// compiler keeps it from changing tabs, sessions or settings (CLAUDE.md).
pub(in crate::app) struct Draw<'a> {
    pub(super) m: &'a Model,
    pub(super) v: &'a mut View,
}
