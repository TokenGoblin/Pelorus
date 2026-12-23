#![forbid(unsafe_code)]

//! A page: from its bytes to its pixels, and everything a reader does with it.
//!
//! This is the half of the browser that reads what a site sent (ADR 057). It runs in the
//! content process, which can open nothing, and speaks `px_ipc::page` with the window:
//! [`Host`] takes what the window says and answers, and holds a [`view::View`] for each
//! page. It names no file, socket or window, and keeps no secret from the site whose page
//! it holds, because there is none in its process.

pub mod decode;
pub mod forms;
mod host;
pub mod images;
pub mod load;
pub mod marks;
pub mod page;
mod ua;
pub mod view;

pub use host::{Broken, Host, Local};
