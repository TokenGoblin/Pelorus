//! From what the style says is done to an element ([`px_css::effects`]) to where that is
//! on the page.

use px_css::effects::{Effects, Outline, Reach, Shadow};
use px_css::image_style::RefBox;

use super::*;
use crate::effects::{Effect, Filter, MaskPart, Polygon};

/// What is done to the box a unit begins with.
pub(super) struct Done {
    /// What of it is seen, when that is a rectangle, rounded or not.
    pub(super) clip: Option<Item>,
    /// What it is drawn through, and the point that is from.
    pub(super) effect: Option<(Effect, (Au, Au))>,
    /// What is done to what is behind it.
    pub(super) behind: Vec<Filter>,
    /// Its border box.
    pub(super) shape: RoundedRect,
}

/// What is done to `f`, which is as solid as `alpha`. With `apart` it is drawn by itself in any
/// case.
pub(super) fn of(
    tree: &FragmentTree,
    facts: &Facts,
    f: FragmentId,
    (alpha, apart): (u8, bool),
    styles: &Styles<'_, '_>,
) -> Option<Done> {
    let style = facts.style.get(f.index())?;
    let style = style.filter(|s| s.has_effects || apart)?;
    let fragment = tree.get(f)?;
    let node = fragment.node?;
    if fragment.kind != FragmentKind::Block {
        return None;
    }
    let border_box = frag_rect(fragment);
    let own = px_css::effects::effects(styles.dom, node);
    let shape = border_shape(border_box, &style, (true, true));
    let at = (border_box.x, border_box.y);
    let mut done = Done {
        clip: None,
        effect: None,
        behind: Vec::new(),
        shape: shape.unwrap_or_else(|| RoundedRect::new(border_box, [Corner::SQUARE_CORNER; 4])),
    };
    let mut effect = Effect {
        alpha,
        ..Effect::default()
    };
    if let Some((outline, around)) = &own.outline {
        let inner = |b: [Au; 4], s: RoundedRect| s.inset(b);
        let borders = border_widths(&style);
        let around = match around {
            RefBox::Border => done.shape,
            RefBox::Padding => inner(borders, done.shape),
            RefBox::Content => {
                let padding = px_css::image_style::replaced_style(styles.dom, node)
                    .map_or([Au(0); 4], |s| s.padding);
                inner(padding, inner(borders, done.shape))
            }
        };
        match outlined(outline, around) {
            Seen::Shape(shape) if shape.is_rounded() => {
                done.clip = Some(Item::PushRoundedClip { shape });
            }
            Seen::Shape(shape) => done.clip = Some(Item::PushClip { rect: shape.rect }),
            Seen::Polygon(mut p) => {
                for c in &mut p.corners {
                    *c = (c.0 - at.0, c.1 - at.1);
                }
                effect.outline = Some(p);
            }
        }
    }
    effect.mask = masks(
        &own,
        border_box,
        shape,
        &style,
        (styles.images, &styles.vectors),
    );
    effect.blend = own.blend;
    effect.filters = own.filters;
    done.behind = own.behind;
    if apart
        || effect
            != (Effect {
                alpha,
                ..Effect::default()
            })
    {
        done.effect = Some((effect, at));
    }
    Some(done)
}

enum Seen {
    Shape(RoundedRect),
    Polygon(Polygon),
}

fn outlined(outline: &Outline, around: RoundedRect) -> Seen {
    let b = around.rect;
    match outline {
        Outline::Box => Seen::Shape(around),
        Outline::Rect([top, right, bottom, left]) => {
            let (x, y) = (left.unwrap_or(Au(0)), top.unwrap_or(Au(0)));
            Seen::Shape(square(Rect {
                x: add(b.x, x),
                y: add(b.y, y),
                width: (right.unwrap_or(b.width) - x).max(Au(0)),
                height: (bottom.unwrap_or(b.height) - y).max(Au(0)),
            }))
        }
        Outline::Inset { sides, corners } => {
            let [top, right, bottom, left] = [
                sides[0].resolve(b.height),
                sides[1].resolve(b.width),
                sides[2].resolve(b.height),
                sides[3].resolve(b.width),
            ];
            let rect = Rect {
                x: add(b.x, left),
                y: add(b.y, top),
                width: (b.width - left - right).max(Au(0)),
                height: (b.height - top - bottom).max(Au(0)),
            };
            let corners = corners.map(|(x, y)| Corner {
                rx: resolve_radius(x, b.width),
                ry: resolve_radius(y, b.height),
                shape: CornerShape::ROUND,
            });
            Seen::Shape(RoundedRect::new(rect, corners))
        }
        Outline::Ellipse { center, x, y } => {
            let (cx, cy) = (center.0.resolve(b.width), center.1.resolve(b.height));
            let sides = ([cx, b.width - cx], [cy, b.height - cy]);
            let (rx, ry) = radii((*x, *y), sides, (b.width, b.height));
            let rect = Rect {
                x: add(b.x, cx - rx),
                y: add(b.y, cy - ry),
                width: Au(rx.0.saturating_mul(2)),
                height: Au(ry.0.saturating_mul(2)),
            };
            let corner = Corner {
                rx,
                ry,
                shape: CornerShape::ROUND,
            };
            Seen::Shape(RoundedRect::new(rect, [corner; 4]))
        }
        Outline::Polygon { even_odd, corners } => {
            let place = |(x, y): &(_, _)| -> (Au, Au) {
                let (x, y): (px_css::image_style::LenPct, px_css::image_style::LenPct) = (*x, *y);
                (add(b.x, x.resolve(b.width)), add(b.y, y.resolve(b.height)))
            };
            Seen::Polygon(Polygon {
                corners: corners.iter().map(place).collect(),
                even_odd: *even_odd,
            })
        }
    }
}

