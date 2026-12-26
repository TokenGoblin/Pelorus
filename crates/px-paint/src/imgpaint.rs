//! Raster images in the display list: an `<img>`'s content, and `background-image`.
//!
//! Everything here is integer geometry in [`Au`] (1/60 px); the rasterizer
//! snaps each destination rectangle once (see [`crate::raster`]). No float.
//!
//! # `<img>` (CSS Images 3 section 5, `object-fit` and `object-position`)
//!
//! The picture is drawn into the element's **content box** (border box less
//! border and padding). `fill` stretches it over the box; `contain` and `cover`
//! scale it uniformly to fit inside or to cover the box; `none` keeps its
//! intrinsic size; `scale-down` is the smaller of `none` and `contain`. The
//! scaled picture is placed by `object-position` (default `50% 50%`, a
//! percentage of the space left over). When it does not lie inside the content
//! box it is clipped to it; when the box has rounded corners, the picture is
//! clipped to the content box rounded by the radii less the border and padding
//! widths, as `overflow: clip` would.
//!
//! # `background-image` (CSS Backgrounds 3 sections 3.4 to 3.10)
//!
//! Layers paint bottom (last) to top (first), above the background colour and
//! below the border. A layer's *positioning area* is the `background-origin` box
//! and its *painting area* the `background-clip` box; of `content-box` a
//! padding that is a percentage is not known. The image is sized by
//! `background-size` (`auto` keeps the intrinsic size or the ratio; `contain` and
//! `cover` scale to the positioning area; lengths and percentages are against
//! the positioning area), positioned by `background-position` (a percentage is of
//! the area less the image), and tiled by `background-repeat`: `repeat` fills the
//! painting area, `no-repeat` draws once, `space` spreads whole tiles with equal
//! gaps (one tile that fits is placed at the start), `round` rescales the tile so
//! a whole number fits. Tiles are separate [`Item::Image`]s inside one clip, so
//! each snaps on its own and neighbours share an edge. A layer that would need
//! more than [`MAX_TILES`] tiles paints nothing. A gradient layer (see
//! [`crate::gradient`]) is sized, placed and tiled the same way; it has no size of its
//! own, so `auto` is the whole positioning area. `none` layers are absent from the
//! layer list (see `px_css::image_style`).
//!
//! # Vector pictures (ADR 051)
//!
//! An `<img>` or inline `<svg>` whose picture is an SVG document also has a
//! [`Vector`] in [`ImageSet::vectors`]. Its raster in [`ImageSet::elements`]
//! (made at the intrinsic size) still gives layout and `object-fit` the
//! intrinsic size, but what is drawn is the document rendered again at the
//! snapped destination size in device pixels, so it is sharp however large it
//! is shown and its `preserveAspectRatio` is applied in the box it is really
//! in. The result is drawn 1:1.
//! The same goes for a `background-image` and a mask, at the size of their first tile.
//! A render that fails or exceeds a bound ([`VECTOR_MAX_PIXELS`] a picture, [`VECTOR_MAX_BYTES`] and
//! [`VECTOR_MAX_RENDERS`] a page) falls back to the intrinsic raster scaled.
//!
//! The canvas background (the root's, or the `<body>`'s when it propagates) paints
//! its images against the whole canvas.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use px_css::image_style::{
    BgImage, BgLayer, BgSize, LenPct, ObjectFit, RefBox, Repeat, ReplacedStyle, SizeComp,
};
use px_dom::NodeId;
use px_dom::form::Kind;
use px_image::svg::Document;
use px_layout::geom::Au;

use crate::display_list::{DisplayList, ImageData, ImageFilter, Item, Rect, RoundedRect};
use crate::effects::Effect;
use crate::svg_words::{Fonts, Writer};
use px_css::effects::Blend;

/// Most tiles one background layer may expand to.
pub const MAX_TILES: usize = 20_000;

