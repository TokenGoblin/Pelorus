//! The slice of computed style that raster images read, as plain data.
//!
//! Like [`crate::paint`], this converts stylo's types once so that `px-layout`
//! and `px-paint` name none of them: `background-image` (`url()` and gradient
//! layers; a `none` layer is omitted, its neighbours keep their own values),
//! `background-size`, `-position`, `-repeat`,
//! `-origin` and `-clip`, and for replaced elements `object-fit`,
//! `object-position` and the padding that separates the content box from the
//! border box.
//!
//! Lengths that may be percentages are kept as two integers ([`LenPct`]):
//! `abs + pct * basis`, the percentage in 1/2^20. The conversion uses stylo's
//! float-based `LengthPercentage::resolve` at two sample points; what crosses
//! into `px-paint` is integer.

use app_units::Au;
use px_dom::NodeId;
use style::properties::ComputedValues;
use style::values::computed::Length;

use crate::gradient::Gradient;
use crate::view::Dom;

/// `abs + pct * basis / 2^20`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LenPct {
    pub abs: Au,
    /// The percentage part in 1/2^20 (50% is `1 << 19`). May be negative.
    pub pct: i32,
}

impl LenPct {
    pub const ZERO: LenPct = LenPct { abs: Au(0), pct: 0 };

    /// Resolve against `basis`, rounding half up.
    #[must_use]
    pub fn resolve(self, basis: Au) -> Au {
        let p = (i64::from(self.pct) * i64::from(basis.0) + (1 << 19)) >> 20;
        let v = i64::from(self.abs.0).saturating_add(p);
        Au(i32::try_from(v).unwrap_or(if v < 0 { i32::MIN } else { i32::MAX }))
    }
}

pub(crate) fn len_pct(lp: &style::values::computed::LengthPercentage) -> LenPct {
    let (abs, slope) = parts(lp);
    LenPct {
        abs: Au(abs),
        pct: i32::try_from(slope.clamp(-(1 << 28), 1 << 28)).unwrap_or(0),
    }
}

/// The length of one, and how many Au more it is for 2^20 Au of what it is a part of. One
/// that is never less than nothing, as `calc(100% - 30px)` in a size, is that already for a
/// basis of zero: where it is more is where its parts show.
pub(crate) fn parts(lp: &style::values::computed::LengthPercentage) -> (i32, i64) {
    const FAR: i32 = 1 << 20;
    let at = |basis: i32| i64::from(lp.resolve(Length::from(Au(basis))).to_i32_au());
    let (none, one, two) = (at(0), at(FAR), at(2 * FAR));
    if none == 0 && one > 0 && two > one && two - one > one + 1 {
        let slope = two - one;
        return (i32::try_from(one - slope).unwrap_or(0), slope);
    }
    let slope = if one == 0 && none > 0 {
        none - at(-FAR)
    } else {
        one - none
    };
    (i32::try_from(none).unwrap_or(0), slope)
}

/// One `background-size` component.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizeComp {
    Auto,
    Len(LenPct),
}

/// `background-size`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BgSize {
    Cover,
    Contain,
    Explicit(SizeComp, SizeComp),
}

/// One axis of `background-repeat`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Repeat {
    Repeat,
    Space,
    Round,
    NoRepeat,
}

/// A reference box (`background-origin`, `background-clip`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefBox {
    Border,
    Padding,
    Content,
}

/// What a background layer draws.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BgImage {
    /// The absolute URL when the stylesheet's base made one, else the string as
    /// written.
    Url(String),
    Gradient(Gradient),
}

/// One background layer that has an image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BgLayer {
    pub image: BgImage,
    pub size: BgSize,
    pub pos_x: LenPct,
    pub pos_y: LenPct,
    pub repeat_x: Repeat,
    pub repeat_y: Repeat,
    pub origin: RefBox,
    pub clip: RefBox,
    /// `image-rendering` asks for no smoothing (`pixelated`, `crisp-edges`).
    pub nearest: bool,
    /// `background-attachment: fixed`: it stays where it is in the window.
    pub fixed: bool,
    /// `background-attachment: local`: it is part of what scrolls in the box.
    pub local: bool,
    /// `background-blend-mode`: how it goes with what is under it in the box.
    pub blend: crate::effects::Blend,
    /// The padding of the box, for what goes by its content.
    pub padding: [Au; 4],
}

