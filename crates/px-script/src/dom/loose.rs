//! Pictures and canvases that are no part of a page (HTML, "images" and "the OffscreenCanvas
//! interface"): sites make a photo smaller with them before they send it, most of them in a
//! worker.
//!
//! An `OffscreenCanvas` is a `<canvas>` that nothing can put into the page, so all that is
//! done with one is done here too. An `ImageBitmap` is only the picture.

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::object::builtins::JsPromise;
use boa_engine::{Context, JsResult, JsValue, js_string};
use px_dom::NodeId;

use super::blob::Blob;
use super::canvas::{self, Bits, Drawing, Ink, PLAIN, What};
use super::host::{self, HTMLCanvasElement, ImageBitmap, OffscreenCanvas, rt};
use super::things::Thing;
use super::{H, Page, R, boa, cast, from_key, key, on};

/// Most pixels that one of either has.
const MOST_PIXELS: u64 = 1 << 24;

/// A new `ImageBitmap`.
pub(super) fn bitmap(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    of: Option<Bits>,
) -> JsResult<JsValue> {
    let mut p = page.borrow_mut();
    let size = of.as_ref().map_or((0, 0), |b| b.size);
    p.canvases.fresh += u64::from(size.0) * u64::from(size.1) * 4;
    let at = p.things.add(Thing::Bitmap(of));
    drop(p);
    boa::wrap::<Page, ImageBitmap>(ctx, "ImageBitmap", from_key(at))
}

/// The picture of one, `Some(None)` once it is closed, `None` for anything else.
pub(super) fn bits_of(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    v: &JsValue,
) -> JsResult<Option<Option<Bits>>> {
    let Some(at) = boa::handle_of::<Page>(ctx, v, "ImageBitmap")? else {
        return Ok(None);
    };
    Ok(match page.borrow().things.get(at) {
        Some(Thing::Bitmap(b)) => Some(b.clone()),
        _ => None,
    })
}

/// One that came from elsewhere, or is a copy.
pub(super) fn bitmap_with(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    size: (u32, u32),
    pixels: Vec<u8>,
) -> JsResult<JsValue> {
    let bits = page.borrow_mut().outside.bits_with(size, pixels);
    bitmap(ctx, page, bits)
}

/// What is asked for of a picture beside where it is.
struct Wanted {
    width: Option<u32>,
    height: Option<u32>,
    flipped: bool,
    smooth: bool,
}

fn wanted(ctx: &mut Context, options: &JsValue) -> JsResult<Wanted> {
    let mut out = Wanted {
        width: None,
        height: None,
        flipped: false,
        smooth: true,
    };
    let Some(o) = options.as_object() else {
        return Ok(out);
    };
    for (name, to) in [
        (js_string!("resizeWidth"), &mut out.width),
        (js_string!("resizeHeight"), &mut out.height),
    ] {
        let v = o.get(name, ctx)?;
        if !v.is_undefined() {
            let n = canvas::count(ctx, &v)?;
            if n == 0 {
                return canvas::fail(ctx, "InvalidStateError", "a picture has at least one pixel");
            }
            *to = Some(n);
        }
    }
    let turned = o.get(js_string!("imageOrientation"), ctx)?;
    out.flipped = turned == js_string!("flipY").into();
    let quality = o.get(js_string!("resizeQuality"), ctx)?;
    out.smooth = quality != js_string!("pixelated").into();
    Ok(out)
}