/// The decoded pictures a page has, by what asked for them.
#[derive(Clone, Debug, Default)]
pub struct ImageSet {
    /// The picture of each `<img>` element that has one.
    pub elements: BTreeMap<NodeId, Arc<ImageData>>,
    /// The picture at each absolute `background-image` URL.
    pub urls: BTreeMap<String, Arc<ImageData>>,
    /// For an element in `elements` whose picture is an SVG document: the
    /// document, to be rendered again at the used size (see the module docs).
    pub vectors: BTreeMap<NodeId, Vector>,
    /// The same for one in `urls`. It is made for the size of its tiles.
    pub url_vectors: BTreeMap<String, Vector>,
    /// What was drawn for the page as it was before, which is used again.
    pub kept: Rc<Kept>,
    /// The form controls whose insides are drawn by [`crate::control`]. They are not
    /// pictures; they are here because they are the other thing whose content is not the
    /// page's.
    pub controls: BTreeMap<NodeId, Kind>,
    /// The frames, whose pages somebody else draws ([`crate::frame`]).
    pub frames: std::collections::BTreeSet<NodeId>,
    /// How large the page is shown, in percent of its own size: what a pixel of a picture
    /// is where nothing says how large the picture is. 0 is 100.
    pub zoom: u32,
    /// How large the window is that the page is seen in, where the page is longer.
    pub window: Option<(Au, Au)>,
}

impl ImageSet {
    fn zoom_of(&self) -> i64 {
        i64::from(if self.zoom == 0 { 100 } else { self.zoom })
    }

    /// The size of a picture at this page's size.
    pub(crate) fn natural(&self, img: &ImageData) -> (i64, i64) {
        let zoom = self.zoom_of();
        let at = |v: u32| (i64::from(v) * zoom / 100).max(1);
        (at(img.natural.0), at(img.natural.1))
    }
}

/// An SVG picture that paint renders at the size it is drawn.
#[derive(Clone, Debug)]
pub struct Vector {
    pub doc: Arc<Document>,
    /// What `currentColor` means in it.
    pub color: [u8; 4],
    /// It is an `<svg>` of the page and not a picture that the page shows.
    pub inline: bool,
}

/// Most pixels of one re-rendered picture; a larger one is drawn from the
/// intrinsic raster.
pub const VECTOR_MAX_PIXELS: u64 = 1 << 23;
/// Most bytes of re-rendered pictures in one display list.
pub const VECTOR_MAX_BYTES: usize = 96 << 20;
/// Most distinct re-renders in one display list.
pub const VECTOR_MAX_RENDERS: usize = 512;

/// A document (by address), a size, how large the page is shown and a colour.
type VectorKey = (usize, u32, u32, u32, [u8; 4]);

/// What came of documents, with them: an address is only one while they are there.
type Pictures = BTreeMap<VectorKey, (Arc<Document>, Arc<ImageData>)>;

/// Vector pictures from one state of a page to the next: a page that moves something is
/// painted again many times a second, and its icons are as they were. What the last display
/// list had is kept, and nothing else.
#[derive(Default)]
pub struct Kept {
    /// Documents made of the page's own `<svg>` elements, by all that is in them.
    pub(crate) docs: RefCell<crate::svg::Known>,
    made: RefCell<Pictures>,
}

impl std::fmt::Debug for Kept {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Kept")
            .field("docs", &self.docs.borrow().len())
            .field("made", &self.made.borrow().len())
            .finish()
    }
}

/// The re-rendered pictures of one display-list build, by document, size and
/// colour, so an icon used fifty times at one size is drawn once.
pub(crate) struct VectorCache {
    done: RefCell<BTreeMap<VectorKey, Option<Arc<ImageData>>>>,
    kept: Rc<Kept>,
    /// Those of `done` that are to be kept.
    stay: RefCell<Pictures>,
    bytes: Cell<usize>,
    /// How large the page is shown ([`ImageSet::zoom`]).
    zoom: u32,
    /// Letters for those of the page, and for pictures that it shows.
    page: Writer,
    own: Writer,
}

impl VectorCache {
    pub(crate) fn of(images: &ImageSet) -> Self {
        VectorCache {
            zoom: images.zoom,
            kept: Rc::clone(&images.kept),
            done: RefCell::default(),
            stay: RefCell::default(),
            bytes: Cell::default(),
            page: Writer::default(),
            own: Writer::with(Fonts::Own),
        }
    }

