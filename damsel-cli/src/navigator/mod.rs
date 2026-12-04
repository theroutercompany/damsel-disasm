//! The core of the terminal navigator: where the analyst is, the command
//! language, the key map and the text helpers for terminal cells.
//!
//! Nothing here reads a file, a clock, a thread or a project. The state,
//! workers and screens that use these pieces build on top of this module.

pub mod command;
pub mod keymap;
pub mod location;
pub mod text;