fn make(ctx: &mut Context, page: &Rc<RefCell<Page>>, given: &[JsValue]) -> JsResult<JsValue> {
    let Some((source, rest)) = given.split_first() else {
        return canvas::type_error("there is nothing to make a picture of");
    };
    let (part, options) = match rest {
        [x, y, w, h, rest @ ..] => {
            let mut part = [0i32; 4];
            for (to, v) in part.iter_mut().zip([x, y, w, h]) {
                *to = v.to_i32(ctx)?;
            }
            if part[2] == 0 || part[3] == 0 {
                return Err(boa_engine::JsNativeError::range()
                    .with_message("a part of a picture has a size")
                    .into());
            }
            (Some(part), rest.first())
        }
        _ => (None, rest.first()),
    };
    let wanted = wanted(ctx, options.unwrap_or(&JsValue::undefined()))?;
    let found = if let Some(at) = boa::handle_of::<Page>(ctx, source, "Blob")? {
        let file = page
            .borrow()
            .blob::<host::Blob>(from_key(at))
            .map(|b| b.bytes.clone());
        file.ok().and_then(|f| page.borrow_mut().outside.decode(&f))
    } else if let Some((size, bytes)) = canvas::pixels_of(ctx, page, source)? {
        page.borrow_mut().outside.bits_with(size, bytes)
    } else {
        canvas::bits_of(ctx, page, source)?
    };
    let Some(of) = found else {
        return canvas::fail(ctx, "InvalidStateError", "that is no picture");
    };
    let own = (of.size.0 as i32, of.size.1 as i32);
    let [x, y, w, h] = part.unwrap_or([0, 0, own.0, own.1]);
    let (w, h, x, y) = (
        w.unsigned_abs(),
        h.unsigned_abs(),
        x.min(x.saturating_add(w)),
        y.min(y.saturating_add(h)),
    );
    // The side that is not said goes along.
    let along = |a: u32, b: u32, by: u32| {
        let n = u64::from(a) * u64::from(b);
        u32::try_from(n.div_ceil(u64::from(by.max(1)))).unwrap_or(u32::MAX)
    };
    let size = match (wanted.width, wanted.height) {
        (Some(a), Some(b)) => (a, b),
        (Some(a), None) => (a, along(h, a, w)),
        (None, Some(b)) => (along(w, b, h), b),
        (None, None) => (w, h),
    };
    if (x, y) == (0, 0) && (w, h) == of.size && size == of.size && !wanted.flipped {
        return bitmap(ctx, page, Some(of));
    }
    if u64::from(size.0) * u64::from(size.1) > MOST_PIXELS {
        return canvas::fail(ctx, "InvalidStateError", "that is too many pixels");
    }
    let matrix = if wanted.flipped {
        [1., 0., 0., -1., 0., f64::from(size.1)]
    } else {
        PLAIN
    };
    let clean = of.clean;
    let drawing = Drawing {
        what: What::Picture {
            of,
            from: [x.into(), y.into(), w.into(), h.into()],
            to: [0., 0., size.0.into(), size.1.into()],
            matrix,
            smooth: wanted.smooth,
        },
        ink: Ink::Color([0; 4]),
        matrix: PLAIN,
        alpha: 1.,
        op: "source-over".into(),
        clip: None,
        shadow: None,
    };
    let made = page.borrow_mut().outside.drawn(size, &drawing);
    // A part that is beside the picture has clear pixels.
    let made = made.or_else(|| {
        let clear = vec![0; size.0 as usize * size.1 as usize * 4];
        page.borrow_mut().outside.bits_with(size, clear)
    });
    bitmap(ctx, page, made.map(|b| Bits { clean, ..b }))
}

/// `createImageBitmap(image)`, of all of it or a part.
pub(super) fn create(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    given: &[JsValue],
) -> JsResult<JsValue> {
    let made = make(ctx, page, given);
    Ok(JsPromise::from_result(made, ctx)?.into())
}

/// `convertToBlob()`.
pub(super) fn to_blob(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<OffscreenCanvas>,
    options: &JsValue,
) -> JsResult<JsValue> {
    let made = file(ctx, page, this, options);
    Ok(JsPromise::from_result(made, ctx)?.into())
}

