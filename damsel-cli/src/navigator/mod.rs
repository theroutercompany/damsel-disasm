//! The core of the terminal navigator: where the analyst is, the command
//! language, the key map and the text helpers for terminal cells.
//!
//! Nothing here reads a file, a clock, a thread or a project. The state and
//! the function that updates it ([`reducer::update`]) take events and
//! return effects; the workers and screens that use them build on top of
//! this module.

pub mod command;
pub mod effect;
pub mod keymap;
pub mod location;
pub mod reducer;
pub mod state;
pub mod text;
