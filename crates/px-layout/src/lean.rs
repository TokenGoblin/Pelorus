//! Where a box that is out of the flow goes between two insets (css-align-3, section 6).
//!
//! `inset: 0; place-self: center` puts a box in the middle of what contains it. One that
//! says nothing of the kind fills the room between the insets (CSS 2.1, section 10.3.7).

use app_units::Au;
use style::values::specified::align::AlignFlags;

/// Where in the room between its insets a box goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Lean {
    /// How many halves of what it leaves of that are before it.
    halves: i32,
    /// It goes there also where it does not fit.
    regardless: bool,
}

impl Lean {
    /// What `justify-self` or `align-self` say; none if the box is to fill the room. `around`
    /// and `own` are whether what contains it, and the box, are read from the right.
    pub(crate) fn of(flags: AlignFlags, (around, own): (bool, bool)) -> Option<Self> {
        let begins = |reversed: bool| if reversed { 2 } else { 0 };
        let halves = match flags.value() {
            AlignFlags::CENTER => 1,
            AlignFlags::START | AlignFlags::FLEX_START | AlignFlags::BASELINE => begins(around),
            AlignFlags::END | AlignFlags::FLEX_END | AlignFlags::LAST_BASELINE => begins(!around),
            AlignFlags::SELF_START => begins(own),
            AlignFlags::SELF_END => begins(!own),
            AlignFlags::LEFT => 0,
            AlignFlags::RIGHT => 2,
            _ => return None,
        };
        Some(Self {
            halves,
            regardless: flags.contains(AlignFlags::UNSAFE),
        })
    }

    /// How much of `left`, what the box leaves of the room, is before it.
    pub(crate) fn before(self, left: Au) -> Au {
        if left < Au(0) && !self.regardless {
            Au(0)
        } else {
            left * self.halves / 2
        }
    }
}
