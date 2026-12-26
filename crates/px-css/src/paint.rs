//! The slice of computed style that painting reads, as plain data.
//!
//! Paint needs ten things from a box's computed style: whether it is visible,
//! its text colour, its background colour and clip, its four borders and whether
//! it clips overflow. Reading them needs stylo's types (`AbsoluteColor`,
//! `BorderStyle`, the `background-clip` list), and `px-layout` forbids floats while
//! `px-paint` should not name stylo, so the conversion lives here, once, and
//! hands out [`PaintStyle`]: no stylo type crosses this boundary.
//!
//! Colours are resolved: `currentcolor` is replaced by the element's `color`,
//! the value is converted to sRGB, and each channel is rounded to 8 bits.
//! Out-of-gamut and wide-gamut colours are clamped by that conversion; a later
//! unit can carry wider colour through if a rasterizer wants it.

use app_units::Au;
use px_dom::NodeId;
use style::computed_values::float::T as Float;
use style::computed_values::position::T as Position;
use style::properties::ComputedValues;
use style::properties::longhands::visibility::computed_value::T as Visibility;
use style::values::computed::{BorderStyle, ZIndex};
use style::values::generics::length::GenericLengthPercentageOrAuto as OrAuto;
use style::values::generics::text::GenericTextDecorationLength as Thickness;

use crate::image_style::{LenPct, RefBox, len_pct};
use crate::view::Dom;

/// Non-premultiplied sRGB, 8 bits per channel: `[r, g, b, a]`.
pub type Rgba = [u8; 4];

/// Which box `background-color` is painted to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackgroundClip {
    /// The default.
    BorderBox,
    PaddingBox,
    ContentBox,
}

/// How the line under, over or through text is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Decoration {
    #[default]
    Solid,
    Double,
    Dotted,
    Dashed,
    Wavy,
}

/// How a border or an outline is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineStyle {
    /// `none` and `hidden`.
    None,
    Solid,
    Double,
    Dotted,
    Dashed,
    Groove,
    Ridge,
    Inset,
    Outset,
}

impl From<BorderStyle> for LineStyle {
    fn from(s: BorderStyle) -> LineStyle {
        match s {
            BorderStyle::None | BorderStyle::Hidden => LineStyle::None,
            BorderStyle::Solid => LineStyle::Solid,
            BorderStyle::Double => LineStyle::Double,
            BorderStyle::Dotted => LineStyle::Dotted,
            BorderStyle::Dashed => LineStyle::Dashed,
            BorderStyle::Groove => LineStyle::Groove,
            BorderStyle::Ridge => LineStyle::Ridge,
            BorderStyle::Inset => LineStyle::Inset,
            BorderStyle::Outset => LineStyle::Outset,
        }
    }
}

/// One border side as painting sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaintBorder {
    /// Used width: zero when the style is `none` or `hidden` (CSS 2.1 section 8.5.1).
    pub width: Au,
    pub style: LineStyle,
    pub color: Rgba,
}

/// One radius component as painting sees it: `abs + pct * basis`, where `basis`
/// is the border-box width (horizontal radius) or height (vertical radius).
///
/// A `<length-percentage>` is linear in its basis (`calc()` with `min`/`max` is
/// not, and is approximated by its value at the two sample points). Storing the
/// two coefficients keeps the conversion here, where floats are allowed, and the
/// resolution against the box in `px-paint`, where they are not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RadiusLen {
    /// The length part.
    pub abs: Au,
    /// The percentage part in 1/2^20: `basis * pct / 2^20` Au.
    pub pct: i32,
}

/// The shape of one corner: `corner-*-shape` as the exponent of its
/// superellipse. See `px_paint::display_list::CornerShape`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CornerKind {
    /// `superellipse(K)` for `K >= 0` (`round` is 1, `squircle` 2, `bevel` 0),
    /// as `n = 2^K` in 1/16, saturated. `square` (K = infinity) is `u16::MAX`.
    Convex(u16),
    /// `K < 0` (`scoop` is -1), as `n = 2^-K` in 1/16. `notch` is `u16::MAX`.
    Concave(u16),
}

impl CornerKind {
    /// `round`, the initial value.
    pub const ROUND: CornerKind = CornerKind::Convex(32);
}

/// One corner: elliptical radii and shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaintCorner {
    /// Horizontal radius.
    pub x: RadiusLen,
    /// Vertical radius.
    pub y: RadiusLen,
    /// `corner-*-shape`.
    pub kind: CornerKind,
}

/// What of a table is only seen where its cells are (CSS 2.1, section 17.5.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TablePart {
    /// Any other box.
    #[default]
    None,
    /// A row.
    Row,
    /// A group of rows.
    Rows,
    /// A column, or a group of those.
    Column,
}