    /// `v` rendered at `w` by `h` device pixels, or `None` (over a bound, or
    /// the document refuses).
    fn render(&self, v: &Vector, w: u32, h: u32) -> Option<Arc<ImageData>> {
        if w == 0 || h == 0 || u64::from(w) * u64::from(h) > VECTOR_MAX_PIXELS {
            return None;
        }
        let key = (Arc::as_ptr(&v.doc) as usize, w, h, self.zoom, v.color);
        if let Some(hit) = self.done.borrow().get(&key) {
            return hit.clone();
        }
        let need = (w as usize) * (h as usize) * 4;
        let made = if self.done.borrow().len() >= VECTOR_MAX_RENDERS
            || self.bytes.get().saturating_add(need) > VECTOR_MAX_BYTES
        {
            None
        } else if let Some((_, had)) = self.kept.made.borrow().get(&key) {
            Some(Arc::clone(had))
        } else {
            let limits = px_image::Limits {
                max_pixels: VECTOR_MAX_PIXELS,
                max_frames: 1,
                max_total_bytes: VECTOR_MAX_BYTES,
            };
            let letters = if v.inline { &self.page } else { &self.own };
            // One that does not say how large it is is as large as it is drawn.
            let own = v.doc.own_size();
            let is_free = own.width.is_none() || own.height.is_none();
            let made = if v.inline || is_free && own.shape.is_none() {
                v.doc
                    .render_on_page(w, h, self.zoom, v.color, &limits, Some(letters))
            } else {
                v.doc.render_written(w, h, v.color, &limits, Some(letters))
            };
            made.ok().and_then(|img| {
                let data = ImageData {
                    width: img.width,
                    height: img.height,
                    natural: (img.width, img.height),
                    rgba: img.rgba,
                };
                data.is_well_formed().then(|| Arc::new(data))
            })
        };
        if let Some(made) = &made {
            self.bytes.set(self.bytes.get().saturating_add(need));
            // Letters may be others by then.
            if !v.doc.has_words() {
                let both = (Arc::clone(&v.doc), Arc::clone(made));
                self.stay.borrow_mut().insert(key, both);
            }
        }
        self.done.borrow_mut().insert(key, made.clone());
        made
    }
}

impl Drop for VectorCache {
    fn drop(&mut self) {
        self.kept.made.replace(self.stay.take());
    }
}

/// The device pixel an Au coordinate snaps to (as the rasterizer does).
fn snap(au: i64) -> i64 {
    (au + 30).div_euclid(60)
}

impl ImageSet {
    /// Whether there is nothing to paint.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.elements.is_empty() && self.urls.is_empty()
    }
}

fn filter(nearest: bool) -> ImageFilter {
    if nearest {
        ImageFilter::Nearest
    } else {
        ImageFilter::Smooth
    }
}

fn au(v: i64) -> Au {
    Au(i32::try_from(v).unwrap_or(if v < 0 { i32::MIN } else { i32::MAX }))
}

/// `a * b / c` rounded to nearest, `c > 0`.
fn mul_div(a: i64, b: i64, c: i64) -> i64 {
    (a * b + c / 2).div_euclid(c.max(1))
}

fn rect_of(x: i64, y: i64, w: i64, h: i64) -> Rect {
    Rect {
        x: au(x),
        y: au(y),
        width: au(w.max(0)),
        height: au(h.max(0)),
    }
}

fn r64(r: Rect) -> (i64, i64, i64, i64) {
    (
        i64::from(r.x.0),
        i64::from(r.y.0),
        i64::from(r.width.0),
        i64::from(r.height.0),
    )
}

