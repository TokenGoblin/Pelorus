#![forbid(unsafe_code)]

//! Box tree; block, inline, flex and grid.
//!
//! Phase 0 skeleton: no implementation. Phase 6 fills this in;
//! see docs/build-spec.md §9 and this crate's CLAUDE.md.

pub mod block;
pub mod control;
pub mod features;
pub mod flex;
pub mod float;
pub mod fontset;
pub mod fragment;
pub mod geom;
pub mod grid;
mod indent;
pub mod inline;
mod lean;
mod multicol;
pub mod paper;
mod pass;
pub mod prose;
mod quick;
mod relay;
pub mod replaced;
pub mod scroll;
mod shape;
pub mod sideways;
pub mod table;
pub mod text;
pub mod turn;
mod whence;
pub mod words;