/// What painting reads from one element's computed style.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaintStyle {
    /// `visibility: visible`. `hidden` and `collapse` paint nothing of this box
    /// but do not hide visible descendants.
    pub visible: bool,
    /// `pointer-events` is not `none`: a click lands on the box and not on what is
    /// under it.
    pub touchable: bool,
    /// The computed `color`: the text colour.
    pub color: Rgba,
    /// What letters are filled with instead, if the page says so.
    pub text_fill: Option<Rgba>,
    /// `text-decoration-color`, `currentcolor` resolved: what an underline,
    /// overline or line-through this element declares is drawn in.
    pub decoration_color: Rgba,
    /// `text-decoration-style`: how that line is drawn.
    pub decoration_style: Decoration,
    /// `text-decoration-thickness`, unless the font says it.
    pub decoration_thickness: Option<Au>,
    /// `text-underline-offset`: how far below the baseline an underline is, unless the font
    /// says that.
    pub underline_offset: Option<Au>,
    /// `text-decoration-skip-ink`: a line under this text stops for the letters it meets.
    pub skips_ink: bool,
    /// `background-color`, `currentcolor` resolved.
    pub background: Rgba,
    /// The clip of the last background layer, which is the one the colour layer
    /// belongs to (css-backgrounds-3 section 2.2).
    pub background_clip: BackgroundClip,
    /// Borders in CSS order: top, right, bottom, left.
    pub borders: [PaintBorder; 4],
    /// Painted with the positioned boxes: `position` is anything but `static`, or
    /// the box is a stacking context for another reason.
    pub positioned: bool,
    /// The computed `z-index`: `None` for `auto`, except that a box that is a
    /// stacking context whatever its `z-index` (fixed, sticky, transformed) has 0.
    pub z_index: Option<i32>,
    /// `float` is not `none` (and the box is not absolutely positioned, which
    /// computes `float` to `none` by CSS 2.1 section 9.7).
    pub floated: bool,
    /// What is in it are items of a flex or grid container, each drawn as a whole
    /// (css-flexbox-1 section 5.4, css-grid-1 section 17).
    pub holds_items: bool,
    /// `border-radius` and `corner-shape`, corners in the order top-left,
    /// top-right, bottom-right, bottom-left.
    pub corners: [PaintCorner; 4],
    /// `opacity` as an 8-bit alpha. Below 255 the element is a stacking context.
    pub opacity: u8,
    /// `display: inline`: a box made of pieces on lines, which paint has no single
    /// place to group (see `px_paint::build`).
    pub inline_box: bool,
    /// The part of a table around its cells that this is.
    pub part: TablePart,
    /// `outline`, when it draws anything.
    pub outline: Option<PaintOutline>,
    /// `box-shadow` is not `none`; [`box_shadows`] lists them.
    pub has_shadows: bool,
    /// `background-image` has a layer that is not `none`.
    pub has_background_image: bool,
    /// How the box is turned, unless it is not.
    pub turned: Option<Turned>,
    /// Where it is goes by more than that ([`crate::space`]).
    pub in_depth: bool,
    /// What is in it is in one space with it.
    pub shares_space: bool,
    /// `backface-visibility: hidden`.
    pub one_sided: bool,
    /// `backface-visibility: hidden`, and it is turned so that its back is in front:
    /// neither it nor what is in it is there.
    pub turned_away: bool,
    /// Something is done to it once it is drawn ([`crate::effects::effects`]).
    pub has_effects: bool,
    /// One of them is that it is mixed with what is behind it (`mix-blend-mode`).
    pub blends: bool,
    /// `text-shadow` is not `none`.
    pub has_text_shadows: bool,
    /// `background-clip: text`: the background is seen only where the text is.
    pub background_on_text: bool,
    /// `background-clip: content-box` for the colour: the padding, which it leaves free.
    pub background_inset: [Au; 4],
    /// The reader may make it larger, and sees where ([`crate::lacking::resizes`]).
    pub resizes: bool,
    /// `border-image` is not `none` ([`crate::image_style::border_image`]).
    pub has_border_image: bool,
    /// `-webkit-text-stroke`: how wide a line goes around each letter, half of it on either
    /// side of its edge, and in what.
    pub text_stroke: Option<(Au, Rgba)>,
}

/// What `transform`, `rotate` and `scale` do to a box besides moving it, which layout does
/// ([`moved`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Turned {
    /// `x` becomes `m[0] x + m[2] y` and `y` becomes `m[1] x + m[3] y`, in 1/65536.
    pub m: [i32; 4],
    /// The point of its border box that stays where it is.
    pub origin: (LenPct, LenPct),
}

/// An `outline`: a line outside the border edge that takes no space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaintOutline {
    pub width: Au,
    /// `outline-offset`: the gap from the border edge, negative inwards.
    pub offset: Au,
    pub style: LineStyle,
    pub color: Rgba,
}

/// One `box-shadow`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoxShadow {
    pub x: Au,
    pub y: Au,
    /// The blur radius, never negative (twice the standard deviation).
    pub blur: Au,
    pub spread: Au,
    pub color: Rgba,
    pub inset: bool,
}

/// Most shadows painted for one box.
pub const MAX_SHADOWS: usize = 16;

/// The shadows of `node`, first listed first (the topmost), at most
/// [`MAX_SHADOWS`]. A fully transparent one is left out.
#[must_use]
pub fn box_shadows(dom: Dom<'_>, node: NodeId) -> Vec<BoxShadow> {
    let Some(view) = dom.node(node) else {
        return Vec::new();
    };
    let Some(element) = crate::dom::StyleElement::new(view) else {
        return Vec::new();
    };
    let Some(data) = style::dom::TElement::borrow_data(&element) else {
        return Vec::new();
    };
    let style = data.styles.primary();
    style
        .get_effects()
        .box_shadow
        .0
        .iter()
        .take(MAX_SHADOWS)
        .map(|s| BoxShadow {
            x: Au(s.base.horizontal.to_i32_au()),
            y: Au(s.base.vertical.to_i32_au()),
            blur: Au(s.base.blur.0.to_i32_au().max(0)),
            spread: Au(s.spread.to_i32_au()),
            color: rgba(style.resolve_color(&s.base.color)),
            inset: s.inset,
        })
        .filter(|s| s.color[3] > 0)
        .collect()
}

fn outline(style: &ComputedValues) -> Option<PaintOutline> {
    let o = style.get_outline();
    let width = o.outline_width.0;
    if o.outline_style.none_or_hidden() || width <= Au(0) {
        return None;
    }
    let color = rgba(style.resolve_color(&o.outline_color));
    (color[3] > 0).then_some(PaintOutline {
        width,
        offset: o.outline_offset,
        style: match o.outline_style {
            // `auto` is the browser's own focus ring: a plain line here.
            style::values::specified::outline::OutlineStyle::Auto => LineStyle::Solid,
            style::values::specified::outline::OutlineStyle::BorderStyle(s) => s.into(),
        },
        color,
    })
}