/// The size `object-fit` gives a picture of intrinsic size `(iw, ih)` px in a
/// box `(bw, bh)` (Au).
fn fitted(fit: ObjectFit, (iw, ih): (i64, i64), (bw, bh): (i64, i64)) -> (i64, i64) {
    let intrinsic = (iw * 60, ih * 60);
    let contain = || {
        if bw * ih <= bh * iw {
            (bw, mul_div(bw, ih, iw))
        } else {
            (mul_div(bh, iw, ih), bh)
        }
    };
    let cover = || {
        if bw * ih <= bh * iw {
            (mul_div(bh, iw, ih), bh)
        } else {
            (bw, mul_div(bw, ih, iw))
        }
    };
    match fit {
        ObjectFit::Fill => (bw, bh),
        ObjectFit::Contain => contain(),
        ObjectFit::Cover => cover(),
        ObjectFit::None => intrinsic,
        ObjectFit::ScaleDown => {
            let c = contain();
            if c.0 < intrinsic.0 || c.1 < intrinsic.1 {
                c
            } else {
                intrinsic
            }
        }
    }
}

fn clip_item(shape: Option<RoundedRect>, rect: Rect) -> Item {
    match shape {
        Some(s) => Item::PushRoundedClip { shape: s },
        None => Item::PushClip { rect },
    }
}

/// The items for an `<img>`'s picture. `border_box` is the element's border box,
/// `shape` its rounded border box (`None` when no corner is rounded), `borders`
/// its border widths `[top, right, bottom, left]`.
pub(crate) fn content_items(
    list: &mut DisplayList,
    border_box: Rect,
    shape: Option<RoundedRect>,
    borders: [Au; 4],
    rs: &ReplacedStyle,
    (img, natural): (&Arc<ImageData>, (i64, i64)),
    vector: Option<(&Vector, &VectorCache)>,
) -> Vec<Item> {
    let inset = [
        Au(borders[0].0.saturating_add(rs.padding[0].0)),
        Au(borders[1].0.saturating_add(rs.padding[1].0)),
        Au(borders[2].0.saturating_add(rs.padding[2].0)),
        Au(borders[3].0.saturating_add(rs.padding[3].0)),
    ];
    let (x, y, w, h) = r64(border_box);
    let (t, r, b, l) = (
        i64::from(inset[0].0),
        i64::from(inset[1].0),
        i64::from(inset[2].0),
        i64::from(inset[3].0),
    );
    let (cx, cy, cw, ch) = (x + l, y + t, (w - l - r).max(0), (h - t - b).max(0));
    if cw == 0 || ch == 0 || img.width == 0 || img.height == 0 {
        return Vec::new();
    }
    let content = rect_of(cx, cy, cw, ch);
    let (dw, dh) = fitted(rs.fit, natural, (cw, ch));
    let dx = cx + rs.pos_x.resolve(au(cw - dw)).0 as i64;
    let dy = cy + rs.pos_y.resolve(au(ch - dh)).0 as i64;
    let dest = rect_of(dx, dy, dw, dh);
    // An SVG is drawn again at the size it is shown (snapped as the rasterizer
    // will), so it is drawn 1:1 and sharp.
    let img = vector
        .and_then(|(v, cache)| {
            let w = snap(dx + dw) - snap(dx);
            let h = snap(dy + dh) - snap(dy);
            cache.render(v, u32::try_from(w).ok()?, u32::try_from(h).ok()?)
        })
        .unwrap_or_else(|| img.clone());
    let Some(idx) = list.add_image(&img) else {
        return Vec::new();
    };
    let content_shape = shape.map(|s| s.inset(inset));
    let inside = dx >= cx && dy >= cy && dx + dw <= cx + cw && dy + dh <= cy + ch;
    let mut out = Vec::new();
    let clipped = content_shape.is_some() || !inside;
    if clipped {
        out.push(clip_item(content_shape, content));
    }
    out.push(Item::Image {
        rect: dest,
        image: idx,
        filter: filter(rs.nearest),
    });
    if clipped {
        out.push(Item::PopClip);
    }
    out
}

