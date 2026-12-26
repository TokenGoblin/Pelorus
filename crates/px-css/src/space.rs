//! Boxes that are turned out of the plane of the page: `perspective`, `perspective-origin`,
//! `transform-style: preserve-3d` and what goes away from the reader in `transform`
//! (css-transforms-2, sections 4 to 7).
//!
//! Layout moves a box by how far its own transform does, and paint turns what stays in the
//! plane by itself. For the others this says where a point of the box goes, as layout has
//! left it, in the plane that the outermost box of its space is drawn in.

use app_units::Au;
use px_dom::NodeId;
use style::properties::ComputedValues;

use crate::paint::{InSpace, above, in_space, moved, styled};
use crate::view::Dom;

/// Most boxes in one space, one in the other.
const DEEPEST: usize = 32;

/// Where a box is that is turned out of the plane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placed {
    /// What `px_layout::turn::Turn` holds, or nothing if none of it is seen.
    pub turn: Option<Turning>,
    /// Those that it is in one space with, the nearest first: `turn` counts from what the
    /// last of them is in.
    pub shares: Vec<NodeId>,
    /// Its back is in front.
    pub away: bool,
    /// How near its middle is to the reader, in 1/1024 px.
    pub near: i64,
    /// How far it is before the box that it is in, as the reader sees that, when it is turned
    /// as that is.
    pub before: Option<i64>,
}

/// See `px_layout::turn::Turn`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Turning {
    pub m: [i32; 4],
    pub at: (Au, Au),
    pub to: (Au, Au),
    pub far: [i32; 2],
}

/// Whether what is in a box with this style is in one space with it: it says so, and nothing
/// is done to it that needs it as one picture (css-transforms-2, section 4.1).
#[must_use]
pub fn is_shared(style: &ComputedValues) -> bool {
    use style::computed_values::isolation::T as Isolation;
    use style::computed_values::transform_style::T as Space;
    use style::values::computed::Overflow;
    let open = |o| matches!(o, Overflow::Visible | Overflow::Clip);
    style.clone_transform_style() == Space::Preserve3d
        && open(style.clone_overflow_x())
        && open(style.clone_overflow_y())
        && style.clone_opacity() >= 1.0
        && !crate::effects::any(style)
        && style.clone_isolation() == Isolation::Auto
        && !crate::paint::shows_inside_only(style)
}

/// What `perspective` does to what is in a box, about the point that is looked at.
fn perspective(style: &ComputedValues) -> Option<InSpace> {
    use style::values::generics::box_::Perspective;
    let Perspective::Length(far) = style.clone_perspective() else {
        return None;
    };
    let mut m = InSpace::identity();
    // Nearer than a pixel is as near as one (section 7.1).
    m.m34 = -1.0 / f64::from(far.0.px()).max(1.0);
    Some(m)
}

/// Whether what is flat stays in the plane.
fn is_level(m: &InSpace) -> bool {
    m.m13 == 0.0 && m.m23 == 0.0 && m.m43 == 0.0
}

/// Whether where a box is goes by more than what turns it in its own plane.
pub(crate) fn is_in_depth(dom: Dom<'_>, node: NodeId, style: &ComputedValues) -> bool {
    let Some(m) = in_space(style, Au(0), Au(0)) else {
        return false;
    };
    if m.m14 != 0.0 || m.m24 != 0.0 || m.m44 != 1.0 {
        return true;
    }
    let level = is_level(&m);
    if level && !is_shared(style) {
        return false;
    }
    let up = above(dom, node);
    let around = up.and_then(|up| {
        styled(dom, up, |s| {
            (!level && perspective(s).is_some()) || is_shared(s)
        })
    });
    around == Some(true)
}

fn moved_by(x: f64, y: f64, z: f64) -> InSpace {
    InSpace::translation(x, y, z)
}

fn px(v: Au) -> f64 {
    v.to_f64_px()
}

/// The point that a box is turned about, from its top left corner, with its depth.
fn origin(style: &ComputedValues, w: Au, h: Au) -> (Au, Au, f64) {
    let of = style.clone_transform_origin();
    (
        of.horizontal.to_used_value(w),
        of.vertical.to_used_value(h),
        f64::from(of.depth.px()),
    )
}