/// Linear coefficients of a radius component.
pub(crate) fn radius_len(lp: &style::values::computed::NonNegativeLengthPercentage) -> RadiusLen {
    let (abs, slope) = crate::image_style::parts(&lp.0);
    RadiusLen {
        abs: Au(abs),
        pct: i32::try_from(slope.clamp(-(1 << 28), 1 << 28)).unwrap_or(0),
    }
}

/// `n = 2^|K|` in 1/16, rounded half up and saturated at `u16::MAX` (which means
/// "infinite": a square or a notch). Uses `exp2`, which is a float operation, in
/// the one crate allowed floats; what crosses into `px-paint` is an integer.
fn exponent16(k: f32) -> u16 {
    if k.is_nan() {
        return 32;
    }
    let k = k.abs();
    if !k.is_finite() || k >= 12.0 {
        return u16::MAX;
    }
    let n = (k.exp2() * 16.0).round();
    if n >= f32::from(u16::MAX) {
        u16::MAX
    } else {
        n as u16
    }
}

fn corner_kind(shape: style::values::computed::corner_shape::CornerShape) -> CornerKind {
    if shape.k.is_nan() {
        CornerKind::ROUND
    } else if shape.k >= 0.0 {
        CornerKind::Convex(exponent16(shape.k))
    } else {
        CornerKind::Concave(exponent16(shape.k))
    }
}

/// Convert a resolved colour to 8-bit sRGB.
pub(crate) fn rgba(color: style::color::AbsoluteColor) -> Rgba {
    let c = color.into_srgb_legacy();
    let channel = |v: f32| -> u8 {
        if v.is_nan() {
            return 0;
        }
        // Clamped first, so the cast cannot saturate on its own.
        (v.clamp(0.0, 1.0) * 255.0).round() as u8
    };
    [
        channel(c.components.0),
        channel(c.components.1),
        channel(c.components.2),
        channel(c.alpha),
    ]
}

fn border(
    style: &ComputedValues,
    width: Au,
    s: BorderStyle,
    color: &style::values::computed::Color,
) -> PaintBorder {
    let line = LineStyle::from(s);
    PaintBorder {
        width: if line == LineStyle::None {
            Au(0)
        } else {
            width
        },
        style: line,
        color: rgba(style.resolve_color(color)),
    }
}

/// Whether this box's own `border-*` properties are not painted by the box itself.
///
/// CSS 2.1 section 17.6: borders do not apply to rows, row groups, columns and
/// column groups in the separated model, and in the collapsing model they apply to
/// nothing but are resolved per grid edge by table layout, which emits one filled
/// rectangle per resolved segment. Painting the computed borders as well would
/// draw every edge twice, once wrongly.
fn table_borders_not_drawn_by_box(style: &ComputedValues) -> bool {
    use style::values::specified::box_::DisplayInside as I;
    let inside = style.clone_display().inside();
    let collapsed = style.get_inherited_table().clone_border_collapse()
        == style::computed_values::border_collapse::T::Collapse;
    match inside {
        I::TableRow | I::TableRowGroup | I::TableHeaderGroup | I::TableFooterGroup => true,
        I::TableColumn | I::TableColumnGroup => true,
        I::Table | I::TableCell => collapsed,
        _ => false,
    }
}

/// One border side as the collapsing border model's conflict resolution sees it
/// (CSS 2.1 section 17.6.2.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CollapsedSide {
    /// Used width: zero when the style is `none` or `hidden`.
    pub width: Au,
    /// Style rank: 0 for `none`, then inset, groove, outset, ridge, dotted,
    /// dashed, solid, double in ascending precedence.
    pub style: u8,
    /// `border-style: hidden`, which suppresses every other border on the edge.
    pub hidden: bool,
    pub color: Rgba,
}

impl CollapsedSide {
    /// How the line is drawn (section 17.6.2): it belongs to the boxes on both its sides, so
    /// what is set into the page all around is a ridge here, and what is raised is a groove.
    #[must_use]
    pub fn line(&self) -> LineStyle {
        match self.style {
            0 => LineStyle::None,
            1 | 4 => LineStyle::Ridge,
            2 | 3 => LineStyle::Groove,
            5 => LineStyle::Dotted,
            6 => LineStyle::Dashed,
            8 => LineStyle::Double,
            _ => LineStyle::Solid,
        }
    }
}

/// The four borders of `style` for the collapsing model, in order top, right,
/// bottom, left. Unlike [`paint_style_of`] this is not zeroed for table boxes.
#[must_use]
pub fn collapsed_sides(style: &ComputedValues) -> [CollapsedSide; 4] {
    let b = style.get_border();
    let side = |w: Au, s: BorderStyle, c: &style::values::computed::Color| {
        let rank = match s {
            BorderStyle::None | BorderStyle::Hidden => 0,
            BorderStyle::Inset => 1,
            BorderStyle::Groove => 2,
            BorderStyle::Outset => 3,
            BorderStyle::Ridge => 4,
            BorderStyle::Dotted => 5,
            BorderStyle::Dashed => 6,
            BorderStyle::Solid => 7,
            BorderStyle::Double => 8,
        };
        CollapsedSide {
            width: if rank == 0 { Au(0) } else { w },
            style: rank,
            hidden: matches!(s, BorderStyle::Hidden),
            color: rgba(style.resolve_color(c)),
        }
    };
    [
        side(
            b.border_top_width.0,
            b.border_top_style,
            &b.border_top_color,
        ),
        side(
            b.border_right_width.0,
            b.border_right_style,
            &b.border_right_color,
        ),
        side(
            b.border_bottom_width.0,
            b.border_bottom_style,
            &b.border_bottom_color,
        ),
        side(
            b.border_left_width.0,
            b.border_left_style,
            &b.border_left_color,
        ),
    ]
}