/// Tile origins along one axis: positions of the tiles' near edges that
/// intersect `[c0, c1)`, and the (possibly adjusted) tile size.
pub(crate) fn tiles_1d(
    mode: Repeat,
    (p0, plen): (i64, i64),
    (c0, c1): (i64, i64),
    pos: i64,
    size: i64,
) -> (Vec<i64>, i64) {
    if size <= 0 {
        return (Vec::new(), size);
    }
    match mode {
        Repeat::NoRepeat => (vec![pos], size),
        Repeat::Repeat | Repeat::Round => {
            let size = if mode == Repeat::Round {
                let n = ((plen + size / 2) / size).max(1);
                (plen / n).max(1)
            } else {
                size
            };
            // The first tile whose far edge is past c0.
            let k0 = (c0 - pos).div_euclid(size);
            let mut v = Vec::new();
            let mut at = pos + k0 * size;
            while at < c1 && v.len() <= MAX_TILES {
                if at + size > c0 {
                    v.push(at);
                }
                at += size;
            }
            (v, size)
        }
        Repeat::Space => {
            let n = plen / size;
            if n <= 1 {
                // There is one, where it would be alone.
                return (vec![pos], size);
            }
            // The first is at the start of its area and the last at the end, and so it goes on
            // past those for as far as anything is seen.
            let of = |i: i64| p0 + mul_div(i, plen - size, n - 1);
            let mut i = (c0 - p0 - size).div_euclid(size.max(1)).min(0);
            while of(i) + size <= c0 {
                i += 1;
            }
            let mut v = Vec::new();
            while of(i) < c1 && v.len() <= MAX_TILES {
                v.push(of(i));
                i += 1;
            }
            (v, size)
        }
    }
}

/// What a picture says of its size, in the unit of layout: a gradient says nothing.
#[derive(Clone, Copy, Debug, Default)]
struct Says {
    width: Option<i64>,
    height: Option<i64>,
    /// So wide for so high.
    shape: Option<(i64, i64)>,
}

/// The size of the tile: CSS Backgrounds 3 section 3.9, and CSS Images 3 section 4.3 for what
/// says less than all.
fn layer_size(layer: &BgLayer, own: Says, (pw, ph): (i64, i64)) -> (i64, i64) {
    let comp = |c: SizeComp, basis: i64| match c {
        SizeComp::Auto => None,
        SizeComp::Len(lp) => Some(i64::from(lp.resolve(au(basis)).0).max(0)),
    };
    let fit = |how: ObjectFit| own.shape.map_or((pw, ph), |s| fitted(how, s, (pw, ph)));
    let (w, h) = match layer.size {
        BgSize::Contain => return fit(ObjectFit::Contain),
        BgSize::Cover => return fit(ObjectFit::Cover),
        BgSize::Explicit(w, h) => (comp(w, pw), comp(h, ph)),
    };
    let (w, h) = match (w, h) {
        (None, None) => match (own.width, own.height) {
            (None, None) => return fit(ObjectFit::Contain),
            it => it,
        },
        it => it,
    };
    let by_width = |w: i64| match own.shape {
        Some((sw, sh)) => mul_div(w, sh, sw),
        None => own.height.unwrap_or(ph),
    };
    let by_height = |h: i64| match own.shape {
        Some((sw, sh)) => mul_div(h, sw, sh),
        None => own.width.unwrap_or(pw),
    };
    match (w, h) {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => (w, by_width(w)),
        (None, Some(h)) => (by_height(h), h),
        (None, None) => (pw, ph),
    }
}

/// The items of one element's `background-image` layers. `border_box` and
/// `shape` as for [`content_items`]; `borders` its border widths.
pub(crate) fn background_items(
    list: &mut DisplayList,
    border_box: Rect,
    shape: Option<RoundedRect>,
    borders: [Au; 4],
    layers: &[BgLayer],
    pictures: (&ImageSet, &VectorCache),
) -> Vec<Item> {
    let mut none = Apart::default();
    background_items_in(
        list, border_box, shape, borders, layers, pictures, &mut none,
    )
}

/// Where the pictures are that do not move with the box: in the window, or with what scrolls in
/// the box, which is as large as this.
#[derive(Default)]
pub(crate) struct Apart {
    pub window: Option<Rect>,
    pub content: Option<Rect>,
    /// The box is that of the root, and what is behind it is seen in all of this.
    pub canvas: Option<Rect>,
    /// Which of the items are, and whether they are with what scrolls.
    pub items: Vec<(Range<usize>, bool)>,
}

