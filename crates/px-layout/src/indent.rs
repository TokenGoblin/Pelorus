//! `text-indent` (CSS Text 3, section 7.1): how far lines begin from where their block does.

use app_units::Au;
use style::Zero;
use style::properties::ComputedValues;
use style::values::computed::LengthPercentage;

/// What is said of the lines of a run of text.
#[derive(Clone, Debug)]
pub(crate) struct Said {
    length: LengthPercentage,
    hanging: bool,
    each_line: bool,
    /// The first line of the run is the first of its block.
    first: bool,
}

impl Said {
    pub(crate) fn of(style: &ComputedValues) -> Option<Self> {
        let said = style.clone_text_indent();
        (!said.length.is_zero()).then(|| Self {
            length: said.length,
            hanging: said.hanging,
            each_line: said.each_line,
            first: true,
        })
    }

    /// The same for a run that does or does not begin its block.
    pub(crate) fn begins(&self, first: bool) -> Self {
        Self {
            first,
            ..self.clone()
        }
    }
}

/// The same in a block that has some width.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Indent {
    by: Au,
    hanging: bool,
    each_line: bool,
    first: bool,
}

impl Indent {
    pub(crate) fn new(said: Option<&Said>, available: Au) -> Self {
        said.map_or_else(Self::default, |s| Self {
            by: s.length.to_used_value(available),
            hanging: s.hanging,
            each_line: s.each_line,
            first: s.first,
        })
    }

    /// Of a line that is not the first: whether it comes after a line break.
    pub(crate) fn after(self, line: Option<bool>) -> Au {
        let begins = match line {
            None => self.first || self.each_line,
            Some(broke) => self.each_line && broke,
        };
        if begins == self.hanging {
            Au(0)
        } else {
            self.by
        }
    }
}