fn square(rect: Rect) -> RoundedRect {
    RoundedRect::new(rect, [Corner::SQUARE_CORNER; 4])
}

/// How far a circle or an ellipse goes from its center, which is so far from the sides of a
/// box that is as large as `size` (css-shapes-1, section 3.1).
fn radii(
    (x, y): (Reach, Option<Reach>),
    (across, down): ([Au; 2], [Au; 2]),
    size: (Au, Au),
) -> (Au, Au) {
    let long = |v: Au| i64::from(v.0);
    let back = |v: i64| Au(i32::try_from(v.max(0)).unwrap_or(i32::MAX));
    let root = |v: i64| v.max(0).isqrt();
    let far = |s: [Au; 2]| s.map(|v| long(v).abs());
    let (dx, dy) = (far(across), far(down));
    let least = |s: [i64; 2]| s[0].min(s[1]);
    let most = |s: [i64; 2]| s[0].max(s[1]);
    let to = |x: i64, y: i64| root(x.saturating_mul(x).saturating_add(y.saturating_mul(y)));
    let Some(y) = y else {
        let r = match x {
            // Of the diagonal over the root of two.
            Reach::Length(l) => {
                let (w, h) = (long(size.0), long(size.1));
                let sum = w.saturating_mul(w).saturating_add(h.saturating_mul(h));
                long(l.resolve(back(root(sum / 2))))
            }
            Reach::Closest => least(dx).min(least(dy)),
            Reach::Farthest => most(dx).max(most(dy)),
            Reach::ClosestCorner => to(least(dx), least(dy)),
            Reach::FarthestCorner => to(most(dx), most(dy)),
        };
        return (back(r), back(r));
    };
    let one = |r: Reach, sides: [i64; 2], size: Au| match r {
        Reach::Length(l) => long(l.resolve(size)),
        Reach::Closest => least(sides),
        Reach::Farthest => most(sides),
        // As the closest or farthest sides are to each other, through the corner.
        Reach::ClosestCorner => root(least(sides).saturating_pow(2).saturating_mul(2)),
        Reach::FarthestCorner => root(most(sides).saturating_pow(2).saturating_mul(2)),
    };
    (back(one(x, dx, size.0)), back(one(y, dy, size.1)))
}

/// The layers of the mask, from the corner of the border box, the last on top. One whose
/// picture is not there hides all, as nothing that is drawn does.
fn masks(
    own: &Effects,
    border_box: Rect,
    shape: Option<RoundedRect>,
    style: &PaintStyle,
    pictures: (&ImageSet, &imgpaint::VectorCache),
) -> Vec<MaskPart> {
    let home = |r: Rect| Rect {
        x: r.x - border_box.x,
        y: r.y - border_box.y,
        ..r
    };
    let shape = shape.map(|s| RoundedRect::new(home(s.rect), s.corners));
    own.mask
        .iter()
        .rev()
        .map(|m| {
            let mut picture = DisplayList::new();
            picture.items = imgpaint::background_items(
                &mut picture,
                home(border_box),
                shape,
                border_widths(style),
                std::slice::from_ref(&m.picture),
                pictures,
            );
            MaskPart {
                picture,
                composite: m.composite,
                luminance: m.luminance,
            }
        })
        .collect()
}

/// Draw the glyph run that is `run` in the list as each shadow has it, the last first.
pub(super) fn text_shadows(list: &mut DisplayList, shadows: &[Shadow], run: Item, alpha: u8) {
    let Item::GlyphRun {
        font,
        size,
        start,
        len,
        ..
    } = run
    else {
        return;
    };
    for s in shadows.iter().rev() {
        let Some(own) = list.run_glyphs(start, len).map(<[_]>::to_vec) else {
            return;
        };
        let glyphs: Vec<_> = own
            .into_iter()
            .map(|g| PositionedGlyph {
                x: add(g.x, s.x),
                y: add(g.y, s.y),
                ..g
            })
            .collect();
        let blurred = Effect {
            filters: vec![Filter::Blur(s.blur)],
            alpha: 255,
            ..Effect::default()
        };
        let effect = (s.blur > Au(0)).then(|| list.add_effect(blurred)).flatten();
        if let Some(effect) = effect {
            list.push(Item::PushEffect {
                effect,
                at: (Au(0), Au(0)),
            });
        }
        let _ = list.push_glyph_run(font, size, color(fade(s.color, alpha)), &glyphs);
        if effect.is_some() {
            list.push(Item::PopEffect);
        }
    }
}

/// The letters in a box, or in one piece of an inline box when they are on `line`: what
/// `background-clip: text` leaves of its background.
pub(super) fn letters(
    tree: &FragmentTree,
    facts: &Facts,
    f: FragmentId,
    line: Option<FragmentId>,
    styles: &Styles<'_, '_>,
) -> DisplayList {
    let mut out = DisplayList::new();
    let within = line.and_then(|_| tree.get(f)?.node);
    let mut stack = vec![line.unwrap_or(f)];
    while let Some(id) = stack.pop() {
        if tree.get(id).is_some_and(|f| f.kind == FragmentKind::Line) {
            emit_line(&mut out, tree, facts, id, styles, Ink::Shape(within));
        }
        stack.extend(tree.children(id));
    }
    out
}