fn file(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<OffscreenCanvas>,
    options: &JsValue,
) -> JsResult<JsValue> {
    let (kind, quality) = match options.as_object() {
        Some(o) => (
            o.get(js_string!("type"), ctx)?,
            o.get(js_string!("quality"), ctx)?,
        ),
        None => Default::default(),
    };
    let kind = match kind.as_string() {
        Some(k) => k.to_std_string_lossy(),
        None => String::new(),
    };
    let jpeg = canvas::quality_of(&kind, &quality);
    let Some(file) = canvas::file(ctx, page, cast(this), jpeg)? else {
        return canvas::fail(ctx, "IndexSizeError", "it has no pixels");
    };
    let at = page.borrow_mut().new_blob(Blob {
        bytes: file.into(),
        kind: canvas::type_of(jpeg).to_owned(),
        file: None,
    });
    boa::wrap::<Page, host::Blob>(ctx, "Blob", at)
}

/// `transferToImageBitmap()`: what is on it goes, and it is clear.
pub(super) fn take(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<OffscreenCanvas>,
) -> JsResult<JsValue> {
    let id = page.borrow().node(this);
    let id = id.map_err(|e| boa::host_error(ctx, e))?;
    let Some(of) = page.borrow_mut().take_canvas(id) else {
        return canvas::fail(ctx, "InvalidStateError", "it has no context, or no pixels");
    };
    bitmap(ctx, page, Some(of))
}

impl Page {
    pub(super) fn is_loose(&self, id: NodeId) -> bool {
        self.canvases.loose.contains(&id)
    }

    fn set_side(&mut self, this: H<OffscreenCanvas>, name: &str, n: u32) -> R<()> {
        let id = self.node(this)?;
        self.put_attribute(id, px_dom::name_of("", None, name), &n.to_string())
    }
}

impl host::OffscreenCanvasHost for Page {
    fn construct(&mut self, width: u32, height: u32) -> R<H<OffscreenCanvas>> {
        let id = self.new_html("canvas")?;
        self.canvases.loose.insert(id);
        let this: H<OffscreenCanvas> = on(id);
        self.set_side(this, "width", width)?;
        self.set_side(this, "height", height)?;
        Ok(this)
    }

    fn width(&mut self, this: H<OffscreenCanvas>) -> R<u32> {
        let id = self.node(this)?;
        Ok(self.size_of_canvas(id).0)
    }

    fn set_width(&mut self, this: H<OffscreenCanvas>, value: u32) -> R<()> {
        self.set_side(this, "width", value)
    }

    fn height(&mut self, this: H<OffscreenCanvas>) -> R<u32> {
        let id = self.node(this)?;
        Ok(self.size_of_canvas(id).1)
    }

    fn set_height(&mut self, this: H<OffscreenCanvas>, value: u32) -> R<()> {
        self.set_side(this, "height", value)
    }
}

impl host::ImageBitmapHost for Page {
    fn width(&mut self, this: H<ImageBitmap>) -> R<u32> {
        self.size_of_bitmap(this).map(|s| s.0)
    }

    fn height(&mut self, this: H<ImageBitmap>) -> R<u32> {
        self.size_of_bitmap(this).map(|s| s.1)
    }

    fn close(&mut self, this: H<ImageBitmap>) -> R<()> {
        if let Some(Thing::Bitmap(b)) = self.things.get_mut(key(this)) {
            *b = None;
        }
        Ok(())
    }
}

impl Page {
    fn size_of_bitmap(&self, this: H<ImageBitmap>) -> R<(u32, u32)> {
        match self.things.get(key(this)) {
            Some(Thing::Bitmap(b)) => Ok(b.as_ref().map_or((0, 0), |b| b.size)),
            _ => Err(rt::HostError::Stale),
        }
    }
}

/// The context of a canvas of either kind.
pub(super) fn context(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<OffscreenCanvas>,
    kind: &str,
    options: &JsValue,
) -> JsResult<JsValue> {
    canvas::get_context(ctx, page, cast::<_, HTMLCanvasElement>(this), kind, options)
}