impl BgLayer {
    /// The URL of a `url()` layer.
    #[must_use]
    pub fn url(&self) -> Option<&str> {
        match &self.image {
            BgImage::Url(u) => Some(u),
            BgImage::Gradient(_) => None,
        }
    }
}

/// `object-fit`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectFit {
    Fill,
    Contain,
    Cover,
    None,
    ScaleDown,
}

/// What a replaced element's painting needs besides its box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplacedStyle {
    pub fit: ObjectFit,
    pub pos_x: LenPct,
    pub pos_y: LenPct,
    /// Padding `[top, right, bottom, left]`; percentages are against the
    /// containing block's width, which paint does not know, so they count as 0.
    pub padding: [Au; 4],
    /// `image-rendering` asks for no smoothing (`pixelated`, `crisp-edges`).
    pub nearest: bool,
}

fn nearest_of(style: &ComputedValues) -> bool {
    use style::values::computed::ImageRendering;
    !matches!(
        style.get_inherited_box().clone_image_rendering(),
        ImageRendering::Auto
    )
}

/// The one of an `image-set()` that is for a screen like ours, and any other as it is. No
/// page is told how large the screen draws (ADR 071), so it is the one for `1x`.
fn picked(image: &style::values::computed::Image) -> &style::values::computed::Image {
    use style::values::generics::image::GenericImage;
    let GenericImage::ImageSet(set) = image else {
        return image;
    };
    let known = |t: &str| {
        t.is_empty() || !t.starts_with("image/") || px_image_kinds(t.trim_start_matches("image/"))
    };
    let all = set.items.iter().filter(|i| known(&i.mime_type));
    let sharp = |i: &style::values::generics::image::GenericImageSetItem<_, _>| {
        let r: &style::values::computed::Resolution = &i.resolution;
        r.dppx()
    };
    let best = all.reduce(|a, b| {
        let (x, y) = (sharp(a), sharp(b));
        if x >= 1.0 && (y < 1.0 || y >= x) || x < 1.0 && y <= x {
            a
        } else {
            b
        }
    });
    best.map_or(image, |i| &i.image)
}

/// Whether pictures of this kind are drawn here.
fn px_image_kinds(kind: &str) -> bool {
    matches!(
        kind,
        "png"
            | "apng"
            | "gif"
            | "jpeg"
            | "jpg"
            | "webp"
            | "bmp"
            | "svg+xml"
            | "x-icon"
            | "vnd.microsoft.icon"
    )
}

/// The address of a picture that is not drawn by the stylesheet itself.
pub(crate) fn address_of(image: &style::values::computed::Image) -> Option<String> {
    match picked(image) {
        style::values::generics::image::GenericImage::Url(u) => Some(url_of(u)),
        _ => None,
    }
}

fn url_of(u: &style::values::computed::url::ComputedUrl) -> String {
    match u {
        style::values::computed::url::ComputedUrl::Valid(v) => v.as_str().to_string(),
        style::values::computed::url::ComputedUrl::Invalid(s) => s.to_string(),
    }
}

fn repeat_of(k: style::values::specified::background::BackgroundRepeatKeyword) -> Repeat {
    use style::values::specified::background::BackgroundRepeatKeyword as K;
    match k {
        K::Repeat => Repeat::Repeat,
        K::Space => Repeat::Space,
        K::Round => Repeat::Round,
        K::NoRepeat => Repeat::NoRepeat,
    }
}

type Images = [style::values::computed::Image];