/// Where the box of `node` is, when that is in depth. `border` says where layout has left the
/// border box of an element: left, top, width and height.
#[must_use]
pub fn placed(
    dom: Dom<'_>,
    node: NodeId,
    border: &dyn Fn(NodeId) -> Option<[Au; 4]>,
) -> Option<Placed> {
    let [left, top, w, h] = border(node)?;
    let about = |s: &ComputedValues, [left, top, w, h]: [Au; 4]| {
        let (x, y, deep) = origin(s, w, h);
        let own = in_space(s, w, h).map(|m| {
            let m = moved_by(0.0, 0.0, -deep).then(&m);
            m.then(&moved_by(0.0, 0.0, deep))
        });
        let by = moved(s, w, h);
        // The point as it is before the box moves.
        let still = (px(left + x) - px(by.0), px(top + y) - px(by.1));
        (own, (left + x, top + y), still)
    };
    let (own, at, mut from) = styled(dom, node, |s| about(s, [left, top, w, h]))?;
    let mut all = own?;
    let middle = (
        px(left + w.scale_by(0.5)) - px(at.0),
        px(top + h.scale_by(0.5)) - px(at.1),
    );
    let deep = |m: &InSpace| {
        let z = m.m13 * middle.0 + m.m23 * middle.1 + m.m43;
        let w = m.m14 * middle.0 + m.m24 * middle.1 + m.m44;
        // What is behind the reader is before all the rest.
        let z = if w > 0.0 { z / w } else { f64::MAX };
        (z.clamp(-1e12, 1e12) * 1024.0).round() as i64
    };
    let before = (all.m13 == 0.0 && all.m23 == 0.0 && all.m14 == 0.0 && all.m24 == 0.0)
        .then(|| (deep(&all), all.is_backface_visible()));
    let mut shares = Vec::new();
    let mut up = above(dom, node);
    while let Some(n) = up.filter(|_| shares.len() < DEEPEST) {
        let next = styled(dom, n, |s| {
            let look = perspective(s);
            let shared = is_shared(s);
            if look.is_none() && !shared {
                return None;
            }
            let around = border(n)?;
            if let Some(look) = look {
                let [left, top, w, h] = around;
                let of = s.clone_perspective_origin();
                let x = px(left + of.horizontal.to_used_value(w));
                let y = px(top + of.vertical.to_used_value(h));
                let (dx, dy) = (from.0 - x, from.1 - y);
                all = all.then(&moved_by(dx, dy, 0.0)).then(&look);
                all = all.then(&moved_by(-dx, -dy, 0.0));
            }
            if !shared {
                return None;
            }
            shares.push(n);
            let (own, at, still) = about(s, around);
            if let Some(own) = own {
                all = all.then(&moved_by(from.0 - px(at.0), from.1 - px(at.1), 0.0));
                all = all.then(&own);
                from = still;
            }
            Some(())
        });
        if next.flatten().is_none() {
            break;
        }
        up = above(dom, n);
    }
    let near = deep(&all);
    let away = all.is_backface_visible();
    // Seen from behind, what is before the box that it is in is behind that.
    let before = before.map(|(z, own)| if own == away { z } else { -z });
    // Back to where it is counted from.
    let all = all.then(&moved_by(from.0 - px(at.0), from.1 - px(at.1), 0.0));
    let w = all.m44;
    let flat = [all.m11, all.m12, all.m21, all.m22].map(|v| v / w);
    let (to, far) = ([all.m41 / w, all.m42 / w], [all.m14 / w, all.m24 / w]);
    let numbers = flat.iter().chain(&to).chain(&far);
    let seen = w > 1e-6 && numbers.clone().all(|v| v.is_finite());
    let turn = seen.then(|| Turning {
        m: flat.map(|v| (v.clamp(-32_000.0, 32_000.0) * 65_536.0).round() as i32),
        at,
        to: (Au::from_f64_px(to[0]), Au::from_f64_px(to[1])),
        far: far.map(|v| {
            let v = v / 60.0 * 4_294_967_296.0;
            v.clamp(f64::from(i32::MIN), f64::from(i32::MAX)).round() as i32
        }),
    });
    Some(Placed {
        turn,
        shares,
        away,
        near,
        before,
    })
}
