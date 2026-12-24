#![forbid(unsafe_code)]

//! The Model Context Protocol, for programs on this computer that the reader lets use the
//! browser (Phase 21, ADR 078).
//!
//! [`talk::Talk`] is the protocol without a connection. The `px-mcp` program holds one for
//! each program that is connected and has nothing else: no file, no socket and no word in
//! what is allowed. The window has the connections, the grants and the pages.

pub mod json;
pub mod talk;