/// The other properties of a list of pictures, one after the other.
struct Lists<'a> {
    sizes: &'a [style::values::computed::background::BackgroundSize],
    x: &'a [style::values::computed::LengthPercentage],
    y: &'a [style::values::computed::LengthPercentage],
    repeats: &'a [style::values::computed::background::BackgroundRepeat],
    origins: Vec<RefBox>,
    clips: Vec<RefBox>,
}

/// The image layers of a list, top layer first, each with its place in the list and the
/// property values the CSS Backgrounds 3 section 2 repetition rule gives it (a shorter
/// list repeats). A layer that is `none` is omitted: it paints nothing, and its neighbours
/// keep their own values.
fn layers(style: &ComputedValues, images: &Images, lists: &Lists<'_>) -> Vec<(usize, BgLayer)> {
    use style::values::computed::background::BackgroundSize;
    use style::values::generics::image::GenericImage;
    use style::values::generics::length::LengthPercentageOrAuto as Lpa;

    fn at<T>(list: &[T], i: usize) -> Option<&T> {
        list.get(i % list.len().max(1))
    }
    let mut out = Vec::new();
    let padding = padding_of(style);
    for (i, image) in images.iter().enumerate() {
        let image = match picked(image) {
            GenericImage::Url(u) => BgImage::Url(url_of(u)),
            GenericImage::Gradient(g) => match crate::gradient::gradient_of(style, g) {
                Some(g) => BgImage::Gradient(g),
                None => continue,
            },
            _ => continue,
        };
        let size = match at(lists.sizes, i) {
            Some(BackgroundSize::Cover) => BgSize::Cover,
            Some(BackgroundSize::Contain) => BgSize::Contain,
            Some(BackgroundSize::ExplicitSize { width, height }) => {
                let comp = |c: &Lpa<style::values::computed::NonNegativeLengthPercentage>| match c {
                    Lpa::Auto => SizeComp::Auto,
                    Lpa::LengthPercentage(lp) => SizeComp::Len(len_pct(&lp.0)),
                };
                BgSize::Explicit(comp(width), comp(height))
            }
            None => BgSize::Explicit(SizeComp::Auto, SizeComp::Auto),
        };
        let (rx, ry) = at(lists.repeats, i).map_or((Repeat::Repeat, Repeat::Repeat), |r| {
            (repeat_of(r.0), repeat_of(r.1))
        });
        let layer = BgLayer {
            image,
            size,
            pos_x: at(lists.x, i).map_or(LenPct::ZERO, len_pct),
            pos_y: at(lists.y, i).map_or(LenPct::ZERO, len_pct),
            repeat_x: rx,
            repeat_y: ry,
            origin: at(&lists.origins, i).copied().unwrap_or(RefBox::Border),
            clip: at(&lists.clips, i).copied().unwrap_or(RefBox::Border),
            nearest: nearest_of(style),
            fixed: false,
            local: false,
            blend: crate::effects::Blend::Normal,
            padding,
        };
        out.push((i, layer));
    }
    out
}

/// `background-clip` of each layer, by its place in [`crate::behind::CLIPPED`].
fn clips_of(style: &ComputedValues) -> Vec<usize> {
    let all = style.get_background().background_clip.0.iter();
    let all: Vec<usize> = all.map(|c| clip_box(c) as usize).collect();
    crate::behind::CLIPPED.entries(&all)
}

/// `background-attachment` of each layer, by its place in [`crate::behind::ATTACHED`].
fn attached_of(style: &ComputedValues) -> Vec<usize> {
    use style::computed_values::background_attachment::single_value::T as A;
    let all = style.get_background().background_attachment.0.iter();
    let all: Vec<usize> = all.map(|a| usize::from(*a == A::Fixed)).collect();
    crate::behind::ATTACHED.entries(&all)
}

