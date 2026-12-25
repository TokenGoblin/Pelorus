#![forbid(unsafe_code)]

//! Display list construction (Phase 8).
//!
//! [`display_list`] defines the flat, ordered list of paint operations that sits
//! between layout and any rasterizer. Building one from a laid-out document, the
//! software rasterizer and the PNG encoder are separate modules added in their own
//! commits; see docs/build-spec.md section 9 and this crate's CLAUDE.md.

pub mod board;
mod border;
pub mod build;
pub mod coloured;
pub mod control;
pub mod display_list;
pub mod effects;
pub mod fonts;
pub mod frame;
pub mod glyph;
pub mod gradient;
pub mod image;
pub mod imgpaint;
pub mod jpeg;
pub mod pdf;
pub mod png;
pub mod raster;
pub mod round;
mod scaled;
pub mod scene;
pub mod shadow;
pub mod svg;
pub mod svg_words;
mod turned;

pub use build::{build, build_scene, build_with_images, build_with_viewport};
pub use display_list::{
    BorderSide, BorderStyle, Color, Corner, CornerShape, DisplayList, FontId, GradientFill,
    GradientGeometry, GradientStop, ImageData, ImageFilter, Item, ListError, PositionedGlyph, Rect,
    RoundedRect,
};
pub use imgpaint::{ImageSet, Kept, Vector};
pub use png::{decode, encode};
pub use raster::{Canvas, rasterize};
