//! `border-image`: a picture cut in nine, whose corners stay as they are and whose sides are
//! stretched or repeated (css-backgrounds-3 section 6).

use std::sync::Arc;

use px_css::image_style::{BgImage, BorderImage, Fill, Repeat, Side};
use px_layout::geom::Au;

use crate::display_list::{DisplayList, ImageData, ImageFilter, Item, Rect};
use crate::imgpaint::{ImageSet, tiles_1d};

/// The most pixels that a gradient is drawn in to be cut.
const MOST: i64 = 1 << 22;
/// The most tiles of one side.
const TILES: usize = 4096;

fn rect(x: i64, y: i64, w: i64, h: i64) -> Rect {
    let au = |v: i64| Au(i32::try_from(v).unwrap_or(if v < 0 { i32::MIN } else { i32::MAX }));
    Rect {
        x: au(x),
        y: au(y),
        width: au(w),
        height: au(h),
    }
}

/// The part of a picture between these columns and rows.
fn cut(of: &ImageData, (x0, x1): (u32, u32), (y0, y1): (u32, u32)) -> Option<Arc<ImageData>> {
    let (w, h) = (x1.checked_sub(x0)?, y1.checked_sub(y0)?);
    if w == 0 || h == 0 || x1 > of.width || y1 > of.height {
        return None;
    }
    let mut rgba = Vec::with_capacity(w as usize * h as usize * 4);
    for y in y0..y1 {
        let from = (y as usize * of.width as usize + x0 as usize) * 4;
        rgba.extend_from_slice(of.rgba.get(from..from + w as usize * 4)?);
    }
    Some(Arc::new(ImageData {
        width: w,
        height: h,
        natural: (w, h),
        rgba,
    }))
}