/// Which box the colour of a background goes to, or its letters only.
pub(crate) fn clip_of_color(style: &ComputedValues) -> Option<RefBox> {
    let last = style.get_background().background_image.0.len();
    let last = last.saturating_sub(1);
    // With what scrolls in the box it is seen where that is.
    let scrolls = || {
        crate::behind::entry(&attached_of(style), last) == 2
            && style.get_box().clone_overflow_x() != style::values::computed::Overflow::Visible
    };
    match crate::behind::entry(&clips_of(style), last) {
        0 if scrolls() => Some(RefBox::Padding),
        0 => Some(RefBox::Border),
        1 => Some(RefBox::Padding),
        2 => Some(RefBox::Content),
        _ => None,
    }
}

fn clip_box(c: &style::values::specified::background::BackgroundClip) -> RefBox {
    use style::values::specified::background::BackgroundClip as C;
    match c {
        C::PaddingBox => RefBox::Padding,
        C::ContentBox => RefBox::Content,
        _ => RefBox::Border,
    }
}

/// The image layers of `style`'s `background-image` ([`layers`]).
#[must_use]
pub fn background_layers_of(style: &ComputedValues) -> Vec<BgLayer> {
    use style::properties::longhands::background_origin::single_value::computed_value::T as O;
    let bg = style.get_background();
    let lists = Lists {
        sizes: &bg.background_size.0,
        x: &bg.background_position_x.0,
        y: &bg.background_position_y.0,
        repeats: &bg.background_repeat.0,
        origins: bg
            .background_origin
            .0
            .iter()
            .map(|o| match o {
                O::BorderBox => RefBox::Border,
                O::ContentBox => RefBox::Content,
                O::PaddingBox => RefBox::Padding,
            })
            .collect(),
        clips: { clips_of(style).into_iter() }
            .map(|c| match c {
                1 => RefBox::Padding,
                2 => RefBox::Content,
                _ => RefBox::Border,
            })
            .collect(),
    };
    let all = layers(style, &bg.background_image.0, &lists);
    let attached = attached_of(style);
    let blends = &bg.background_blend_mode.0;
    let blend = |i: usize| {
        let own = blends.get(i % blends.len().max(1));
        own.map_or(crate::effects::Blend::Normal, crate::effects::blend_behind)
    };
    all.into_iter()
        .map(|(i, l)| BgLayer {
            fixed: crate::behind::entry(&attached, i) == 1,
            local: crate::behind::entry(&attached, i) == 2,
            blend: blend(i),
            ..l
        })
        .collect()
}

/// The image layers of `mask-image`, with their places in it.
pub(crate) fn mask_layers_of(style: &ComputedValues) -> Vec<(usize, BgLayer)> {
    use style::properties::longhands::mask_origin::single_value::computed_value::T as O;
    let svg = style.get_svg();
    let lists = Lists {
        sizes: &svg.mask_size.0,
        x: &svg.mask_position_x.0,
        y: &svg.mask_position_y.0,
        repeats: &svg.mask_repeat.0,
        origins: svg
            .mask_origin
            .0
            .iter()
            .map(|o| match o {
                O::BorderBox => RefBox::Border,
                O::ContentBox => RefBox::Content,
                O::PaddingBox => RefBox::Padding,
            })
            .collect(),
        clips: svg.mask_clip.0.iter().map(clip_box).collect(),
    };
    layers(style, &svg.mask_image.0, &lists)
}

/// The replaced-element style of `style`.
#[must_use]
pub fn replaced_style_of(style: &ComputedValues) -> ReplacedStyle {
    use style::computed_values::object_fit::T as Fit;
    let pos = style.get_position();
    let fit = match pos.clone_object_fit() {
        Fit::Fill => ObjectFit::Fill,
        Fit::Contain => ObjectFit::Contain,
        Fit::Cover => ObjectFit::Cover,
        Fit::None => ObjectFit::None,
        Fit::ScaleDown => ObjectFit::ScaleDown,
    };
    let op = pos.clone_object_position();
    ReplacedStyle {
        fit,
        pos_x: len_pct(&op.horizontal),
        pos_y: len_pct(&op.vertical),
        padding: padding_of(style),
        nearest: nearest_of(style),
    }
}