/// Whether this box is a containing block for its fixed descendants, as well as its
/// absolutely positioned ones: it has a transform, a perspective or a filter, or
/// says it will have (css-transforms-1 section 3, filter-effects-1 section 5,
/// css-will-change-1 section 3), or `contain` says so. Each of these is a stacking context too. `transform` does not apply to an inline box, and
/// nothing asks about one.
#[must_use]
pub fn contains_fixed(style: &ComputedValues) -> bool {
    use style::values::generics::transform::{GenericRotate, GenericScale, GenericTranslate};
    use style::values::specified::box_::WillChangeBits;
    !style.clone_transform().0.is_empty()
        || !matches!(style.clone_translate(), GenericTranslate::None)
        || !matches!(style.clone_rotate(), GenericRotate::None)
        || !matches!(style.clone_scale(), GenericScale::None)
        || !matches!(
            style.clone_perspective(),
            style::values::generics::box_::Perspective::None
        )
        || style.clone_transform_style() == style::computed_values::transform_style::T::Preserve3d
        || !style.clone_filter().0.is_empty()
        || !style.get_effects().backdrop_filter.0.is_empty()
        || style
            .clone_will_change()
            .bits
            .intersects(WillChangeBits::TRANSFORM | WillChangeBits::PERSPECTIVE)
        || is_apart(style)
}

/// All that `translate`, `rotate`, `scale` and `transform` do to a border box of this size, in
/// that order (css-transforms-2, section 5): the four factors, and how far it moves, in px.
/// What is turned out of the plane is seen from straight in front. `None` for nothing.
fn matrix(style: &ComputedValues, w: Au, h: Au) -> Option<([f64; 4], (f64, f64))> {
    let m = in_space(style, w, h)?;
    let finite = [m.m11, m.m12, m.m21, m.m22, m.m41, m.m42];
    if !finite.iter().all(|v| v.is_finite()) {
        return None;
    }
    Some(([m.m11, m.m12, m.m21, m.m22], (m.m41, m.m42)))
}

/// The same for something that parts are of another box for: the four factors, then how far
/// it moves across and down, each as pixels and as hundredths of that box's width and height.
pub(crate) fn moves(style: &ComputedValues) -> Option<[f64; 10]> {
    let wide = Au::from_px(100);
    let ([a, b, c, d], still) = matrix(style, Au(0), Au(0))?;
    let (across, down) = (matrix(style, wide, Au(0))?.1, matrix(style, Au(0), wide)?.1);
    let part = |with: f64, without: f64| with - without;
    Some([
        a,
        b,
        c,
        d,
        still.0,
        part(across.0, still.0),
        part(down.0, still.0),
        still.1,
        part(across.1, still.1),
        part(down.1, still.1),
    ])
}

pub(crate) type InSpace = euclid::default::Transform3D<f64>;

/// The same with the depth that it has.
pub(crate) fn in_space(style: &ComputedValues, w: Au, h: Au) -> Option<InSpace> {
    use style::values::computed::transform::TransformOperation as Op;
    use style::values::generics::transform::{GenericRotate, GenericScale, GenericTranslate};
    let (to, by, times) = (
        style.clone_translate(),
        style.clone_rotate(),
        style.clone_scale(),
    );
    let mut all = Vec::new();
    if let GenericTranslate::Translate(x, y, z) = to {
        all.push(Op::Translate3D(x, y, z));
    }
    match by {
        GenericRotate::None => {}
        GenericRotate::Rotate(a) => all.push(Op::Rotate(a)),
        GenericRotate::Rotate3D(x, y, z, a) => all.push(Op::Rotate3D(x, y, z, a)),
    }
    if let GenericScale::Scale(x, y, z) = times {
        all.push(Op::Scale3D(x, y, z));
    }
    all.extend(style.clone_transform().0.iter().cloned());
    multiplied(all, w, h)
}

/// What all of these do to a border box of this size, one after the other. `None` for nothing.
fn multiplied(
    all: Vec<style::values::computed::transform::TransformOperation>,
    w: Au,
    h: Au,
) -> Option<InSpace> {
    use style::values::computed::Length;
    if all.is_empty() {
        return None;
    }
    let size = euclid::default::Size2D::new(Length::from(w), Length::from(h));
    let size = euclid::default::Rect::new(euclid::default::Point2D::zero(), size);
    let all = style::values::generics::transform::GenericTransform(all.into());
    let (mut m, _) = all
        .to_transform_3d_matrix_f64(Some(&size.cast_unit()))
        .ok()?;
    // What has no way back is not seen, though it may only have lost its depth
    // (css-transforms-1, section 13).
    if m.m33 == 0.0 && m.determinant() == 0.0 {
        (m.m11, m.m12, m.m21, m.m22) = (0.0, 0.0, 0.0, 0.0);
    }
    Some(m)
}

/// Whether the back of an element is in front (css-transforms-2, section 6): by how it is
/// turned itself, and by how all are turned that it is in one space with.
fn turned_away(dom: Dom<'_>, node: NodeId, style: &ComputedValues) -> bool {
    let mut whole = in_space(style, Au(0), Au(0)).unwrap_or_else(InSpace::identity);
    let around = dom.arena().ancestors(node);
    for up in around {
        let Some(element) = dom.node(up).and_then(crate::dom::StyleElement::new) else {
            break;
        };
        let Some(data) = style::dom::TElement::borrow_data(&element) else {
            break;
        };
        let style = data.styles.primary();
        if !crate::space::is_shared(style) {
            break;
        }
        if let Some(m) = in_space(style, Au(0), Au(0)) {
            whole = whole.then(&m);
        }
    }
    whole.is_backface_visible()
}