/// What to draw in place of the borders. `None` when the picture is not there, for which
/// there are the borders.
pub(super) fn items(
    list: &mut DisplayList,
    border_box: Rect,
    borders: [Au; 4],
    b: &BorderImage,
    images: &ImageSet,
) -> Option<Vec<Item>> {
    let widths = borders.map(|w| i64::from(w.0.max(0)));
    // The box that is framed, which may be larger.
    let mut out = [0i64; 4];
    for ((o, side), w) in out.iter_mut().zip(b.outset).zip(widths) {
        *o = match side {
            Side::Times(n) => (i64::from(n) * w) >> 16,
            Side::Length(l) => i64::from(l.abs.0.max(0)),
            Side::Auto => 0,
        };
    }
    let x = i64::from(border_box.x.0) - out[3];
    let y = i64::from(border_box.y.0) - out[0];
    let w = i64::from(border_box.width.0) + out[1] + out[3];
    let h = i64::from(border_box.height.0) + out[0] + out[2];
    if w <= 0 || h <= 0 {
        return Some(Vec::new());
    }
    let drawn;
    let (picture, natural): (&ImageData, (i64, i64)) = match &b.image {
        BgImage::Url(u) => {
            let img = images.urls.get(u)?;
            (img, images.natural(img))
        }
        BgImage::Gradient(g) => {
            let (pw, ph) = ((w + 30) / 60, (h + 30) / 60);
            if pw <= 0 || ph <= 0 || pw.checked_mul(ph)? > MOST {
                return None;
            }
            drawn = crate::gradient::resolve(g, pw * 60, ph * 60)?.drawn(pw, ph);
            (&drawn, (pw, ph))
        }
    };
    let (iw, ih) = (i64::from(picture.width), i64::from(picture.height));
    if iw == 0 || ih == 0 || natural.0 <= 0 || natural.1 <= 0 {
        return None;
    }
    // Where it is cut, in its own pixels, and how far that is from the edge in px of the page.
    let mut at = [0i64; 4];
    let mut reach = [0i64; 4];
    for (i, side) in b.slice.iter().enumerate() {
        let (long, own) = if i % 2 == 0 {
            (ih, natural.1)
        } else {
            (iw, natural.0)
        };
        let cut = match side {
            Side::Times(n) => (i64::from(*n) * long / own + (1 << 15)) >> 16,
            Side::Length(l) => i64::from(l.resolve(Au(i32::try_from(long * 60).ok()?)).0 + 30) / 60,
            Side::Auto => 0,
        };
        at[i] = cut.clamp(0, long);
        reach[i] = at[i] * 60 * own / long;
    }
    let mut wide = [0i64; 4];
    for (i, side) in b.width.iter().enumerate() {
        let long = if i % 2 == 0 { h } else { w };
        wide[i] = match side {
            Side::Times(n) => (i64::from(*n) * widths[i]) >> 16,
            Side::Length(l) => i64::from(l.resolve(Au(i32::try_from(long).ok()?)).0.max(0)),
            Side::Auto => reach[i],
        };
    }
    // Two that would overlap are both made smaller, and all others by as much.
    let mut part = (1, 1);
    for (sum, long) in [(wide[0] + wide[2], h), (wide[1] + wide[3], w)] {
        if sum > long
            && i128::from(long) * i128::from(part.1) < i128::from(part.0) * i128::from(sum)
        {
            part = (long, sum);
        }
    }
    let wide = wide.map(|v| v * part.0 / part.1);

    let to_x = [0, wide[3], w - wide[1], w].map(|v| v + x);
    let to_y = [0, wide[0], h - wide[2], h].map(|v| v + y);
    let of_x = [0, at[3], (iw - at[1]).max(0), iw];
    let of_y = [0, at[0], (ih - at[2]).max(0), ih];
    let mut all = Vec::new();
    for row in 0..3 {
        for column in 0..3 {
            if row == 1 && column == 1 && !b.middle {
                continue;
            }
            let (x0, x1) = (to_x[column], to_x[column + 1]);
            let (y0, y1) = (to_y[row], to_y[row + 1]);
            let (sx, sy) = ((of_x[column], of_x[column + 1]), (of_y[row], of_y[row + 1]));
            if x1 <= x0 || y1 <= y0 || sx.1 <= sx.0 || sy.1 <= sy.0 {
                continue;
            }
            let span = |s: (i64, i64)| Some((u32::try_from(s.0).ok()?, u32::try_from(s.1).ok()?));
            let Some(piece) = span(sx).zip(span(sy)).and_then(|(c, r)| cut(picture, c, r)) else {
                continue;
            };
            let Some(image) = list.add_image(&piece) else {
                continue;
            };
            // A side is as thick as its border is, and as long as that makes it.
            let (sw, sh) = (sx.1 - sx.0, sy.1 - sy.0);
            let by = |thick: i64, of: i64, long: i64| (long * thick / of.max(1)).max(1);
            let long_x = match row {
                0 => by(wide[0], at[0], sw),
                2 => by(wide[2], at[2], sw),
                _ if wide[0] > 0 => by(wide[0], at[0], sw),
                _ => sw * 60,
            };
            let long_y = match column {
                0 => by(wide[3], at[3], sh),
                2 => by(wide[1], at[1], sh),
                _ if wide[3] > 0 => by(wide[3], at[3], sh),
                _ => sh * 60,
            };
            let along = |fill: Fill, inner: bool, (a, z): (i64, i64), long: i64| match fill {
                Fill::Repeat(mode) if inner => {
                    let first = match mode {
                        // One is in the middle.
                        Repeat::Repeat => a + (z - a - long) / 2,
                        _ => a,
                    };
                    tiles_1d(mode, (a, z - a), (a, z), first, long)
                }
                _ => (vec![a], z - a),
            };
            let (xs, tw) = along(b.fill[0], column == 1, (x0, x1), long_x);
            let (ys, th) = along(b.fill[1], row == 1, (y0, y1), long_y);
            if xs.len().saturating_mul(ys.len()) > TILES {
                continue;
            }
            all.push(Item::PushClip {
                rect: rect(x0, y0, x1 - x0, y1 - y0),
            });
            for ty in &ys {
                for tx in &xs {
                    all.push(Item::Image {
                        rect: rect(*tx, *ty, tw, th),
                        image,
                        filter: if b.nearest {
                            ImageFilter::Nearest
                        } else {
                            ImageFilter::Smooth
                        },
                    });
                }
            }
            all.push(Item::PopClip);
        }
    }
    Some(all)
}
