#![forbid(unsafe_code)]

//! The interim browser shell (Phase 18): the `px-ui` chrome in a `px-display`
//! window with a real page, rendered by our own engine, in the content area.
//!
//! Everything runs in one process. That is a stand-in: the process split (content
//! process, broker-owned window and files, frames over IPC) is Phase 19
//! integration. See this crate's CLAUDE.md.

pub mod decode;
pub mod fonts;
pub mod forms;
pub mod images;
pub mod loads;
pub mod marks;
pub mod nav;
pub mod page;
mod places;
pub mod saving;
pub mod shell;
mod ua;
pub mod web;

pub use nav::{Location, Target};
pub use shell::Shell;