/// How far a border box of this size moves.
#[must_use]
pub fn moved(style: &ComputedValues, w: Au, h: Au) -> (Au, Au) {
    let by = matrix(style, w, h).map_or((0.0, 0.0), |m| m.1);
    (Au::from_f64_px(by.0), Au::from_f64_px(by.1))
}

/// The `transform` of an element that has been styled as a script reads it: what it comes to
/// for a border box of this size, as a matrix (css-transforms-2, section 14.1).
#[must_use]
pub fn transform_text(root: &crate::view::StyleRoot, id: NodeId, w: Au, h: Au) -> Option<String> {
    let data = root.data().borrow(id)?;
    let style = data.styles.get_primary()?;
    let Some(mut m) = multiplied(style.clone_transform().0.to_vec(), w, h) else {
        return Some("none".to_owned());
    };
    // The page's own pixels, however large it is shown.
    let zoom = f64::from(style.effective_zoom.value());
    for v in [&mut m.m41, &mut m.m42, &mut m.m43] {
        *v /= zoom;
    }
    for v in [&mut m.m14, &mut m.m24, &mut m.m34] {
        *v *= zoom;
    }
    let list = |all: &[f64]| {
        let one = |v: &f64| {
            let text = format!("{v:.6}");
            let text = text.trim_end_matches('0').trim_end_matches('.');
            if text == "-0" { "0" } else { text }.to_owned()
        };
        all.iter().map(one).collect::<Vec<_>>().join(", ")
    };
    Some(if m.is_2d() {
        let flat = [m.m11, m.m12, m.m21, m.m22, m.m41, m.m42];
        format!("matrix({})", list(&flat))
    } else {
        format!("matrix3d({})", list(&m.to_array()))
    })
}

/// How far an element that has been styled moves by what it says itself, with a border box
/// of this size. `None` for one that is where layout put it.
#[must_use]
pub fn moves_by(root: &crate::view::StyleRoot, id: NodeId, w: Au, h: Au) -> Option<(Au, Au)> {
    let data = root.data().borrow(id)?;
    let by = moved(data.styles.get_primary()?, w, h);
    (by != (Au(0), Au(0))).then_some(by)
}

/// Whether what is placed in an element that has been styled is placed by it, though it may
/// not be placed itself.
#[must_use]
pub fn is_held_in(root: &crate::view::StyleRoot, id: NodeId) -> bool {
    let data = root.data().borrow(id);
    let style = data.as_ref().and_then(|d| d.styles.get_primary());
    style.is_some_and(|s| contains_fixed(s))
}

/// How a box is turned. That does not go by its size.
fn turned(style: &ComputedValues) -> Option<Turned> {
    let (m, _) = matrix(style, Au(0), Au(0))?;
    let m = m.map(|v| (v.clamp(-32_000.0, 32_000.0) * 65_536.0).round() as i32);
    let origin = style.clone_transform_origin();
    (m != [1 << 16, 0, 0, 1 << 16]).then(|| Turned {
        m,
        origin: (len_pct(&origin.horizontal), len_pct(&origin.vertical)),
    })
}

/// Whether an element that has been styled is turned or stretched.
#[must_use]
pub fn is_turned(root: &crate::view::StyleRoot, id: NodeId) -> bool {
    let data = root.data().borrow(id);
    let style = data.as_ref().and_then(|d| d.styles.get_primary());
    style.is_some_and(|s| turned(s).is_some())
}

/// What an element that has been styled says of itself, and `false` for others.
fn says(
    root: &crate::view::StyleRoot,
    id: NodeId,
    f: impl FnOnce(&ComputedValues) -> bool,
) -> bool {
    let data = root.data().borrow(id);
    let style = data.as_ref().and_then(|d| d.styles.get_primary());
    style.is_some_and(|s| f(s))
}

/// Whether the background of the root element, or of the body in its place, is that of the whole
/// page: not if it has no box, or keeps what it has to itself (CSS Backgrounds 3, section 2.11).
#[must_use]
pub fn is_seen_behind_all(root: &crate::view::StyleRoot, id: NodeId) -> bool {
    use style::values::specified::box_::Contain;
    says(root, id, |s| {
        let d = s.clone_display();
        let has_box = !d.is_none() && !d.is_contents();
        has_box && s.get_box().contain == Contain::empty()
    })
}

/// Whether an element is a part of lines and no box in them.
#[must_use]
pub fn is_inline(root: &crate::view::StyleRoot, id: NodeId) -> bool {
    use style::values::specified::box_::Display;
    says(root, id, |s| s.clone_display() == Display::Inline)
}

/// Whether an element is a table.
#[must_use]
pub fn is_table(root: &crate::view::StyleRoot, id: NodeId) -> bool {
    use style::values::specified::box_::DisplayInside;
    says(root, id, |s| {
        s.clone_display().inside() == DisplayInside::Table
    })
}

/// Whether an element is the caption of a table.
#[must_use]
pub fn is_caption(root: &crate::view::StyleRoot, id: NodeId) -> bool {
    use style::values::specified::box_::DisplayOutside;
    says(root, id, |s| {
        s.clone_display().outside() == DisplayOutside::TableCaption
    })
}

/// Whether an element is a block that what comes next goes below.
#[must_use]
pub fn is_in_the_way(root: &crate::view::StyleRoot, id: NodeId) -> bool {
    use style::computed_values::position::T as Position;
    use style::values::specified::box_::DisplayOutside;
    says(root, id, |s| {
        s.clone_display().outside() == DisplayOutside::Block
            && s.clone_float() == Float::None
            && !matches!(s.clone_position(), Position::Absolute | Position::Fixed)
    })
}

