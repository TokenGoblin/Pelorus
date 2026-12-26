//! What a page reads and writes the attributes of a drawing through (SVG 2, "Basic data
//! types and interfaces"): lengths with their units, transforms one after another, points.
//!
//! Each of them stands for an attribute, and looks at it anew each time. Nothing moves by
//! itself here (`<animate>`), so what is animated is what is there.

use px_dom::NodeId;

use super::geometry::Matrix;
use super::host::{
    self, DOMMatrix, DOMMatrixReadOnly, DOMPoint, DOMRect, DOMRectReadOnly, SVGAnimatedLength,
    SVGAnimatedNumber, SVGAnimatedRect, SVGAnimatedString, SVGAnimatedTransformList, SVGLength,
    SVGNumber, SVGPointList, SVGTransform, SVGTransformList,
};
use super::svg::{numbers, transform};
use super::things::Thing;
use super::{H, Page, R, dom, from_key, key};

/// An attribute of an element, for what is one.
type Spot = Option<(NodeId, &'static str)>;

/// How many points or transforms one attribute is read for.
const MOST: usize = 1 << 16;

/// One of the values.
pub(crate) enum Value {
    /// An attribute, whatever is in it.
    Of(NodeId, &'static str),
    /// A length, and the attribute that it is.
    Length(Text),
    Number(f32),
    /// A transform, and which of a list it is.
    Transform(Text, usize),
}

impl Value {
    pub fn named(&self, say: &mut dyn FnMut(NodeId)) {
        match self {
            Value::Of(n, _) => say(*n),
            Value::Length(t) | Value::Transform(t, _) => t.at.iter().for_each(|(n, _)| say(*n)),
            Value::Number(_) => {}
        }
    }
}

/// A value as it is written, by itself or in an attribute of an element.
pub(crate) struct Text {
    at: Spot,
    text: String,
}

impl Text {
    fn alone(text: impl Into<String>) -> Self {
        Text {
            at: None,
            text: text.into(),
        }
    }
}

/// The units in the order of the numbers that they have, after the one with none.
const UNITS: [&str; 9] = ["%", "em", "ex", "px", "cm", "mm", "in", "pt", "pc"];

/// The number of a unit, and how much of it, `None` for what is no length.
fn read_length(text: &str) -> Option<(u16, f64)> {
    let text = text.trim();
    let (at, unit) = UNITS
        .iter()
        .enumerate()
        .find_map(|(i, u)| Some((text.strip_suffix(u)?, i + 2)))
        .unwrap_or((text, 1));
    let n: f64 = at.trim().parse().ok()?;
    n.is_finite().then_some((unit as u16, n))
}

fn write_length(unit: u16, n: f64) -> Option<String> {
    let name = match unit {
        1 => "",
        _ => UNITS.get(usize::from(unit).checked_sub(2)?)?,
    };
    Some(format!("{}{name}", n as f32))
}

/// The transforms in an attribute, each as it is written. None when anything is wrong.
fn parts(text: &str) -> Vec<String> {
    let trim = |s: &str| {
        s.trim_matches(|c: char| c.is_whitespace() || c == ',')
            .to_owned()
    };
    let all: Vec<String> = text.split_inclusive(')').take(MOST).map(trim).collect();
    let all: Vec<String> = all.into_iter().filter(|p| !p.is_empty()).collect();
    if all.iter().all(|p| kind(p) != 0) {
        all
    } else {
        Vec::new()
    }
}

/// What a transform is, as `SVGTransform` numbers them.
fn kind(part: &str) -> u16 {
    let Some((name, inside)) = part.split_once('(') else {
        return 0;
    };
    match (name.trim(), numbers(inside).len()) {
        ("matrix", 6) => 1,
        ("translate", 1 | 2) => 2,
        ("scale", 1 | 2) => 3,
        ("rotate", 1 | 3) => 4,
        ("skewX", 1) => 5,
        ("skewY", 1) => 6,
        _ => 0,
    }
}

fn as_matrix(m: &Matrix) -> String {
    let six = m.six().map(|n| (n as f32).to_string());
    format!("matrix({})", six.join(" "))
}

fn past<T>() -> R<T> {
    dom("IndexSizeError", "there are not that many")
}

impl Page {
    /// What stands for an attribute.
    pub(super) fn svg_of<T, U>(&mut self, this: H<T>, name: &'static str) -> R<H<U>> {
        let id = self.node(this)?;
        Ok(self.svg_new(Value::Of(id, name)))
    }

    pub(super) fn svg_new<U>(&mut self, value: Value) -> H<U> {
        from_key(self.things.add(Thing::Svg(Box::new(value))))
    }

    pub(super) fn new_length(&mut self) -> H<SVGLength> {
        self.svg_new(Value::Length(Text::alone("0")))
    }

    pub(super) fn new_transform(&mut self, m: Matrix) -> H<SVGTransform> {
        self.svg_new(Value::Transform(Text::alone(as_matrix(&m)), 0))
    }

    fn value<T>(&self, this: H<T>) -> R<&Value> {
        match self.things.get(key(this)) {
            Some(Thing::Svg(v)) => Ok(v),
            _ => Err(super::rt::HostError::Stale),
        }
    }

    /// The attribute that something stands for.
    fn meant<T>(&self, this: H<T>) -> R<(NodeId, &'static str)> {
        match self.value(this)? {
            Value::Of(id, name) => Ok((*id, name)),
            _ => Err(super::rt::HostError::Stale),
        }
    }

    fn written_at(&self, id: NodeId, name: &str) -> Option<String> {
        // Before SVG 2 a link was one of XLink's.
        let old = || {
            self.attribute_of(id, "xlink:href")
                .filter(|_| name == "href")
        };
        self.attribute_of(id, name).or_else(old)
    }

    fn write_at(&mut self, id: NodeId, name: &str, value: &str) -> R<()> {
        let old = name == "href" && self.attribute_of(id, name).is_none();
        let name = match old.then(|| self.find_attribute(id, "xlink:href")).flatten() {
            Some(old) => old,
            None => px_dom::name_of("", None, name),
        };
        self.put_attribute(id, name, value)
    }

    fn text_in<T>(&self, this: H<T>) -> R<String> {
        let (id, name) = self.meant(this)?;
        Ok(self.written_at(id, name).unwrap_or_default())
    }

    // -- lengths ---------------------------------------------------------------------

    /// A length as it is written now, and what it is of.
    fn length_now(&self, this: H<SVGLength>) -> R<((u16, f64), Spot)> {
        let Value::Length(l) = self.value(this)? else {
            return Err(super::rt::HostError::Stale);
        };
        let there = l.at.and_then(|(id, name)| self.attribute_of(id, name));
        let text = match l.at {
            Some(_) => there,
            None => Some(l.text.clone()),
        };
        let read = text.as_deref().and_then(read_length);
        Ok((
            read.or_else(|| read_length(&l.text)).unwrap_or((1, 0.)),
            l.at,
        ))
    }

    fn write_length_now(&mut self, this: H<SVGLength>, text: String) -> R<()> {
        let Some(Thing::Svg(v)) = self.things.get_mut(key(this)) else {
            return Err(super::rt::HostError::Stale);
        };
        let Value::Length(l) = &mut **v else {
            return Err(super::rt::HostError::Stale);
        };
        match l.at {
            Some((id, name)) => self.write_at(id, name, &text),
            None => {
                l.text = text;
                Ok(())
            }
        }
    }

    /// How many pixels one of a unit is.
    fn pixels_of(&mut self, unit: u16, at: Spot) -> f64 {
        let em = |page: &mut Self| {
            let size = at.map(|(id, _)| page.outside.computed(id, None, "font-size"));
            let size = numbers(&size.unwrap_or_default());
            size.first().copied().unwrap_or(16.)
        };
        match unit {
            2 => at.map_or(0., |(id, name)| {
                let (w, h) = self.view_of(id);
                let all = match name {
                    "x" | "width" | "cx" | "rx" | "x1" | "x2" | "fx" => w,
                    "y" | "height" | "cy" | "ry" | "y1" | "y2" | "fy" => h,
                    _ => (w * w + h * h).sqrt() / std::f64::consts::SQRT_2,
                };
                all / 100.
            }),
            3 => em(self),
            4 => em(self) / 2.,
            6 => 96. / 2.54,
            7 => 9.6 / 2.54,
            8 => 96.,
            9 => 4. / 3.,
            10 => 16.,
            _ => 1.,
        }
    }

    /// A length in an attribute, in the units of the drawing. `None` for what is none.
    pub(super) fn length_in(&mut self, id: NodeId, name: &'static str, text: &str) -> Option<f64> {
        if let Some((unit, n)) = read_length(text) {
            return Some(n * self.pixels_of(unit, Some((id, name))));
        }
        let text = text.trim();
        let of = |unit| text.strip_suffix(unit)?.trim().parse::<f64>().ok();
        let s = self.outside.sight();
        let (w, h) = (s.width / 100., s.height / 100.);
        let of_window = [("vw", w), ("vh", h), ("vmin", w.min(h)), ("vmax", w.max(h))];
        of_window
            .into_iter()
            .find_map(|(unit, one)| Some(of(unit)? * one))
            .filter(|n| n.is_finite())
    }

    // -- lists -----------------------------------------------------------------------

    fn points_in(&self, this: H<SVGPointList>) -> R<Vec<(f64, f64)>> {
        let all = numbers(&self.text_in(this)?);
        Ok(all
            .as_chunks::<2>()
            .0
            .iter()
            .map(|[x, y]| (*x, *y))
            .collect())
    }

    fn put_points(&mut self, this: H<SVGPointList>, all: &[(f64, f64)]) -> R<()> {
        let (id, name) = self.meant(this)?;
        let one = |(x, y): &(f64, f64)| format!("{},{}", *x as f32, *y as f32);
        let text = all.iter().map(one).collect::<Vec<_>>().join(" ");
        self.write_at(id, name, &text)
    }

    fn point_in(&self, point: H<DOMPoint>) -> R<(f64, f64)> {
        match self.things.get(key(point)) {
            Some(Thing::Point([x, y, ..])) => Ok((*x, *y)),
            _ => Err(super::rt::HostError::Stale),
        }
    }

    /// A transform as it is written.
    fn transform_text(&self, this: H<SVGTransform>) -> R<String> {
        match self.value(this)? {
            Value::Transform(t, _) => Ok(t.text.clone()),
            _ => Err(super::rt::HostError::Stale),
        }
    }

    fn put_parts(&mut self, this: H<SVGTransformList>, all: &[String]) -> R<()> {
        let (id, name) = self.meant(this)?;
        self.write_at(id, name, &all.join(" "))
    }

    /// Write a transform, in the list too that it is of.
    fn put_transform(&mut self, this: H<SVGTransform>, text: String) -> R<()> {
        let Some(Thing::Svg(v)) = self.things.get_mut(key(this)) else {
            return Err(super::rt::HostError::Stale);
        };
        let Value::Transform(t, at) = &mut **v else {
            return Err(super::rt::HostError::Stale);
        };
        let was = std::mem::replace(&mut t.text, text.clone());
        let (of, at) = (t.at, *at);
        let Some((id, name)) = of else { return Ok(()) };
        let mut all = parts(&self.attribute_of(id, name).unwrap_or_default());
        // Another may be in its place by now.
        match all.get_mut(at).filter(|p| **p == was) {
            Some(slot) => *slot = text,
            None => return Ok(()),
        }
        self.write_at(id, name, &all.join(" "))
    }

    /// Say of a transform that it is one of a list.
    fn belongs(&mut self, item: H<SVGTransform>, list: H<SVGTransformList>, i: usize) -> R<()> {
        let of = self.meant(list)?;
        if let Some(Thing::Svg(v)) = self.things.get_mut(key(item))
            && let Value::Transform(t, at) = &mut **v
        {
            (t.at, *at) = (Some(of), i);
        }
        Ok(())
    }

    fn change_parts(
        &mut self,
        list: H<SVGTransformList>,
        item: H<SVGTransform>,
        change: impl FnOnce(&mut Vec<String>, String) -> R<usize>,
    ) -> R<H<SVGTransform>> {
        let mut all = parts(&self.text_in(list)?);
        let text = self.transform_text(item)?;
        let i = change(&mut all, text)?;
        self.put_parts(list, &all)?;
        self.belongs(item, list, i)?;
        Ok(item)
    }

    fn change_points(
        &mut self,
        list: H<SVGPointList>,
        item: H<DOMPoint>,
        change: impl FnOnce(&mut Vec<(f64, f64)>, (f64, f64)) -> R<()>,
    ) -> R<H<DOMPoint>> {
        let mut all = self.points_in(list)?;
        let point = self.point_in(item)?;
        change(&mut all, point)?;
        self.put_points(list, &all)?;
        Ok(item)
    }
}

impl host::SVGAnimatedStringHost for Page {
    fn base_val(&mut self, this: H<SVGAnimatedString>) -> R<String> {
        self.text_in(this)
    }

    fn set_base_val(&mut self, this: H<SVGAnimatedString>, value: String) -> R<()> {
        let (id, name) = self.meant(this)?;
        self.write_at(id, name, &value)
    }

    fn anim_val(&mut self, this: H<SVGAnimatedString>) -> R<String> {
        self.text_in(this)
    }
}

impl host::SVGAnimatedNumberHost for Page {
    fn base_val(&mut self, this: H<SVGAnimatedNumber>) -> R<f32> {
        let all = numbers(&self.text_in(this)?);
        Ok(all.first().copied().unwrap_or(0.) as f32)
    }

    fn set_base_val(&mut self, this: H<SVGAnimatedNumber>, value: f32) -> R<()> {
        let (id, name) = self.meant(this)?;
        self.write_at(id, name, &value.to_string())
    }

    fn anim_val(&mut self, this: H<SVGAnimatedNumber>) -> R<f32> {
        host::SVGAnimatedNumberHost::base_val(self, this)
    }
}

impl host::SVGNumberHost for Page {
    fn value(&mut self, this: H<SVGNumber>) -> R<f32> {
        match Page::value(self, this)? {
            Value::Number(n) => Ok(*n),
            _ => Err(super::rt::HostError::Stale),
        }
    }

    fn set_value(&mut self, this: H<SVGNumber>, value: f32) -> R<()> {
        if let Some(Thing::Svg(v)) = self.things.get_mut(key(this)) {
            **v = Value::Number(value);
        }
        Ok(())
    }
}

impl host::SVGAnimatedLengthHost for Page {
    fn base_val(&mut self, this: H<SVGAnimatedLength>) -> R<H<SVGLength>> {
        let (id, name) = self.meant(this)?;
        // What it is where it is not said.
        let text = match (self.svg_name(id).as_deref(), name) {
            (Some("svg"), "width" | "height") => "100%",
            (Some("linearGradient"), "x2") => "100%",
            (Some("radialGradient"), "cx" | "cy" | "r") => "50%",
            (Some("radialGradient"), "fx" | "fy") => {
                let of = if name == "fx" { "cx" } else { "cy" };
                &self.attribute_of(id, of).unwrap_or_else(|| "50%".into())
            }
            (Some("mask"), "x" | "y") => "-10%",
            (Some("mask"), _) => "120%",
            _ => "0",
        };
        let text = text.to_owned();
        let at = Some((id, name));
        Ok(self.svg_new(Value::Length(Text { at, text })))
    }

    fn anim_val(&mut self, this: H<SVGAnimatedLength>) -> R<H<SVGLength>> {
        self.base_val(this)
    }
}

impl host::SVGLengthHost for Page {
    fn unit_type(&mut self, this: H<SVGLength>) -> R<u16> {
        Ok(self.length_now(this)?.0.0)
    }

    fn value(&mut self, this: H<SVGLength>) -> R<f32> {
        let ((unit, n), at) = self.length_now(this)?;
        Ok((n * self.pixels_of(unit, at)) as f32)
    }

    fn set_value(&mut self, this: H<SVGLength>, value: f32) -> R<()> {
        let ((unit, _), at) = self.length_now(this)?;
        let one = self.pixels_of(unit, at);
        let (unit, n) = match f64::from(value) / one {
            n if n.is_finite() => (unit, n),
            _ => (1, f64::from(value)),
        };
        self.write_length_now(this, write_length(unit, n).unwrap_or_default())
    }

    fn value_in_specified_units(&mut self, this: H<SVGLength>) -> R<f32> {
        Ok(self.length_now(this)?.0.1 as f32)
    }

    fn set_value_in_specified_units(&mut self, this: H<SVGLength>, value: f32) -> R<()> {
        let unit = self.length_now(this)?.0.0;
        self.new_value_specified_units(this, unit, value)
    }

    fn value_as_string(&mut self, this: H<SVGLength>) -> R<String> {
        let (unit, n) = self.length_now(this)?.0;
        Ok(write_length(unit, n).unwrap_or_default())
    }

    fn set_value_as_string(&mut self, this: H<SVGLength>, value: String) -> R<()> {
        if read_length(&value).is_none() {
            return dom("SyntaxError", "that is no length");
        }
        self.write_length_now(this, value.trim().to_owned())
    }

    fn new_value_specified_units(&mut self, this: H<SVGLength>, unit: u16, value: f32) -> R<()> {
        match write_length(unit, f64::from(value)) {
            Some(text) => self.write_length_now(this, text),
            None => dom("NotSupportedError", "there is no such unit"),
        }
    }

    fn convert_to_specified_units(&mut self, this: H<SVGLength>, unit: u16) -> R<()> {
        let ((was, n), at) = self.length_now(this)?;
        let n = n * self.pixels_of(was, at) / self.pixels_of(unit, at);
        match write_length(unit, n).filter(|_| n.is_finite()) {
            Some(text) => self.write_length_now(this, text),
            None => dom("NotSupportedError", "there is no such unit"),
        }
    }
}

impl host::SVGAnimatedRectHost for Page {
    fn base_val(&mut self, this: H<SVGAnimatedRect>) -> R<Option<H<DOMRect>>> {
        let all = numbers(&self.text_in(this)?);
        let rect = <[f64; 4]>::try_from(all.as_slice()).unwrap_or_default();
        Ok(Some(from_key(self.things.add(Thing::Rect(rect)))))
    }

    fn anim_val(&mut self, this: H<SVGAnimatedRect>) -> R<Option<H<DOMRectReadOnly>>> {
        Ok(self.base_val(this)?.map(super::cast))
    }
}

impl host::SVGAnimatedTransformListHost for Page {
    fn base_val(&mut self, this: H<SVGAnimatedTransformList>) -> R<H<SVGTransformList>> {
        let (id, name) = self.meant(this)?;
        Ok(self.svg_new(Value::Of(id, name)))
    }

    fn anim_val(&mut self, this: H<SVGAnimatedTransformList>) -> R<H<SVGTransformList>> {
        self.base_val(this)
    }
}

impl host::SVGPointListHost for Page {
    fn length(&mut self, this: H<SVGPointList>) -> R<u32> {
        Ok(self.points_in(this)?.len() as u32)
    }

    fn number_of_items(&mut self, this: H<SVGPointList>) -> R<u32> {
        host::SVGPointListHost::length(self, this)
    }

    fn clear(&mut self, this: H<SVGPointList>) -> R<()> {
        self.put_points(this, &[])
    }

    fn initialize(&mut self, this: H<SVGPointList>, item: H<DOMPoint>) -> R<H<DOMPoint>> {
        self.change_points(this, item, |all, p| {
            *all = vec![p];
            Ok(())
        })
    }

    fn get_item(&mut self, this: H<SVGPointList>, index: u32) -> R<H<DOMPoint>> {
        match self.points_in(this)?.get(index as usize) {
            Some(p) => Ok(self.new_point(*p)),
            None => past(),
        }
    }

    fn insert_item_before(
        &mut self,
        this: H<SVGPointList>,
        item: H<DOMPoint>,
        index: u32,
    ) -> R<H<DOMPoint>> {
        self.change_points(this, item, |all, p| {
            all.insert((index as usize).min(all.len()), p);
            Ok(())
        })
    }

    fn replace_item(
        &mut self,
        this: H<SVGPointList>,
        item: H<DOMPoint>,
        index: u32,
    ) -> R<H<DOMPoint>> {
        self.change_points(this, item, |all, p| match all.get_mut(index as usize) {
            Some(slot) => {
                *slot = p;
                Ok(())
            }
            None => past(),
        })
    }

    fn remove_item(&mut self, this: H<SVGPointList>, index: u32) -> R<H<DOMPoint>> {
        let mut all = self.points_in(this)?;
        if index as usize >= all.len() {
            return past();
        }
        let p = all.remove(index as usize);
        self.put_points(this, &all)?;
        Ok(self.new_point(p))
    }

    fn append_item(&mut self, this: H<SVGPointList>, item: H<DOMPoint>) -> R<H<DOMPoint>> {
        self.change_points(this, item, |all, p| {
            all.push(p);
            Ok(())
        })
    }
}

impl host::SVGTransformListHost for Page {
    fn length(&mut self, this: H<SVGTransformList>) -> R<u32> {
        Ok(parts(&self.text_in(this)?).len() as u32)
    }

    fn number_of_items(&mut self, this: H<SVGTransformList>) -> R<u32> {
        host::SVGTransformListHost::length(self, this)
    }

    fn clear(&mut self, this: H<SVGTransformList>) -> R<()> {
        self.put_parts(this, &[])
    }

    fn initialize(
        &mut self,
        this: H<SVGTransformList>,
        item: H<SVGTransform>,
    ) -> R<H<SVGTransform>> {
        self.change_parts(this, item, |all, t| {
            *all = vec![t];
            Ok(0)
        })
    }

    fn get_item(&mut self, this: H<SVGTransformList>, index: u32) -> R<H<SVGTransform>> {
        let mut all = parts(&self.text_in(this)?);
        let i = index as usize;
        if i >= all.len() {
            return past();
        }
        let item = self.svg_new(Value::Transform(Text::alone(all.swap_remove(i)), 0));
        self.belongs(item, this, i)?;
        Ok(item)
    }

    fn insert_item_before(
        &mut self,
        this: H<SVGTransformList>,
        item: H<SVGTransform>,
        index: u32,
    ) -> R<H<SVGTransform>> {
        self.change_parts(this, item, |all, t| {
            let i = (index as usize).min(all.len());
            all.insert(i, t);
            Ok(i)
        })
    }

    fn replace_item(
        &mut self,
        this: H<SVGTransformList>,
        item: H<SVGTransform>,
        index: u32,
    ) -> R<H<SVGTransform>> {
        let i = index as usize;
        self.change_parts(this, item, |all, t| match all.get_mut(i) {
            Some(slot) => {
                *slot = t;
                Ok(i)
            }
            None => past(),
        })
    }

    fn remove_item(&mut self, this: H<SVGTransformList>, index: u32) -> R<H<SVGTransform>> {
        let mut all = parts(&self.text_in(this)?);
        if index as usize >= all.len() {
            return past();
        }
        let text = all.remove(index as usize);
        self.put_parts(this, &all)?;
        Ok(self.svg_new(Value::Transform(Text::alone(text), 0)))
    }

    fn append_item(
        &mut self,
        this: H<SVGTransformList>,
        item: H<SVGTransform>,
    ) -> R<H<SVGTransform>> {
        self.change_parts(this, item, |all, t| {
            all.push(t);
            Ok(all.len() - 1)
        })
    }

    fn create_svg_transform_from_matrix(
        &mut self,
        _: H<SVGTransformList>,
        matrix: H<DOMMatrixReadOnly>,
    ) -> R<H<SVGTransform>> {
        let m = self.matrix(matrix)?;
        Ok(self.new_transform(m))
    }

    fn consolidate(&mut self, this: H<SVGTransformList>) -> R<Option<H<SVGTransform>>> {
        let all = parts(&self.text_in(this)?);
        if all.is_empty() {
            return Ok(None);
        }
        let item = self.new_transform(transform(&all.join(" ")));
        host::SVGTransformListHost::initialize(self, this, item).map(Some)
    }
}

impl host::SVGTransformHost for Page {
    fn r#type(&mut self, this: H<SVGTransform>) -> R<u16> {
        Ok(kind(&self.transform_text(this)?))
    }

    fn matrix(&mut self, this: H<SVGTransform>) -> R<H<DOMMatrix>> {
        let m = transform(&self.transform_text(this)?);
        Ok(self.new_matrix(m))
    }

    fn angle(&mut self, this: H<SVGTransform>) -> R<f32> {
        let text = self.transform_text(this)?;
        let turns = matches!(kind(&text), 4..=6);
        let first = numbers(text.split_once('(').map_or("", |t| t.1));
        let angle = first.first().copied().filter(|_| turns);
        Ok(angle.unwrap_or(0.) as f32)
    }

    fn set_matrix(&mut self, this: H<SVGTransform>, matrix: H<DOMMatrixReadOnly>) -> R<()> {
        let m = Page::matrix(self, matrix)?;
        self.put_transform(this, as_matrix(&m))
    }

    fn set_translate(&mut self, this: H<SVGTransform>, x: f32, y: f32) -> R<()> {
        self.put_transform(this, format!("translate({x} {y})"))
    }

    fn set_scale(&mut self, this: H<SVGTransform>, x: f32, y: f32) -> R<()> {
        self.put_transform(this, format!("scale({x} {y})"))
    }

    fn set_rotate(&mut self, this: H<SVGTransform>, angle: f32, x: f32, y: f32) -> R<()> {
        self.put_transform(this, format!("rotate({angle} {x} {y})"))
    }

    fn set_skew_x(&mut self, this: H<SVGTransform>, angle: f32) -> R<()> {
        self.put_transform(this, format!("skewX({angle})"))
    }

    fn set_skew_y(&mut self, this: H<SVGTransform>, angle: f32) -> R<()> {
        self.put_transform(this, format!("skewY({angle})"))
    }
}

/// The attributes of an element that are read through one of the above.
macro_rules! attributes {
    ($($host:ident for $t:ident { $($f:ident: $as:ident = $name:literal),* $(,)? })*) => {
        $(impl host::$host for Page {
            $(fn $f(&mut self, this: H<host::$t>) -> R<H<host::$as>> {
                self.svg_of(this, $name)
            })*
        })*
    };
}

attributes! {
    SVGRectElementHost for SVGRectElement {
        x: SVGAnimatedLength = "x", y: SVGAnimatedLength = "y",
        width: SVGAnimatedLength = "width", height: SVGAnimatedLength = "height",
        rx: SVGAnimatedLength = "rx", ry: SVGAnimatedLength = "ry",
    }
    SVGCircleElementHost for SVGCircleElement {
        cx: SVGAnimatedLength = "cx", cy: SVGAnimatedLength = "cy", r: SVGAnimatedLength = "r",
    }
    SVGEllipseElementHost for SVGEllipseElement {
        cx: SVGAnimatedLength = "cx", cy: SVGAnimatedLength = "cy",
        rx: SVGAnimatedLength = "rx", ry: SVGAnimatedLength = "ry",
    }
    SVGLineElementHost for SVGLineElement {
        x1: SVGAnimatedLength = "x1", y1: SVGAnimatedLength = "y1",
        x2: SVGAnimatedLength = "x2", y2: SVGAnimatedLength = "y2",
    }
    SVGPolylineElementHost for SVGPolylineElement {
        points: SVGPointList = "points", animated_points: SVGPointList = "points",
    }
    SVGPolygonElementHost for SVGPolygonElement {
        points: SVGPointList = "points", animated_points: SVGPointList = "points",
    }
    SVGUseElementHost for SVGUseElement {
        x: SVGAnimatedLength = "x", y: SVGAnimatedLength = "y",
        width: SVGAnimatedLength = "width", height: SVGAnimatedLength = "height",
        href: SVGAnimatedString = "href",
    }
    SVGImageElementHost for SVGImageElement {
        x: SVGAnimatedLength = "x", y: SVGAnimatedLength = "y",
        width: SVGAnimatedLength = "width", height: SVGAnimatedLength = "height",
        href: SVGAnimatedString = "href",
    }
    SVGTextPathElementHost for SVGTextPathElement { href: SVGAnimatedString = "href" }
    SVGAElementHost for SVGAElement {
        target: SVGAnimatedString = "target", href: SVGAnimatedString = "href",
    }
    SVGForeignObjectElementHost for SVGForeignObjectElement {
        x: SVGAnimatedLength = "x", y: SVGAnimatedLength = "y",
        width: SVGAnimatedLength = "width", height: SVGAnimatedLength = "height",
    }
    SVGSymbolElementHost for SVGSymbolElement { view_box: SVGAnimatedRect = "viewBox" }
    SVGMaskElementHost for SVGMaskElement {
        x: SVGAnimatedLength = "x", y: SVGAnimatedLength = "y",
        width: SVGAnimatedLength = "width", height: SVGAnimatedLength = "height",
    }
    SVGPatternElementHost for SVGPatternElement {
        x: SVGAnimatedLength = "x", y: SVGAnimatedLength = "y",
        width: SVGAnimatedLength = "width", height: SVGAnimatedLength = "height",
        href: SVGAnimatedString = "href",
    }
    SVGGradientElementHost for SVGGradientElement { href: SVGAnimatedString = "href" }
    SVGLinearGradientElementHost for SVGLinearGradientElement {
        x1: SVGAnimatedLength = "x1", y1: SVGAnimatedLength = "y1",
        x2: SVGAnimatedLength = "x2", y2: SVGAnimatedLength = "y2",
    }
    SVGRadialGradientElementHost for SVGRadialGradientElement {
        cx: SVGAnimatedLength = "cx", cy: SVGAnimatedLength = "cy", r: SVGAnimatedLength = "r",
        fx: SVGAnimatedLength = "fx", fy: SVGAnimatedLength = "fy", fr: SVGAnimatedLength = "fr",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_have_a_unit_and_a_number() {
        assert_eq!(read_length(" 12.5px "), Some((5, 12.5)));
        assert_eq!(read_length("40%"), Some((2, 40.)));
        assert_eq!(read_length("1e2"), Some((1, 100.)));
        assert_eq!(read_length("auto"), None);
        assert_eq!(write_length(9, 3.), Some("3pt".to_owned()));
        assert_eq!(write_length(11, 3.), None);
        assert_eq!(write_length(0, 3.), None);
    }

    #[test]
    fn transforms_are_told_apart() {
        assert_eq!(
            parts("translate(1,2),rotate(45) , scale(2)"),
            ["translate(1,2)", "rotate(45)", "scale(2)"]
        );
        assert_eq!(parts("translate(1) nonsense"), Vec::<String>::new());
        assert_eq!(kind("rotate(1 2 3)"), 4);
        assert_eq!(kind("rotate(1 2)"), 0);
    }
}