/// The padding, of which a percentage is nothing.
pub(crate) fn padding_of(style: &ComputedValues) -> [Au; 4] {
    let p = style.get_padding();
    let abs = |lp: &style::values::computed::NonNegativeLengthPercentage| {
        Au(lp.0.resolve(Length::new(0.0)).to_i32_au().max(0))
    };
    [
        abs(&p.padding_top),
        abs(&p.padding_right),
        abs(&p.padding_bottom),
        abs(&p.padding_left),
    ]
}

/// Whether the padding goes by the box around it, so that [`ReplacedStyle::padding`] is not
/// all of it.
#[must_use]
pub fn has_shares_of_padding(style: &ComputedValues) -> bool {
    let p = style.get_padding();
    [
        &p.padding_top,
        &p.padding_right,
        &p.padding_bottom,
        &p.padding_left,
    ]
    .iter()
    .any(|s| s.0.has_percentage())
}

/// The same of the margins.
#[must_use]
pub fn has_shares_of_margin(style: &ComputedValues) -> bool {
    use style::values::generics::length::GenericMargin;
    let m = style.get_margin();
    let share = |m: &style::values::computed::Margin| matches!(m, GenericMargin::LengthPercentage(l) if l.has_percentage());
    [
        &m.margin_top,
        &m.margin_right,
        &m.margin_bottom,
        &m.margin_left,
    ]
    .into_iter()
    .any(share)
}

/// How far something goes along a side of `border-image`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// So many pixels of the picture, or times the width of the border, in 1/65536.
    Times(i32),
    Length(LenPct),
    /// As far as the part of the picture goes that is there.
    Auto,
}

/// How a part of `border-image` fills its side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fill {
    Stretch,
    Repeat(Repeat),
}

/// `border-image`: a picture in nine parts, for the corners, the sides and the middle.
/// Sides are top, right, bottom and left.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BorderImage {
    pub image: BgImage,
    pub slice: [Side; 4],
    /// The middle is drawn too.
    pub middle: bool,
    pub width: [Side; 4],
    pub outset: [Side; 4],
    /// Along the top and the bottom, and along the other two.
    pub fill: [Fill; 2],
    pub nearest: bool,
}

/// `border-image` of `node`, if it has one.
#[must_use]
pub fn border_image(dom: Dom<'_>, node: NodeId) -> Option<BorderImage> {
    let element = crate::dom::StyleElement::new(dom.node(node)?)?;
    let data = style::dom::TElement::borrow_data(&element)?;
    border_image_of(data.styles.primary())
}

/// The address of the picture that `border-image` names.
#[must_use]
pub fn border_image_url(dom: Dom<'_>, node: NodeId) -> Option<String> {
    match border_image(dom, node)?.image {
        BgImage::Url(u) => Some(u),
        BgImage::Gradient(_) => None,
    }
}