/// How far what is in an element is from its edges by its borders and its padding: top,
/// right, bottom, left. Without what is a part of a width.
#[must_use]
pub fn insides(root: &crate::view::StyleRoot, id: NodeId) -> [Au; 4] {
    let data = root.data().borrow(id);
    let Some(s) = data.as_ref().and_then(|d| d.styles.get_primary()) else {
        return [Au(0); 4];
    };
    let of = |p: style::values::computed::NonNegativeLengthPercentage| {
        p.0.to_length().map_or(Au(0), Au::from)
    };
    let padding = [
        of(s.clone_padding_top()),
        of(s.clone_padding_right()),
        of(s.clone_padding_bottom()),
        of(s.clone_padding_left()),
    ];
    let borders = border_widths(root, id).unwrap_or_default();
    let mut out = borders;
    for (o, p) in out.iter_mut().zip(padding) {
        *o += p;
    }
    out
}

/// The widths of the borders of an element that has been styled: top, right, bottom, left.
#[must_use]
pub fn border_widths(root: &crate::view::StyleRoot, id: NodeId) -> Option<[Au; 4]> {
    let data = root.data().borrow(id)?;
    Some(
        paint_style_of(data.styles.get_primary()?)
            .borders
            .map(|b| b.width),
    )
}

/// Whether anything is drawn of a box itself: a border, a background, a shadow or an
/// outline.
#[must_use]
pub fn is_decorated(style: &ComputedValues) -> bool {
    let paint = paint_style_of(style);
    paint.borders.iter().any(|b| b.width > Au(0))
        || paint.background[3] > 0
        || paint.has_background_image
        || paint.has_shadows
        || paint.outline.is_some()
}

/// `corner-shape: squircle`.
const SQUIRCLE: CornerKind = CornerKind::Convex(64);

/// Read the paint-relevant parts of `style`.
#[must_use]
pub fn paint_style_of(style: &ComputedValues) -> PaintStyle {
    let b = style.get_border();
    let on = crate::image_style::clip_of_color(style);
    let clip = match on {
        Some(RefBox::Padding) => BackgroundClip::PaddingBox,
        Some(RefBox::Content) => BackgroundClip::ContentBox,
        _ => BackgroundClip::BorderBox,
    };
    let look = std::cell::OnceCell::new();
    let keeps_look = || *look.get_or_init(|| crate::controls::keeps_look(style));
    let corner = |r: &style::values::computed::BorderCornerRadius,
                  shape: style::values::computed::corner_shape::CornerShape| {
        let (mut x, mut y) = (radius_len(&r.0.width), radius_len(&r.0.height));
        let mut own = crate::controls::is_own_corner(style, x);
        if own && !keeps_look() {
            own = false;
            (x, y) = (RadiusLen::default(), RadiusLen::default());
        }
        let kind = match corner_kind(shape) {
            // Ours are for the corners that we gave it.
            crate::controls::CORNERS if own => SQUIRCLE,
            crate::controls::CORNERS => CornerKind::ROUND,
            kind => kind,
        };
        PaintCorner { x, y, kind }
    };
    let mut borders = [
        border(
            style,
            b.border_top_width.0,
            b.border_top_style,
            &b.border_top_color,
        ),
        border(
            style,
            b.border_right_width.0,
            b.border_right_style,
            &b.border_right_color,
        ),
        border(
            style,
            b.border_bottom_width.0,
            b.border_bottom_style,
            &b.border_bottom_color,
        ),
        border(
            style,
            b.border_left_width.0,
            b.border_left_style,
            &b.border_left_color,
        ),
    ];
    if table_borders_not_drawn_by_box(style) {
        for side in &mut borders {
            side.width = Au(0);
            side.style = LineStyle::None;
        }
    }
    // css-position-3 section 2.1 and css-transforms-1 section 3.
    let em = style.get_font().clone_font_size().computed_size().into();
    let context = matches!(style.clone_position(), Position::Fixed | Position::Sticky)
        || contains_fixed(style)
        || crate::effects::context(style);
    PaintStyle {
        has_effects: crate::effects::any(style),
        blends: crate::effects::blends(style),
        background_inset: match clip {
            BackgroundClip::ContentBox => crate::image_style::padding_of(style),
            _ => [Au(0); 4],
        },
        has_border_image: !matches!(
            b.border_image_source,
            style::values::generics::image::GenericImage::None
        ),
        resizes: crate::lacking::resizes(style) != (false, false),
        text_stroke: crate::lacking::text_stroke(style).map(|(w, c)| (w, rgba(c))),
        background_on_text: on.is_none(),
        has_text_shadows: !style.get_inherited_text().text_shadow.0.is_empty(),
        // Rounded like a colour's alpha, and never up to opaque: a stacking
        // context stays one.
        opacity: match style.get_effects().clone_opacity() {
            o if o >= 1.0 => 255,
            o => (o.clamp(0.0, 1.0) * 255.0).round().min(254.0) as u8,
        },
        part: {
            use style::values::specified::box_::DisplayInside as I;
            match style.clone_display().inside() {
                I::TableRow => TablePart::Row,
                I::TableRowGroup | I::TableHeaderGroup | I::TableFooterGroup => TablePart::Rows,
                I::TableColumn | I::TableColumnGroup => TablePart::Column,
                _ => TablePart::None,
            }
        },
        inline_box: {
            use style::values::specified::box_::{DisplayInside, DisplayOutside};
            let d = style.clone_display();
            d.outside() == DisplayOutside::Inline && d.inside() == DisplayInside::Flow
        },
        outline: outline(style),
        has_shadows: !style.get_effects().box_shadow.0.is_empty(),
        has_background_image: style
            .get_background()
            .background_image
            .0
            .iter()
            .any(|i| !matches!(i, style::values::generics::image::GenericImage::None)),
        corners: [
            corner(&b.border_top_left_radius, b.clone_corner_top_left_shape()),
            corner(&b.border_top_right_radius, b.clone_corner_top_right_shape()),
            corner(
                &b.border_bottom_right_radius,
                b.clone_corner_bottom_right_shape(),
            ),
            corner(
                &b.border_bottom_left_radius,
                b.clone_corner_bottom_left_shape(),
            ),
        ],
        touchable: style.clone_pointer_events()
            != style::values::specified::ui::PointerEvents::None,
        visible: style.get_inherited_box().clone_visibility() == Visibility::Visible,
        color: rgba(style.get_inherited_text().clone_color()),
        text_fill: crate::lacking::text_fill(style).map(rgba),
        decoration_color: rgba(
            style.resolve_color(&style.get_text().clone_text_decoration_color()),
        ),
        decoration_style: {
            use style::computed_values::text_decoration_style::T;
            match style.get_text().clone_text_decoration_style() {
                T::Double => Decoration::Double,
                T::Dotted => Decoration::Dotted,
                T::Dashed => Decoration::Dashed,
                T::Wavy => Decoration::Wavy,
                T::Solid | T::MozNone => Decoration::Solid,
            }
        },
        decoration_thickness: match &style.get_text().text_decoration_thickness {
            Thickness::LengthPercentage(l) => Some(l.to_used_value(em).max(Au(0))),
            Thickness::Auto | Thickness::FromFont => None,
        },
        underline_offset: match &style.get_inherited_text().text_underline_offset {
            OrAuto::LengthPercentage(l) => Some(l.to_used_value(em)),
            OrAuto::Auto => None,
        },
        skips_ink: crate::lacking::skips_ink(style),
        background: rgba(style.resolve_color(&style.get_background().clone_background_color())),
        background_clip: clip,
        borders,
        turned: turned(style),
        shares_space: crate::space::is_shared(style),
        one_sided: style.clone_backface_visibility()
            == style::computed_values::backface_visibility::T::Hidden,
        // For the element to say, which knows what it is in.
        in_depth: false,
        turned_away: false,
        positioned: context || !matches!(style.clone_position(), Position::Static),
        z_index: match style.clone_z_index() {
            ZIndex::Integer(n) => Some(n),
            ZIndex::Auto => context.then_some(0),
        },
        floated: !matches!(style.clone_float(), Float::None)
            && !matches!(style.clone_position(), Position::Absolute | Position::Fixed),
        holds_items: matches!(
            style.clone_display().inside(),
            style::values::specified::box_::DisplayInside::Flex
                | style::values::specified::box_::DisplayInside::Grid
        ),
    }
}

