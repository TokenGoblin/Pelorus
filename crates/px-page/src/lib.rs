#![forbid(unsafe_code)]

//! A page: from its bytes to its pixels, and everything a reader does with it.
//!
//! This is the half of the browser that reads what a site sent (ADR 057). It runs in the
//! content process, which can open nothing, and speaks `px_ipc::page` with the window:
//! [`Host`] takes what the window says and answers, and holds a [`view::View`] for each
//! page. The page's own programs run in it too ([`px_script`], ADR 059), and can do to the
//! page what the standards say and nothing to anything else. It names no file, socket or
//! window, and keeps no secret from the site whose page it holds, because there is none in
//! its process.

mod acts;
mod ahead;
mod boards;
mod boxes;
mod calendar;
mod carry;
pub mod decode;
mod files;
pub mod forms;
mod frames;
mod hear;
mod host;
pub mod images;
mod kin;
mod live;
pub mod load;
mod maps;
pub mod marks;
mod onward;
pub mod page;
mod paper;
pub mod policy;
mod run;
mod sheets;
mod steady;
mod tell;
mod ua;
pub mod view;
mod write;

const _: () = assert!(px_websec::parcel::MOST_BYTES <= px_ipc::page::MAX_BODY_BYTES);
const _: () = assert!(px_websec::parcel::MOST_POSTED <= px_ipc::page::MAX_SENT_BYTES);
const _: () = assert!(px_websec::shelf::MAX_RECORD_BYTES + 32 <= px_ipc::page::MAX_BODY_BYTES);
const _: () = assert!(px_websec::shelf::MAX_NAME_BYTES <= px_ipc::page::MAX_FIND_BYTES);

pub use ahead::Ahead;
pub use host::{Broken, Host, Local};
pub use load::MAX_DATA_BYTES;
pub use run::{Asker, Question, Waiter};
