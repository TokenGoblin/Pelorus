//! What goes over D-Bus on Linux: what is in the window, for the programs that read it to
//! somebody or use it for them (ADR 101), and keys, for input methods (ADR 102).
//!
//! All of it is by hand and in safe Rust, like the window itself: [`wire`] is the form of the
//! messages, [`line`] a connection, [`discover`] where the bus is, and [`atspi`] and [`ibus`] what is said.

pub mod atspi;
pub mod discover;
pub mod ibus;
pub mod line;
pub mod wire;