/// What the pointer is to look like over something.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pointing {
    Default,
    Text,
    Hand,
    Busy,
    Cross,
    Move,
    Forbidden,
    Across,
    UpDown,
    Falling,
    Rising,
}

/// `cursor`, unless it is `auto`. A page cannot take the pointer away or draw one of its own:
/// the reader is to see where they press.
#[must_use]
pub fn pointing(dom: Dom<'_>, node: NodeId) -> Option<Pointing> {
    use style::values::specified::ui::CursorKind as K;
    let element = crate::dom::StyleElement::new(dom.node(node)?)?;
    let data = style::dom::TElement::borrow_data(&element)?;
    let kind = data
        .styles
        .primary()
        .get_inherited_ui()
        .clone_cursor()
        .keyword;
    Some(match kind {
        K::Auto => return None,
        K::Pointer | K::Grab | K::Grabbing | K::ZoomIn | K::ZoomOut => Pointing::Hand,
        K::Text | K::VerticalText => Pointing::Text,
        K::Wait | K::Progress => Pointing::Busy,
        K::Crosshair | K::Cell => Pointing::Cross,
        K::Move | K::AllScroll => Pointing::Move,
        K::NoDrop | K::NotAllowed => Pointing::Forbidden,
        K::EResize | K::WResize | K::EwResize | K::ColResize => Pointing::Across,
        K::NResize | K::SResize | K::NsResize | K::RowResize => Pointing::UpDown,
        K::NwResize | K::SeResize | K::NwseResize => Pointing::Falling,
        K::NeResize | K::SwResize | K::NeswResize => Pointing::Rising,
        K::None | K::Default | K::ContextMenu | K::Help | K::Alias | K::Copy => Pointing::Default,
    })
}

/// Which ways the reader may make the box of `node` larger. Only a field for text and a box
/// that does not let what is in it stand out can be (css-ui-4).
#[must_use]
pub fn resizes(dom: Dom<'_>, node: NodeId) -> (bool, bool) {
    use style::values::specified::box_::Overflow;
    let element = dom.node(node).and_then(crate::dom::StyleElement::new);
    let data = element.as_ref().and_then(style::dom::TElement::borrow_data);
    let Some(data) = data else {
        return (false, false);
    };
    let style = data.styles.primary();
    let field = dom.arena().get(node).is_some_and(|n| n.is_html("textarea"));
    if field || style.get_box().clone_overflow_x() != Overflow::Visible {
        crate::lacking::resizes(style)
    } else {
        (false, false)
    }
}

/// Whether `node` is an element that is being rendered: it has a computed style
/// (nothing inside a `display: none` element does) and is not `display: none`.
#[must_use]
pub fn is_rendered(dom: Dom<'_>, node: NodeId) -> bool {
    let Some(element) = dom.node(node).and_then(crate::dom::StyleElement::new) else {
        return false;
    };
    style::dom::TElement::borrow_data(&element).is_some_and(|data| {
        data.styles
            .get_primary()
            .is_some_and(|s| s.clone_display() != style::values::specified::box_::Display::None)
    })
}