/// As [`background_items`]. What does not move with the box is seen through it.
pub(crate) fn background_items_in(
    list: &mut DisplayList,
    border_box: Rect,
    shape: Option<RoundedRect>,
    borders: [Au; 4],
    layers: &[BgLayer],
    (images, cache): (&ImageSet, &VectorCache),
    apart: &mut Apart,
) -> Vec<Item> {
    let mut out = Vec::new();
    // Bottom layer first.
    for layer in layers.iter().rev() {
        let img = match &layer.image {
            BgImage::Url(u) => match images.urls.get(u) {
                Some(img) if img.width > 0 && img.height > 0 => Some(Picture {
                    img,
                    natural: images.natural(img),
                    vector: images.url_vectors.get(u),
                    zoom: images.zoom_of(),
                    cache,
                }),
                _ => continue,
            },
            BgImage::Gradient(_) => None,
        };
        let blend = (layer.blend != Blend::Normal)
            .then(|| {
                list.add_effect(Effect {
                    blend: layer.blend,
                    alpha: 255,
                    ..Effect::default()
                })
            })
            .flatten();
        let at = (Au(0), Au(0));
        out.extend(blend.map(|effect| Item::PushEffect { effect, at }));
        let window = apart.window.filter(|_| layer.fixed);
        let content = apart.content.filter(|_| layer.local);
        let from = out.len() + 1;
        layer_items(
            &mut out,
            list,
            (
                border_box,
                match (apart.canvas, window, content) {
                    (_, Some(r), _) => Area::Window(r),
                    (_, None, Some(r)) => Area::Content(r),
                    (Some(r), None, None) => Area::Canvas(r),
                    (None, None, None) => Area::Box,
                },
            ),
            shape,
            borders,
            layer,
            img,
        );
        if (window.is_some() || content.is_some()) && out.len() > from {
            let own = from..out.len() - 1;
            apart.items.push((own, content.is_some()));
        }
        out.extend(blend.map(|_| Item::PopEffect));
    }
    out
}

fn ref_box(
    which: RefBox,
    border_box: Rect,
    shape: Option<RoundedRect>,
    borders: [Au; 4],
    padding: [Au; 4],
) -> (Rect, Option<RoundedRect>) {
    match which {
        RefBox::Border => (border_box, shape),
        RefBox::Content => {
            let mut all = borders;
            for (a, p) in all.iter_mut().zip(padding) {
                *a = Au(a.0.max(0).saturating_add(p.0));
            }
            ref_box(RefBox::Padding, border_box, shape, all, [Au(0); 4])
        }
        RefBox::Padding => {
            let (x, y, w, h) = r64(border_box);
            let [t, r, b, l] = borders.map(|a| i64::from(a.0.max(0)));
            (
                rect_of(x + l, y + t, (w - l - r).max(0), (h - t - b).max(0)),
                shape.map(|s| s.inset(borders)),
            )
        }
    }
}

/// What a layer is placed in, and where it is seen.
#[derive(Clone, Copy)]
enum Area {
    /// As the box has it.
    Box,
    /// Placed in this, all of which the box may come past, and seen through the box.
    Window(Rect),
    /// Placed in what scrolls in the box, which this is, and seen through the padding box.
    Content(Rect),
    /// Placed in the box, and seen in all of this.
    Canvas(Rect),
}

/// The picture of a layer.
#[derive(Clone, Copy)]
struct Picture<'a> {
    img: &'a Arc<ImageData>,
    natural: (i64, i64),
    vector: Option<&'a Vector>,
    /// How large the page is shown, in percent.
    zoom: i64,
    cache: &'a VectorCache,
}

