//! Scrolling with the middle button (ADR 125): pressed where there is no link, the page goes
//! on by itself towards the pointer, the faster the further that is from where it was pressed.
//! With the button held down it goes until it is let go, and otherwise until anything else is
//! pressed.

use std::time::{Duration, Instant};

use px_ipc::page::{Cursor, Mods};
use px_ui::geom::Point;
use px_ui::input::{Button, Event, PointerKind};

use super::Shell;
use super::frames::Turning;
use super::pages::DocId;

/// So near to where it was pressed nothing moves. In px of the layout, as all of this.
const STILL: i32 = 12;

/// The page is moved this often.
const STEP: Duration = Duration::from_millis(15);

/// What is not caught up on when the window was kept from it.
const LONGEST: Duration = Duration::from_millis(60);

/// The page that goes on by itself.
pub(super) struct Drift {
    doc: DocId,
    /// The one in the tab that it is in.
    top: DocId,
    /// Where it was pressed, and where the pointer is.
    from: Point,
    to: Point,
    held: bool,
    since: Instant,
    /// What has been gone and is less than a pixel.
    rest: (f64, f64),
}

/// So many px in a second, when the pointer is so far away.
fn pace(away: i32) -> f64 {
    let far = f64::from((away.abs() - STILL).max(0));
    (far * 4.0 + far * far / 25.0).copysign(f64::from(away))
}

impl Drift {
    /// How far it goes until `now`.
    fn step(&mut self, now: Instant) -> (i32, i32) {
        let time = now.saturating_duration_since(self.since).min(LONGEST);
        self.since = now;
        let go = |away: i32, rest: &mut f64| {
            let by = pace(away) * time.as_secs_f64() + if away.abs() > STILL { *rest } else { 0.0 };
            *rest = by.fract();
            by.trunc() as i32
        };
        (
            go(self.to.x - self.from.x, &mut self.rest.0),
            go(self.to.y - self.from.y, &mut self.rest.1),
        )
    }
}

impl Shell {
    /// Whether the middle button does this here. Elsewhere than on Windows readers do not know
    /// it, and press it for other things.
    pub fn set_drifts(&mut self, drifts: bool) {
        self.drifts = drifts;
    }

    pub(super) fn drift(&mut self, doc: DocId, from: Point, to: Point, held: bool) {
        let Some(top) = self.active_doc_id().filter(|_| self.drifts) else {
            return;
        };
        self.drift = Some(Drift {
            doc,
            top,
            from,
            to,
            held,
            since: Instant::now(),
            rest: (0.0, 0.0),
        });
        self.point_as_page();
    }

    pub(super) fn end_drift(&mut self) {
        if self.drift.take().is_some() {
            self.point_as_page();
        }
    }

    /// What the pointer looks like meanwhile.
    pub(super) fn drifting(&self) -> Option<Cursor> {
        self.drift.as_ref().map(|_| Cursor::Move)
    }

    /// What the reader does while a page goes on by itself. Returns whether that was all that
    /// it was for.
    pub(super) fn drift_hears(&mut self, ev: &Event) -> bool {
        let Some(drift) = &mut self.drift else {
            return false;
        };
        match ev {
            Event::Pointer(p) => match p.kind {
                PointerKind::Move => {
                    drift.to = p.pos;
                    true
                }
                // Outside of the window it goes on as it was.
                PointerKind::Leave => true,
                PointerKind::Up(Button::Middle) => {
                    if drift.held {
                        self.end_drift();
                    }
                    true
                }
                PointerKind::Up(_) => false,
                PointerKind::Down(_) => {
                    self.end_drift();
                    // What is around the page is pressed as ever.
                    self.chrome.is_page_point(p.pos)
                }
            },
            Event::Key(k) if !k.key.is_modifier() => {
                self.end_drift();
                k.key == px_ui::input::Key::Escape
            }
            Event::Wheel(_) | Event::Text(_) | Event::WindowFocus(false) => {
                self.end_drift();
                false
            }
            _ => false,
        }
    }

    /// Move the page on. Returns when to do so again.
    pub(super) fn drift_on(&mut self) -> Option<Duration> {
        let now = Instant::now();
        let active = self.active_doc_id();
        let drift = self.drift.as_mut()?;
        let (doc, from) = (drift.doc, drift.from);
        if Some(drift.top) != active || !self.docs.contains_key(&doc) {
            self.end_drift();
            return None;
        }
        if now.saturating_duration_since(drift.since) >= STEP {
            let by = drift.step(now);
            if by != (0, 0) {
                let (at, scale) = (self.in_view(from), self.chrome.scale());
                let turning = Turning::Drift;
                self.wheel_at = Some((at, Mods::default(), turning));
                let corner = self.corner_of(doc);
                let at = (at.0 - corner.0, at.1 - corner.1);
                let by = (by.0 * scale, by.1 * scale);
                self.turn_wheel(doc, at, by, (Mods::default(), turning));
            }
        }
        Some(STEP)
    }
}

#[cfg(test)]
mod tests {
    use super::pace;

    #[test]
    fn the_further_the_faster_and_nothing_near_by() {
        assert_eq!((pace(0), pace(12), pace(-12)), (0.0, 0.0, 0.0));
        assert!(pace(30) > 50.0 && pace(100) > 5.0 * pace(30) && pace(-100) == -pace(100));
        assert!(pace(i32::MAX).is_finite());
    }
}