/// What `f` says of the style of an element that has one.
pub(crate) fn styled<R>(
    dom: Dom<'_>,
    node: NodeId,
    f: impl FnOnce(&ComputedValues) -> R,
) -> Option<R> {
    let element = dom.node(node).and_then(crate::dom::StyleElement::new)?;
    let data = style::dom::TElement::borrow_data(&element)?;
    let style = data.styles.get_primary()?;
    Some(f(style))
}

/// The nearest element around this one that has a box.
pub(crate) fn above(dom: Dom<'_>, node: NodeId) -> Option<NodeId> {
    use style::values::specified::box_::Display;
    let mut up = dom.arena().get(node)?.parent()?;
    while styled(dom, up, |s| s.clone_display() == Display::Contents)? {
        up = dom.arena().get(up)?.parent()?;
    }
    Some(up)
}

/// The paint style of `node`, if it is a styled element.
#[must_use]
pub fn paint_style(dom: Dom<'_>, node: NodeId) -> Option<PaintStyle> {
    let view = dom.node(node)?;
    let element = crate::dom::StyleElement::new(view)?;
    let data = style::dom::TElement::borrow_data(&element)?;
    let style = data.styles.primary();
    let mut paint = paint_style_of(style);
    paint.resizes = paint.resizes && resizes(dom, node) != (false, false);
    paint.turned_away = paint.one_sided && turned_away(dom, node, style);
    paint.in_depth = crate::space::is_in_depth(dom, node, style);
    // css-flexbox-1 section 4.3 and css-grid-1 section 6: a flex or grid item
    // honours `z-index` although it is not positioned, and with one other than
    // `auto` it is a stacking context. Treating it as positioned is how paint
    // orders it, which is all that `positioned` decides.
    let placed = !matches!(
        style.clone_position(),
        style::computed_values::position::T::Static
    );
    if !placed && paint.z_index.is_some() {
        use style::values::specified::box_::{DisplayInside, DisplayOutside};
        let item = above(dom, node).and_then(|up| {
            styled(dom, up, |s| {
                let d = s.clone_display();
                d.outside() != DisplayOutside::None
                    && matches!(d.inside(), DisplayInside::Flex | DisplayInside::Grid)
            })
        });
        if item == Some(true) {
            paint.positioned = true;
        } else if paint.positioned {
            // It is a stacking context for another reason, at the level of all the others.
            paint.z_index = Some(0);
        }
    }
    Some(paint)
}

/// What of `contain` holds for a box of this style (css-contain-2 section 2): nothing for an
/// inline box or a part of a table that is no cell.
fn contained(style: &ComputedValues) -> style::values::specified::box_::Contain {
    use style::values::specified::box_::{Contain, DisplayInside, DisplayOutside};
    let is = style.clone_contain();
    if is.is_empty() {
        return is;
    }
    let d = style.clone_display();
    let inline = d.outside() == DisplayOutside::Inline && d.inside() == DisplayInside::Flow;
    let part = matches!(
        d.inside(),
        DisplayInside::TableRow
            | DisplayInside::TableRowGroup
            | DisplayInside::TableHeaderGroup
            | DisplayInside::TableFooterGroup
            | DisplayInside::TableColumn
            | DisplayInside::TableColumnGroup
    );
    if inline || part { Contain::empty() } else { is }
}

/// `contain: layout` or `paint`: nothing in the box minds what is outside or is minded there,
/// so it holds what floats in it and what is fixed (css-contain-2 sections 3.2 and 3.4).
#[must_use]
pub fn is_apart(style: &ComputedValues) -> bool {
    use style::values::specified::box_::Contain;
    contained(style).intersects(Contain::LAYOUT | Contain::PAINT)
}

/// `contain: paint`: nothing in the box is seen outside of it.
#[must_use]
pub fn shows_inside_only(style: &ComputedValues) -> bool {
    contained(style).contains(style::values::specified::box_::Contain::PAINT)
}

/// Whether the box is as wide, and as high, as if there were nothing in it (css-contain-2
/// section 3.1, css-contain-3 section 3.1).
#[must_use]
pub fn sized_as_empty(style: &ComputedValues) -> (bool, bool) {
    use style::values::specified::box_::Contain;
    let is = contained(style);
    (
        is.contains(Contain::INLINE_SIZE) || is_container(style),
        is.contains(Contain::BLOCK_SIZE) || is_high_container(style),
    )
}

/// Whether `@container` may ask how large the box of an element is.
#[must_use]
pub fn is_container(style: &ComputedValues) -> bool {
    use style::values::computed::ContainerType;
    let sizes = ContainerType::SIZE | ContainerType::INLINE_SIZE;
    style.clone_container_type().intersects(sizes)
}

/// Whether it may ask how high it is too.
#[must_use]
pub fn is_high_container(style: &ComputedValues) -> bool {
    use style::values::computed::ContainerType;
    style.clone_container_type().contains(ContainerType::SIZE)
}

/// `scrollbar-color`, if the page says one for this box: what its scrollbars are drawn in.
#[must_use]
pub fn bar_color(dom: Dom<'_>, node: NodeId) -> Option<Rgba> {
    let element = crate::dom::StyleElement::new(dom.node(node)?)?;
    let data = style::dom::TElement::borrow_data(&element)?;
    crate::lacking::bar_color(data.styles.get_primary()?).map(rgba)
}

/// What is between an element of the top layer and all that is under it (`::backdrop`): a
/// color over the whole of what is seen of the page.
#[must_use]
pub fn backdrop(dom: Dom<'_>, node: NodeId) -> Rgba {
    let Some(style) = dom.root().backdrop(node) else {
        return [0; 4];
    };
    if style.clone_display().is_none() {
        return [0; 4];
    }
    let mut c = rgba(style.resolve_color(&style.get_background().clone_background_color()));
    let opacity = style.get_effects().clone_opacity().clamp(0.0, 1.0);
    c[3] = (f32::from(c[3]) * opacity).round() as u8;
    c
}