impl Picture<'_> {
    fn says(&self) -> Says {
        let (w, h) = self.natural;
        let Some(own) = self.vector.map(|v| v.doc.own_size()) else {
            return Says {
                width: Some(w * 60),
                height: Some(h * 60),
                shape: Some((w, h)),
            };
        };
        let at = |v: u32| i64::from(v) * 60 * self.zoom / 100;
        Says {
            width: own.width.map(at),
            height: own.height.map(at),
            shape: own.shape,
        }
    }

    /// It as it is drawn on a tile there: a drawing is made for that size, so it is sharp.
    fn for_tile(&self, x: i64, y: i64, w: i64, h: i64) -> Arc<ImageData> {
        let side = |from: i64, long: i64| u32::try_from(snap(from + long) - snap(from)).ok();
        let made = self.vector.and_then(|v| {
            let (w, h) = (side(x, w)?, side(y, h)?);
            if (w, h) == (self.img.width, self.img.height) {
                return None;
            }
            self.cache.render(v, w, h)
        });
        made.unwrap_or_else(|| self.img.clone())
    }
}

fn layer_items(
    out: &mut Vec<Item>,
    list: &mut DisplayList,
    (border_box, area): (Rect, Area),
    shape: Option<RoundedRect>,
    borders: [Au; 4],
    layer: &BgLayer,
    picture: Option<Picture<'_>>,
) {
    let (pos_rect, _) = ref_box(layer.origin, border_box, shape, borders, layer.padding);
    let (paint_rect, paint_shape) = ref_box(layer.clip, border_box, shape, borders, layer.padding);
    let mut own_clip = None;
    let (pos_rect, seen, paint_rect, paint_shape) = match area {
        Area::Box => (pos_rect, paint_rect, paint_rect, paint_shape),
        Area::Window(r) => (r, r, paint_rect, paint_shape),
        Area::Content(r) => {
            // The boxes are those of what scrolls, whose padding is that of the box.
            let of = |which| match which {
                RefBox::Border => {
                    ref_box(
                        RefBox::Border,
                        outset(r, borders),
                        None,
                        borders,
                        layer.padding,
                    )
                    .0
                }
                _ => ref_box(which, r, None, [Au(0); 4], layer.padding).0,
            };
            own_clip = (layer.clip == RefBox::Content).then(|| of(RefBox::Content));
            let (through, shape) =
                ref_box(RefBox::Padding, border_box, shape, borders, layer.padding);
            (of(layer.origin), own_clip.unwrap_or(r), through, shape)
        }
        Area::Canvas(r) => (pos_rect, r, r, None),
    };
    let (px0, py0, pw, ph) = r64(pos_rect);
    let (cx0, cy0, cw, ch) = r64(seen);
    if cw <= 0 || ch <= 0 {
        return;
    }
    let intrinsic = picture.map(|p| p.natural);
    let (w, h) = layer_size(
        layer,
        picture.map_or(Says::default(), |p| p.says()),
        (pw, ph),
    );
    if w <= 0 || h <= 0 {
        return;
    }
    let x = px0 + LenPct::resolve(layer.pos_x, au(pw - w)).0 as i64;
    let y = py0 + LenPct::resolve(layer.pos_y, au(ph - h)).0 as i64;
    let (xs, w) = tiles_1d(layer.repeat_x, (px0, pw), (cx0, cx0 + cw), x, w);
    // `round` in one axis with `auto` in the other keeps the ratio.
    let h = if let Some((iw, ih)) = intrinsic
        && layer.repeat_x == Repeat::Round
        && matches!(layer.size, BgSize::Explicit(_, SizeComp::Auto))
        && layer.repeat_y != Repeat::Round
    {
        mul_div(w, ih, iw)
    } else {
        h
    };
    let (ys, h) = tiles_1d(layer.repeat_y, (py0, ph), (cy0, cy0 + ch), y, h);
    let (Some(first_x), Some(first_y)) = (xs.first(), ys.first()) else {
        return;
    };
    if xs.len().saturating_mul(ys.len()) > MAX_TILES {
        return;
    }
    // Every tile of a gradient has one size, so they share one resolved fill.
    let index = match (&layer.image, picture) {
        (_, Some(p)) => list.add_image(&p.for_tile(*first_x, *first_y, w, h)),
        (BgImage::Gradient(g), None) => {
            crate::gradient::resolve(g, w, h).and_then(|f| list.add_gradient(f))
        }
        (BgImage::Url(_), None) => None,
    };
    let Some(index) = index else {
        return;
    };
    out.push(clip_item(paint_shape, paint_rect));
    out.extend(own_clip.map(|rect| Item::PushClip { rect }));
    for ty in &ys {
        for tx in &xs {
            let rect = rect_of(*tx, *ty, w, h);
            out.push(if picture.is_some() {
                Item::Image {
                    rect,
                    image: index,
                    filter: filter(layer.nearest),
                }
            } else {
                Item::Gradient {
                    rect,
                    gradient: index,
                }
            });
        }
    }
    out.extend(own_clip.map(|_| Item::PopClip));
    out.push(Item::PopClip);
}

