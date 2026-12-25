//! How large the letters of a font are, for the lengths that are given in them: `ch`, `ex`,
//! `cap` and `ic`.
//!
//! Which font a list of names comes to and what is in it is not known here. Layout knows
//! both, and is asked. Without anybody to ask, as in the tests of this crate, stylo goes by
//! what the specification has for a font that says nothing.

use std::sync::OnceLock;

use style::device::servo::FontMetricsProvider;
use style::font_metrics::FontMetrics;
use style::properties::style_structs::Font;
use style::values::computed::font::{GenericFontFamily, QueryFontMetricsFlags};
use style::values::computed::{CSSPixelLength, Length};

/// Measures the letters of the font that a style has, at this size.
pub type Measure = fn(&Font, CSSPixelLength, QueryFontMetricsFlags) -> FontMetrics;

static MEASURE: OnceLock<Measure> = OnceLock::new();

/// Who is asked from now on. The first to say so stays.
pub fn are_measured_by(measure: Measure) {
    let _ = MEASURE.set(measure);
}

#[derive(Debug)]
pub(crate) struct Letters;

impl FontMetricsProvider for Letters {
    fn query_font_metrics(
        &self,
        vertical: bool,
        font: &Font,
        base_size: CSSPixelLength,
        flags: QueryFontMetricsFlags,
    ) -> FontMetrics {
        let mut found = MEASURE
            .get()
            .map(|measure| measure(font, base_size, flags))
            .unwrap_or_default();
        if vertical {
            // Those are how wide a letter is, and it is asked how high.
            (found.zero_advance_measure, found.ic_width) = (None, None);
        }
        found
    }

    /// The conventional sizes. That a font that is only `monospace` is smaller is in no
    /// specification, and pages are made for it.
    fn base_size_for_generic(&self, generic: GenericFontFamily) -> Length {
        Length::new(if generic == GenericFontFamily::Monospace {
            13.0
        } else {
            16.0
        })
    }
}
