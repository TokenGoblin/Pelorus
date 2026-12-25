//! What the desktop of Linux is told of over D-Bus: what is in the window, for the programs
//! that read it to somebody or use it for them (ADR 101).
//!
//! All of it is by hand and in safe Rust, like the window itself: [`wire`] is the form of the
//! messages, [`line`] a connection, [`discover`] where the bus is, and [`atspi`] what is said.

pub mod atspi;
pub mod discover;
pub mod line;
pub mod wire;