/// The border box around a padding box.
fn outset(r: Rect, borders: [Au; 4]) -> Rect {
    let (x, y, w, h) = r64(r);
    let [t, r, b, l] = borders.map(|a| i64::from(a.0.max(0)));
    rect_of(x - l, y - t, w + l + r, h + t + b)
}

/// The image layers behind the whole page, which is `canvas`. They are placed as those of the
/// root element are, in its border box (CSS Backgrounds 3, section 2.11.2).
pub(crate) fn canvas_items(
    list: &mut DisplayList,
    canvas: Rect,
    (root, borders): (Rect, [Au; 4]),
    layers: &[BgLayer],
    images: (&ImageSet, &VectorCache),
) -> Vec<Item> {
    let mut apart = Apart {
        canvas: Some(canvas),
        ..Apart::default()
    };
    background_items_in(list, root, None, borders, layers, images, &mut apart)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_fit_sizes() {
        // A 40x20 picture in a 100x100 px box (Au).
        let b = (6000, 6000);
        let i = (40, 20);
        assert_eq!(fitted(ObjectFit::Fill, i, b), (6000, 6000));
        assert_eq!(fitted(ObjectFit::Contain, i, b), (6000, 3000));
        assert_eq!(fitted(ObjectFit::Cover, i, b), (12000, 6000));
        assert_eq!(fitted(ObjectFit::None, i, b), (2400, 1200));
        // Smaller than the box: scale-down keeps the intrinsic size.
        assert_eq!(fitted(ObjectFit::ScaleDown, i, b), (2400, 1200));
        // Larger than the box: it behaves as contain.
        assert_eq!(fitted(ObjectFit::ScaleDown, (400, 200), b), (6000, 3000));
    }

    #[test]
    fn repeat_tiles_cover_the_painting_area_exactly() {
        // Tile 10, origin 3, area [0, 25): tiles at -7, 3, 13, 23.
        let (v, s) = tiles_1d(Repeat::Repeat, (0, 25), (0, 25), 3, 10);
        assert_eq!((v, s), (vec![-7, 3, 13, 23], 10));
        let (v, _) = tiles_1d(Repeat::NoRepeat, (0, 25), (0, 25), 3, 10);
        assert_eq!(v, vec![3]);
    }

    #[test]
    fn space_spreads_whole_tiles_and_round_rescales() {
        // 25 wide, tile 10: two fit; the first at 0, the last ending at 25.
        let (v, s) = tiles_1d(Repeat::Space, (0, 25), (0, 25), 0, 10);
        assert_eq!((v, s), (vec![0, 15], 10));
        // It goes on in the borders.
        let (v, _) = tiles_1d(Repeat::Space, (0, 25), (-8, 28), 0, 10);
        assert_eq!(v, vec![-15, 0, 15]);
        // Only one fits: where its position says.
        let (v, _) = tiles_1d(Repeat::Space, (0, 15), (0, 15), 4, 10);
        assert_eq!(v, vec![4]);
        // 25 wide, tile 10: round(2.5) = 3 tiles of 8 (floor of 25/3).
        let (v, s) = tiles_1d(Repeat::Round, (0, 25), (0, 25), 0, 10);
        assert_eq!(s, 8);
        assert_eq!(v, vec![0, 8, 16, 24]);
    }
}