fn border_image_of(style: &ComputedValues) -> Option<BorderImage> {
    use style::values::computed::NumberOrPercentage;
    use style::values::computed::border::BorderImageSideWidth as Wide;
    use style::values::generics::image::GenericImage;
    use style::values::generics::length::GenericLengthOrNumber as LengthOrNumber;
    use style::values::specified::border::BorderImageRepeatKeyword as K;
    let b = style.get_border();
    let image = match picked(&b.border_image_source) {
        GenericImage::Url(u) => BgImage::Url(url_of(u)),
        GenericImage::Gradient(g) => BgImage::Gradient(crate::gradient::gradient_of(style, g)?),
        _ => return None,
    };
    let times = |n: f32| Side::Times((n.clamp(0.0, 30_000.0) * 65536.0) as i32);
    let slice = |s: &style::values::computed::NonNegativeNumberOrPercentage| match s.0 {
        NumberOrPercentage::Number(n) => times(n),
        NumberOrPercentage::Percentage(p) => Side::Length(LenPct {
            abs: Au(0),
            pct: (p.0.clamp(0.0, 1.0) * 1_048_576.0) as i32,
        }),
    };
    let width = |s: &Wide| match s {
        Wide::Number(n) => times(n.0),
        Wide::LengthPercentage(l) => Side::Length(len_pct(&l.0)),
        Wide::Auto => Side::Auto,
    };
    let outset = |s: &style::values::computed::NonNegativeLengthOrNumber| match s {
        LengthOrNumber::Number(n) => times(n.0),
        LengthOrNumber::Length(l) => Side::Length(LenPct {
            abs: Au(l.0.to_i32_au()),
            pct: 0,
        }),
    };
    let fill = |k: K| match k {
        K::Stretch => Fill::Stretch,
        K::Repeat => Fill::Repeat(Repeat::Repeat),
        K::Round => Fill::Repeat(Repeat::Round),
        K::Space => Fill::Repeat(Repeat::Space),
    };
    let s = &b.border_image_slice.offsets;
    let (w, o, r) = (
        &b.border_image_width,
        &b.border_image_outset,
        &b.border_image_repeat,
    );
    Some(BorderImage {
        image,
        slice: [slice(&s.0), slice(&s.1), slice(&s.2), slice(&s.3)],
        middle: b.border_image_slice.fill,
        width: [width(&w.0), width(&w.1), width(&w.2), width(&w.3)],
        outset: [outset(&o.0), outset(&o.1), outset(&o.2), outset(&o.3)],
        fill: [fill(r.0), fill(r.1)],
        nearest: nearest_of(style),
    })
}

/// The background image layers of `node`, if it is a styled element.
#[must_use]
pub fn background_layers(dom: Dom<'_>, node: NodeId) -> Vec<BgLayer> {
    let Some(view) = dom.node(node) else {
        return Vec::new();
    };
    let Some(element) = crate::dom::StyleElement::new(view) else {
        return Vec::new();
    };
    let Some(data) = style::dom::TElement::borrow_data(&element) else {
        return Vec::new();
    };
    background_layers_of(data.styles.primary())
}

/// The addresses of the pictures behind and around an element that has been styled, and of
/// those that cut it out.
#[must_use]
pub fn addresses(root: &crate::view::StyleRoot, node: NodeId) -> Vec<String> {
    let data = root.data().borrow(node);
    let Some(style) = data.as_ref().and_then(|d| d.styles.get_primary()) else {
        return Vec::new();
    };
    use style::values::generics::image::GenericImage;
    let none = |i: &style::values::computed::Image| matches!(i, GenericImage::None);
    // Nearly all have none.
    if style.get_background().background_image.0.iter().all(none)
        && style.get_svg().mask_image.0.iter().all(none)
        && none(&style.get_border().border_image_source)
    {
        return Vec::new();
    }
    let behind = background_layers_of(style);
    let over = mask_layers_of(style);
    let around = border_image_of(style).map(|b| b.image);
    let of = |i: &BgImage| match i {
        BgImage::Url(u) => Some(u.clone()),
        BgImage::Gradient(_) => None,
    };
    behind
        .iter()
        .chain(over.iter().map(|(_, l)| l))
        .map(|l| &l.image)
        .chain(around.as_ref())
        .filter_map(of)
        .collect()
}

/// The replaced-element style of `node`, if it is a styled element.
#[must_use]
pub fn replaced_style(dom: Dom<'_>, node: NodeId) -> Option<ReplacedStyle> {
    let view = dom.node(node)?;
    let element = crate::dom::StyleElement::new(view)?;
    let data = style::dom::TElement::borrow_data(&element)?;
    Some(replaced_style_of(data.styles.primary()))
}

/// The computed `color` of `node` as 8-bit sRGB RGBA: what `currentColor` means
/// inside an inline `<svg>` drawn as a picture.
#[must_use]
pub fn text_color(dom: Dom<'_>, node: NodeId) -> Option<[u8; 4]> {
    let view = dom.node(node)?;
    let element = crate::dom::StyleElement::new(view)?;
    let data = style::dom::TElement::borrow_data(&element)?;
    Some(crate::paint::rgba(
        data.styles.primary().get_inherited_text().clone_color(),
    ))
}
