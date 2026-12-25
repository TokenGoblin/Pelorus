#![forbid(unsafe_code)]

//! The browser's window: the `px-ui` chrome in a `px-display` window, what is behind it
//! (tabs, history, loads, downloads, settings), and the pages in it.
//!
//! No page is read here. What a site sent goes, unread, to a process that can open nothing
//! ([`remote`]), and pictures of it come back (ADR 057). See this crate's CLAUDE.md.

pub mod arrive;
pub mod fonts;
pub mod loads;
pub mod nav;
mod places;
pub mod reader;
pub mod remote;
pub mod saving;
pub mod search;
pub mod shell;
pub mod web;

pub use nav::{Location, Target};
pub use shell::Shell;
