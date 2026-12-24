//! What a style asks of the features of its font (CSS Fonts 4, sections 6 and 7): the
//! numbers of `font-variant-numeric`, the ligatures, the forms of East Asian characters,
//! `font-kerning`, small capitals that the font draws itself, and `font-feature-settings`.

use std::sync::{Arc, Mutex, OnceLock};

use px_text::shaper::Feature;
use style::properties::ComputedValues;

/// A list of features that is kept once, so that a text style is small and can be
/// compared.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Features(u32);

/// More different lists than any page has. What comes after them asks for nothing.
const MOST: usize = 1024;

type Lists = Mutex<Vec<Arc<[Feature]>>>;

fn lists() -> &'static Lists {
    static ALL: OnceLock<Lists> = OnceLock::new();
    ALL.get_or_init(|| Mutex::new(vec![Arc::from([])]))
}

impl Features {
    /// What the font does by itself.
    pub const NONE: Features = Features(0);

    fn keep(list: Vec<Feature>) -> Features {
        if list.is_empty() {
            return Features::NONE;
        }
        let Ok(mut all) = lists().lock() else {
            return Features::NONE;
        };
        let at = all.iter().position(|l| l[..] == list[..]).or_else(|| {
            (all.len() < MOST).then(|| {
                all.push(Arc::from(list));
                all.len() - 1
            })
        });
        Features(at.and_then(|n| u32::try_from(n).ok()).unwrap_or(0))
    }

    /// The list, to shape a text with.
    pub(crate) fn list(self) -> Arc<[Feature]> {
        let all = lists().lock().ok();
        let list = all.and_then(|a| a.get(self.0 as usize).cloned());
        list.unwrap_or_else(|| Arc::from([]))
    }

    /// `spaced` says that there is `letter-spacing`: letters that stand apart are not
    /// joined (CSS Text 3, section 8.2).
    pub(crate) fn of(style: &ComputedValues, spaced: bool) -> Features {
        use style::values::computed::font::{
            FontVariantEastAsian as E, FontVariantLigatures as L, FontVariantNumeric as N,
        };
        let mut all: Vec<Feature> = Vec::new();
        let mut say = |tag: &[u8; 4], value: u32| all.push(Feature::global(*tag, value));

        if style.clone_font_kerning() == style::computed_values::font_kerning::T::None {
            say(b"kern", 0);
        }
        if style.clone_font_variant_caps()
            == style::computed_values::font_variant_caps::T::SmallCaps
        {
            say(b"smcp", 1);
        }

        let ligatures = style.clone_font_variant_ligatures();
        let none = ligatures.contains(L::NONE);
        for (tags, on, off, joins) in [
            (
                &[b"liga", b"clig"][..],
                L::COMMON_LIGATURES,
                L::NO_COMMON_LIGATURES,
                true,
            ),
            (
                &[b"dlig"],
                L::DISCRETIONARY_LIGATURES,
                L::NO_DISCRETIONARY_LIGATURES,
                false,
            ),
            (
                &[b"hlig"],
                L::HISTORICAL_LIGATURES,
                L::NO_HISTORICAL_LIGATURES,
                false,
            ),
            (&[b"calt"], L::CONTEXTUAL, L::NO_CONTEXTUAL, false),
        ] {
            let value = if ligatures.contains(on) {
                1
            } else if none || ligatures.contains(off) || (joins && spaced) {
                0
            } else {
                continue;
            };
            for tag in tags {
                say(tag, value);
            }
        }

        let numeric = style.clone_font_variant_numeric();
        for (tag, is) in [
            (b"lnum", N::LINING_NUMS),
            (b"onum", N::OLDSTYLE_NUMS),
            (b"pnum", N::PROPORTIONAL_NUMS),
            (b"tnum", N::TABULAR_NUMS),
            (b"frac", N::DIAGONAL_FRACTIONS),
            (b"afrc", N::STACKED_FRACTIONS),
            (b"zero", N::SLASHED_ZERO),
            (b"ordn", N::ORDINAL),
        ] {
            if numeric.contains(is) {
                say(tag, 1);
            }
        }

        let forms = style.clone_font_variant_east_asian();
        for (tag, is) in [
            (b"jp78", E::JIS78),
            (b"jp83", E::JIS83),
            (b"jp90", E::JIS90),
            (b"jp04", E::JIS04),
            (b"smpl", E::SIMPLIFIED),
            (b"trad", E::TRADITIONAL),
            (b"fwid", E::FULL_WIDTH),
            (b"pwid", E::PROPORTIONAL_WIDTH),
            (b"ruby", E::RUBY),
        ] {
            if forms.contains(is) {
                say(tag, 1);
            }
        }

        // The last word is with these.
        for s in style.clone_font_feature_settings().0.iter() {
            let value = u32::try_from(s.value).unwrap_or(0);
            say(&s.tag.0.to_be_bytes(), value);
        }
        Features::keep(all)
    }
}
