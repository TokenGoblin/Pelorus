//! `DOMPoint` and `DOMMatrix` (Geometry Interfaces 1): numbers that pages reckon with, read
//! from the `transform` of an element for the most part.

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::object::builtins::{JsFloat32Array, JsFloat64Array};
use boa_engine::{Context, JsNativeError, JsResult, JsString, JsValue};

use super::host::{self, DOMMatrix, DOMMatrixReadOnly, DOMPoint, DOMPointReadOnly, rt};
use super::things::Thing;
use super::{H, Page, R, boa, cast, from_key, key};

/// Four by four, a column after the other: `m11`, `m12` and so on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Matrix {
    pub m: [f64; 16],
    /// `is2D`: whether it was ever given anything that is not of the plane.
    pub flat: bool,
}

/// Where `a` to `f` are.
const FLAT: [usize; 6] = [0, 1, 4, 5, 12, 13];

impl Matrix {
    pub const IDENTITY: Matrix = Matrix {
        m: [
            1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
        ],
        flat: true,
    };

    pub fn flat(of: [f64; 6]) -> Matrix {
        let mut out = Matrix::IDENTITY;
        for (at, v) in FLAT.into_iter().zip(of) {
            out.set(at, v);
        }
        out
    }

    /// `a` to `f`.
    pub fn six(&self) -> [f64; 6] {
        FLAT.map(|i| self.at(i))
    }

    fn at(&self, i: usize) -> f64 {
        self.m.get(i).copied().unwrap_or(0.0)
    }

    fn set(&mut self, i: usize, v: f64) {
        if let Some(m) = self.m.get_mut(i) {
            *m = v;
        }
    }

    /// First `other` and then this.
    pub fn times(&self, other: &Matrix) -> Matrix {
        let m = std::array::from_fn(|i| {
            let (column, row) = (i / 4, i % 4);
            (0..4)
                .map(|k| self.at(k * 4 + row) * other.at(column * 4 + k))
                .sum()
        });
        Matrix {
            m,
            flat: self.flat && other.flat,
        }
    }

    fn moved(x: f64, y: f64, z: f64) -> Matrix {
        let mut out = Matrix::flat([1., 0., 0., 1., x, y]);
        out.set(14, z);
        out.flat = z == 0.0;
        out
    }

    fn scaled(x: f64, y: f64, z: f64) -> Matrix {
        let mut out = Matrix::flat([x, 0., 0., y, 0., 0.]);
        out.set(10, z);
        out.flat = z == 1.0;
        out
    }

    /// Turned about an axis, by degrees.
    fn turned(x: f64, y: f64, z: f64, degrees: f64) -> Matrix {
        let long = (x * x + y * y + z * z).sqrt();
        if long == 0.0 || !long.is_finite() {
            return Matrix::IDENTITY;
        }
        let (x, y, z) = (x / long, y / long, z / long);
        let (s, c) = degrees.to_radians().sin_cos();
        let t = 1.0 - c;
        let mut out = Matrix::IDENTITY;
        let nine = [
            (0, t * x * x + c),
            (1, t * x * y + s * z),
            (2, t * x * z - s * y),
            (4, t * x * y - s * z),
            (5, t * y * y + c),
            (6, t * y * z + s * x),
            (8, t * x * z + s * y),
            (9, t * y * z - s * x),
            (10, t * z * z + c),
        ];
        for (at, v) in nine {
            out.set(at, v);
        }
        out.flat = x == 0.0 && y == 0.0;
        out
    }

    fn skewed(x: f64, y: f64) -> Matrix {
        let tan = |degrees: f64| degrees.to_radians().tan();
        Matrix::flat([1., tan(y), tan(x), 1., 0., 0.])
    }

    /// The other way around; all its numbers are `NaN` where there is none.
    pub fn inverse(&self) -> Matrix {
        // Gauss-Jordan, with the largest number of a column first.
        let mut left = *self;
        let mut right = Matrix::IDENTITY;
        for i in 0..4 {
            let size = |m: &Matrix, row: usize| m.at(i * 4 + row).abs();
            let best = (i..4).fold(i, |b, r| {
                if size(&left, r) > size(&left, b) {
                    r
                } else {
                    b
                }
            });
            let by = left.at(i * 4 + best);
            if by == 0.0 || !by.is_finite() {
                return Matrix {
                    m: [f64::NAN; 16],
                    flat: false,
                };
            }
            for m in [&mut left, &mut right] {
                for column in 0..4 {
                    m.m.swap(column * 4 + i, column * 4 + best);
                    m.set(column * 4 + i, m.at(column * 4 + i) / by);
                }
            }
            for row in (0..4).filter(|r| *r != i) {
                let by = left.at(i * 4 + row);
                for m in [&mut left, &mut right] {
                    for column in 0..4 {
                        let v = m.at(column * 4 + row) - by * m.at(column * 4 + i);
                        m.set(column * 4 + row, v);
                    }
                }
            }
        }
        right.flat = self.flat;
        right
    }

    fn apply(&self, p: [f64; 4]) -> [f64; 4] {
        std::array::from_fn(|row| {
            let parts = p.iter().enumerate();
            parts.map(|(k, v)| self.at(k * 4 + row) * v).sum()
        })
    }

    /// The CSS that says it.
    fn css(&self) -> Option<String> {
        if self.m.iter().any(|v| !v.is_finite()) {
            return None;
        }
        let list = |all: &[f64]| {
            let all: Vec<String> = all.iter().map(|v| (v + 0.0).to_string()).collect();
            all.join(", ")
        };
        Some(if self.flat {
            format!("matrix({})", list(&self.six()))
        } else {
            format!("matrix3d({})", list(&self.m))
        })
    }

    /// Of a `transform`, whose lengths are px (`setMatrixValue`). `None` when it is none.
    pub fn read(text: &str) -> Option<Matrix> {
        let mut rest = text.trim();
        let mut out = Matrix::IDENTITY;
        if rest.is_empty() || rest.eq_ignore_ascii_case("none") {
            return Some(out);
        }
        while !rest.is_empty() {
            let (name, more) = rest.split_once('(')?;
            let (inside, more) = more.split_once(')')?;
            let mut all = Vec::new();
            for word in inside.split(',') {
                all.push(quantity(word.trim())?);
            }
            out = out.times(&function(&name.trim().to_ascii_lowercase(), &all)?);
            rest = more.trim_start();
        }
        Some(out)
    }
}

/// A number, and the unit after it: degrees for an angle.
fn quantity(word: &str) -> Option<(f64, &'static str)> {
    const UNITS: [(&str, &str, f64); 6] = [
        ("px", "px", 1.0),
        ("deg", "deg", 1.0),
        ("grad", "deg", 0.9),
        ("rad", "deg", 180.0 / std::f64::consts::PI),
        ("turn", "deg", 360.0),
        ("", "", 1.0),
    ];
    let word = word.to_ascii_lowercase();
    UNITS.into_iter().find_map(|(end, unit, by)| {
        let n: f64 = word.strip_suffix(end)?.trim().parse().ok()?;
        n.is_finite().then_some((n * by, unit))
    })
}

fn function(name: &str, all: &[(f64, &'static str)]) -> Option<Matrix> {
    let unit = |of: &str| {
        all.iter()
            .all(|(n, u)| *u == of || *n == 0.0 && u.is_empty())
    };
    let (plain, lengths, angles) = (all.iter().all(|a| a.1.is_empty()), unit("px"), unit("deg"));
    let n: Vec<f64> = all.iter().map(|a| a.0).collect();
    Some(match (name, n.as_slice()) {
        ("matrix", n) if plain => Matrix::flat(n.try_into().ok()?),
        ("matrix3d", n) if plain => Matrix {
            m: n.try_into().ok()?,
            flat: false,
        },
        ("translate", [x]) | ("translatex", [x]) if lengths => Matrix::moved(*x, 0., 0.),
        ("translate", [x, y]) if lengths => Matrix::moved(*x, *y, 0.),
        ("translatey", [y]) if lengths => Matrix::moved(0., *y, 0.),
        ("translatez", [z]) if lengths => solid(Matrix::moved(0., 0., *z)),
        ("translate3d", [x, y, z]) if lengths => solid(Matrix::moved(*x, *y, *z)),
        ("scale", [s]) if plain => Matrix::scaled(*s, *s, 1.),
        ("scale", [x, y]) if plain => Matrix::scaled(*x, *y, 1.),
        ("scalex", [x]) if plain => Matrix::scaled(*x, 1., 1.),
        ("scaley", [y]) if plain => Matrix::scaled(1., *y, 1.),
        ("scalez", [z]) if plain => solid(Matrix::scaled(1., 1., *z)),
        ("scale3d", [x, y, z]) if plain => solid(Matrix::scaled(*x, *y, *z)),
        ("rotate", [a]) if angles => Matrix::turned(0., 0., 1., *a),
        ("rotatez", [a]) if angles => solid(Matrix::turned(0., 0., 1., *a)),
        ("rotatex", [a]) if angles => solid(Matrix::turned(1., 0., 0., *a)),
        ("rotatey", [a]) if angles => solid(Matrix::turned(0., 1., 0., *a)),
        ("skew", [x]) | ("skewx", [x]) if angles => Matrix::skewed(*x, 0.),
        ("skew", [x, y]) if angles => Matrix::skewed(*x, *y),
        ("skewy", [y]) if angles => Matrix::skewed(0., *y),
        _ => return None,
    })
}

/// One of the functions that are not of the plane, whatever they are given.
fn solid(m: Matrix) -> Matrix {
    Matrix { flat: false, ..m }
}

fn wrong<T>(why: &'static str) -> JsResult<T> {
    Err(JsNativeError::typ().with_message(why).into())
}

/// The names of the members, in the order of [`Matrix::m`].
const NAMES: [&str; 16] = [
    "m11", "m12", "m13", "m14", "m21", "m22", "m23", "m24", "m31", "m32", "m33", "m34", "m41",
    "m42", "m43", "m44",
];
const SHORT: [&str; 6] = ["a", "b", "c", "d", "e", "f"];

/// The matrix that an object says it is (`DOMMatrixInit`): one of ours, or anything that
/// has its members.
pub(super) fn matrix_of(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    v: &JsValue,
) -> JsResult<Matrix> {
    if v.is_null_or_undefined() {
        return Ok(Matrix::IDENTITY);
    }
    if let Some(at) = boa::handle_of::<Page>(ctx, v, "DOMMatrixReadOnly")?
        && let Some(Thing::Matrix(m)) = page.borrow().things.get(at)
    {
        return Ok(**m);
    }
    let Some(o) = v.as_object() else {
        return wrong("that is no matrix");
    };
    let mut out = Matrix::IDENTITY;
    let mut had = Vec::new();
    let number = |name: &str, ctx: &mut Context| -> JsResult<Option<f64>> {
        let v = o.get(JsString::from(name), ctx)?;
        if v.is_undefined() {
            return Ok(None);
        }
        v.to_number(ctx).map(Some)
    };
    for (name, at) in SHORT.into_iter().zip(FLAT) {
        if let Some(n) = number(name, ctx)? {
            out.set(at, n);
            had.extend([at]);
        }
    }
    let same = |a: f64, b: f64| a == b || a.is_nan() && b.is_nan();
    for (at, name) in NAMES.into_iter().enumerate() {
        let Some(n) = number(name, ctx)? else {
            continue;
        };
        if had.contains(&at) && !same(out.at(at), n) {
            return wrong("the matrix has one number twice, and they differ");
        }
        out.set(at, n);
        if !FLAT.contains(&at) && !same(n, Matrix::IDENTITY.at(at)) {
            out.flat = false;
        }
    }
    let says = o.get(JsString::from("is2D"), ctx)?;
    if !says.is_undefined() {
        let flat = says.to_boolean();
        if flat && !out.flat {
            return wrong("the matrix is not of the plane, and says it is");
        }
        out.flat = flat;
    }
    Ok(out)
}

/// What `new DOMMatrix()` is given: nothing, a transform, or its numbers.
fn given(ctx: &mut Context, page: &Rc<RefCell<Page>>, init: &JsValue) -> JsResult<Matrix> {
    if init.is_undefined() {
        return Ok(Matrix::IDENTITY);
    }
    if init.is_object() {
        if boa::handle_of::<Page>(ctx, init, "DOMMatrixReadOnly")?.is_some() {
            return matrix_of(ctx, page, init);
        }
        let mut all = Vec::new();
        for v in boa::iterate(ctx, init)? {
            all.push(v.to_number(ctx)?);
        }
        if let Ok(six) = <[f64; 6]>::try_from(all.as_slice()) {
            return Ok(Matrix::flat(six));
        }
        return match all.try_into() {
            Ok(m) => Ok(Matrix { m, flat: false }),
            Err(_) => wrong("a matrix has 6 numbers, or 16"),
        };
    }
    let text = init.to_string(ctx)?.to_std_string_lossy();
    match Matrix::read(&text) {
        Some(m) => Ok(m),
        None => Err(boa::dom_exception(
            ctx,
            "SyntaxError",
            "that is no transform",
        )),
    }
}

fn point_of(ctx: &mut Context, v: &JsValue) -> JsResult<[f64; 4]> {
    let mut out = [0., 0., 0., 1.];
    let Some(o) = v.as_object() else {
        return Ok(out);
    };
    for (slot, name) in out.iter_mut().zip(["x", "y", "z", "w"]) {
        let v = o.get(JsString::from(name), ctx)?;
        if !v.is_undefined() {
            *slot = v.to_number(ctx)?;
        }
    }
    Ok(out)
}

impl Page {
    pub(super) fn new_matrix<T>(&mut self, m: Matrix) -> H<T> {
        from_key(self.things.add(Thing::Matrix(Box::new(m))))
    }

    pub(super) fn matrix<T>(&self, this: H<T>) -> R<Matrix> {
        match self.things.get(key(this)) {
            Some(Thing::Matrix(m)) => Ok(**m),
            _ => Err(rt::HostError::Stale),
        }
    }

    fn put_matrix<T, U>(&mut self, this: H<T>, m: Matrix) -> R<H<U>> {
        match self.things.get_mut(key(this)) {
            Some(Thing::Matrix(was)) => **was = m,
            _ => return Err(rt::HostError::Stale),
        }
        Ok(cast(this))
    }

    fn set_number<T>(&mut self, this: H<T>, at: usize, v: f64) -> R<()> {
        let mut m = self.matrix(this)?;
        m.set(at, v);
        m.flat &= FLAT.contains(&at) || v == Matrix::IDENTITY.at(at);
        self.put_matrix::<T, T>(this, m).map(|_| ())
    }

    fn point_at<T>(&self, this: H<T>, at: usize) -> R<f64> {
        match self.things.get(key(this)) {
            Some(Thing::Point(p)) => Ok(p.get(at).copied().unwrap_or(0.0)),
            _ => Err(rt::HostError::Stale),
        }
    }

    fn set_point<T>(&mut self, this: H<T>, at: usize, v: f64) -> R<()> {
        match self.things.get_mut(key(this)) {
            Some(Thing::Point(p)) => {
                if let Some(o) = p.get_mut(at) {
                    *o = v;
                }
                Ok(())
            }
            _ => Err(rt::HostError::Stale),
        }
    }
}

fn wrap_matrix(ctx: &mut Context, page: &Rc<RefCell<Page>>, m: Matrix) -> JsResult<JsValue> {
    let at = page.borrow_mut().new_matrix::<DOMMatrix>(m);
    boa::wrap::<Page, DOMMatrix>(ctx, "DOMMatrix", at)
}

fn own(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<DOMMatrixReadOnly>,
) -> JsResult<Matrix> {
    let m = page.borrow().matrix(this);
    m.map_err(|e| boa::host_error(ctx, e))
}

pub(super) fn new_matrix<T>(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    init: &JsValue,
) -> JsResult<H<T>> {
    let m = given(ctx, page, init)?;
    Ok(page.borrow_mut().new_matrix(m))
}

/// `fromRect`, for one that can be changed or one that cannot.
pub(super) fn from_rect(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    other: &JsValue,
    interface: &'static str,
) -> JsResult<JsValue> {
    let mut all = [0.0; 4];
    if let Some(o) = other.as_object() {
        for (slot, name) in all.iter_mut().zip(["x", "y", "width", "height"]) {
            let v = o.get(JsString::from(name), ctx)?;
            if !v.is_undefined() {
                *slot = v.to_number(ctx)?;
            }
        }
    }
    let at = page.borrow_mut().things.add(Thing::Rect(all));
    boa::wrap::<Page, super::host::DOMRectReadOnly>(ctx, interface, from_key(at))
}

/// `fromFloat32Array` and `fromFloat64Array`.
pub(super) fn from_numbers(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    numbers: &JsValue,
    fixed: bool,
) -> JsResult<JsValue> {
    if !numbers
        .as_object()
        .is_some_and(|o| boa_engine::object::builtins::JsTypedArray::from_object(o).is_ok())
    {
        return wrong("those are no numbers");
    }
    let m = given(ctx, page, numbers)?;
    if fixed {
        let at = page.borrow_mut().new_matrix::<DOMMatrixReadOnly>(m);
        return boa::wrap::<Page, DOMMatrixReadOnly>(ctx, "DOMMatrixReadOnly", at);
    }
    wrap_matrix(ctx, page, m)
}

/// `fromMatrix`, for one that can be changed or one that cannot.
pub(super) fn from_matrix(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    other: &JsValue,
    fixed: bool,
) -> JsResult<JsValue> {
    let m = matrix_of(ctx, page, other)?;
    if !fixed {
        return wrap_matrix(ctx, page, m);
    }
    let at = page.borrow_mut().new_matrix::<DOMMatrixReadOnly>(m);
    boa::wrap::<Page, DOMMatrixReadOnly>(ctx, "DOMMatrixReadOnly", at)
}

pub(super) fn multiply(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<DOMMatrixReadOnly>,
    other: &JsValue,
) -> JsResult<JsValue> {
    let (m, other) = (own(ctx, page, this)?, matrix_of(ctx, page, other)?);
    wrap_matrix(ctx, page, m.times(&other))
}

/// `multiplySelf`, and `preMultiplySelf` where the other one comes `first`.
pub(super) fn multiply_self(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<DOMMatrix>,
    other: &JsValue,
    first: bool,
) -> JsResult<JsValue> {
    let (m, other) = (own(ctx, page, cast(this))?, matrix_of(ctx, page, other)?);
    let new = if first {
        other.times(&m)
    } else {
        m.times(&other)
    };
    let put = page.borrow_mut().put_matrix(this, new);
    let this: H<DOMMatrix> = put.map_err(|e| boa::host_error(ctx, e))?;
    boa::wrap::<Page, DOMMatrix>(ctx, "DOMMatrix", this)
}

pub(super) fn transform_point(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<DOMMatrixReadOnly>,
    point: &JsValue,
) -> JsResult<JsValue> {
    let (m, p) = (own(ctx, page, this)?, point_of(ctx, point)?);
    wrap_point(ctx, page, m.apply(p))
}

fn wrap_point(ctx: &mut Context, page: &Rc<RefCell<Page>>, p: [f64; 4]) -> JsResult<JsValue> {
    let at = from_key(page.borrow_mut().things.add(Thing::Point(p)));
    boa::wrap::<Page, DOMPoint>(ctx, "DOMPoint", at)
}

/// `fromPoint`, for one that can be changed or one that cannot.
pub(super) fn from_point(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    other: &JsValue,
    fixed: bool,
) -> JsResult<JsValue> {
    let p = point_of(ctx, other)?;
    if !fixed {
        return wrap_point(ctx, page, p);
    }
    let at = from_key(page.borrow_mut().things.add(Thing::Point(p)));
    boa::wrap::<Page, DOMPointReadOnly>(ctx, "DOMPointReadOnly", at)
}

pub(super) fn point_through(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<DOMPointReadOnly>,
    matrix: &JsValue,
) -> JsResult<JsValue> {
    let m = matrix_of(ctx, page, matrix)?;
    let p = match page.borrow().things.get(key(this)) {
        Some(Thing::Point(p)) => *p,
        _ => [0., 0., 0., 1.],
    };
    wrap_point(ctx, page, m.apply(p))
}

/// Its numbers as an array of floats, small ones or large ones.
pub(super) fn numbers(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<DOMMatrixReadOnly>,
    small: bool,
) -> JsResult<JsValue> {
    let m = own(ctx, page, this)?;
    if small {
        let all = m.m.map(|v| v as f32);
        return Ok(JsFloat32Array::from_iter(all, ctx)?.into());
    }
    Ok(JsFloat64Array::from_iter(m.m, ctx)?.into())
}

macro_rules! numbers {
    ($($get:ident $set:ident $at:expr;)*) => {
        impl host::DOMMatrixReadOnlyHost for Page {
            $(fn $get(&mut self, this: H<DOMMatrixReadOnly>) -> R<f64> {
                self.matrix(this).map(|m| m.at($at))
            })*

            fn is2_d(&mut self, this: H<DOMMatrixReadOnly>) -> R<bool> {
                self.matrix(this).map(|m| m.flat)
            }

            fn is_identity(&mut self, this: H<DOMMatrixReadOnly>) -> R<bool> {
                self.matrix(this).map(|m| m.m == Matrix::IDENTITY.m)
            }

            fn translate(
                &mut self,
                this: H<DOMMatrixReadOnly>,
                x: f64,
                y: f64,
                z: f64,
            ) -> R<H<DOMMatrix>> {
                self.then(this, &Matrix::moved(x, y, z))
            }

            fn scale(
                &mut self,
                this: H<DOMMatrixReadOnly>,
                x: f64,
                y: Option<f64>,
                z: f64,
                from_x: f64,
                from_y: f64,
                from_z: f64,
            ) -> R<H<DOMMatrix>> {
                self.then(this, &around(x, y, z, (from_x, from_y, from_z)))
            }

            fn scale_non_uniform(
                &mut self,
                this: H<DOMMatrixReadOnly>,
                x: f64,
                y: f64,
            ) -> R<H<DOMMatrix>> {
                self.then(this, &Matrix::scaled(x, y, 1.))
            }

            fn scale3d(
                &mut self,
                this: H<DOMMatrixReadOnly>,
                by: f64,
                x: f64,
                y: f64,
                z: f64,
            ) -> R<H<DOMMatrix>> {
                self.then(this, &around(by, Some(by), by, (x, y, z)))
            }

            fn rotate(
                &mut self,
                this: H<DOMMatrixReadOnly>,
                x: f64,
                y: Option<f64>,
                z: Option<f64>,
            ) -> R<H<DOMMatrix>> {
                self.then(this, &three(x, y, z))
            }

            fn rotate_from_vector(
                &mut self,
                this: H<DOMMatrixReadOnly>,
                x: f64,
                y: f64,
            ) -> R<H<DOMMatrix>> {
                self.then(this, &toward(x, y))
            }

            fn rotate_axis_angle(
                &mut self,
                this: H<DOMMatrixReadOnly>,
                x: f64,
                y: f64,
                z: f64,
                angle: f64,
            ) -> R<H<DOMMatrix>> {
                self.then(this, &Matrix::turned(x, y, z, angle))
            }

            fn skew_x(&mut self, this: H<DOMMatrixReadOnly>, x: f64) -> R<H<DOMMatrix>> {
                self.then(this, &Matrix::skewed(x, 0.))
            }

            fn skew_y(&mut self, this: H<DOMMatrixReadOnly>, y: f64) -> R<H<DOMMatrix>> {
                self.then(this, &Matrix::skewed(0., y))
            }

            fn flip_x(&mut self, this: H<DOMMatrixReadOnly>) -> R<H<DOMMatrix>> {
                self.then(this, &Matrix::scaled(-1., 1., 1.))
            }

            fn flip_y(&mut self, this: H<DOMMatrixReadOnly>) -> R<H<DOMMatrix>> {
                self.then(this, &Matrix::scaled(1., -1., 1.))
            }

            fn inverse(&mut self, this: H<DOMMatrixReadOnly>) -> R<H<DOMMatrix>> {
                let m = self.matrix(this)?.inverse();
                Ok(self.new_matrix(m))
            }

            fn to_string(&mut self, this: H<DOMMatrixReadOnly>) -> R<String> {
                let css = self.matrix(this)?.css();
                css.map_or_else(
                    || super::dom("InvalidStateError", "it has a number that is none"),
                    Ok,
                )
            }
        }

        impl host::DOMMatrixHost for Page {
            $(fn $get(&mut self, this: H<DOMMatrix>) -> R<f64> {
                self.matrix(this).map(|m| m.at($at))
            }

            fn $set(&mut self, this: H<DOMMatrix>, value: f64) -> R<()> {
                self.set_number(this, $at, value)
            })*

            fn translate_self(
                &mut self,
                this: H<DOMMatrix>,
                x: f64,
                y: f64,
                z: f64,
            ) -> R<H<DOMMatrix>> {
                self.after(this, &Matrix::moved(x, y, z))
            }

            fn scale_self(
                &mut self,
                this: H<DOMMatrix>,
                x: f64,
                y: Option<f64>,
                z: f64,
                from_x: f64,
                from_y: f64,
                from_z: f64,
            ) -> R<H<DOMMatrix>> {
                self.after(this, &around(x, y, z, (from_x, from_y, from_z)))
            }

            fn scale3d_self(
                &mut self,
                this: H<DOMMatrix>,
                by: f64,
                x: f64,
                y: f64,
                z: f64,
            ) -> R<H<DOMMatrix>> {
                self.after(this, &around(by, Some(by), by, (x, y, z)))
            }

            fn rotate_self(
                &mut self,
                this: H<DOMMatrix>,
                x: f64,
                y: Option<f64>,
                z: Option<f64>,
            ) -> R<H<DOMMatrix>> {
                self.after(this, &three(x, y, z))
            }

            fn rotate_from_vector_self(
                &mut self,
                this: H<DOMMatrix>,
                x: f64,
                y: f64,
            ) -> R<H<DOMMatrix>> {
                self.after(this, &toward(x, y))
            }

            fn rotate_axis_angle_self(
                &mut self,
                this: H<DOMMatrix>,
                x: f64,
                y: f64,
                z: f64,
                angle: f64,
            ) -> R<H<DOMMatrix>> {
                self.after(this, &Matrix::turned(x, y, z, angle))
            }

            fn skew_x_self(&mut self, this: H<DOMMatrix>, x: f64) -> R<H<DOMMatrix>> {
                self.after(this, &Matrix::skewed(x, 0.))
            }

            fn skew_y_self(&mut self, this: H<DOMMatrix>, y: f64) -> R<H<DOMMatrix>> {
                self.after(this, &Matrix::skewed(0., y))
            }

            fn invert_self(&mut self, this: H<DOMMatrix>) -> R<H<DOMMatrix>> {
                let m = self.matrix(this)?.inverse();
                self.put_matrix(this, m)
            }

            fn set_matrix_value(&mut self, this: H<DOMMatrix>, text: String) -> R<H<DOMMatrix>> {
                match Matrix::read(&text) {
                    Some(m) => self.put_matrix(this, m),
                    None => super::dom("SyntaxError", "that is no transform"),
                }
            }
        }
    };
}

numbers! {
    a set_a 0; b set_b 1; c set_c 4; d set_d 5; e set_e 12; f set_f 13;
    m11 set_m11 0; m12 set_m12 1; m13 set_m13 2; m14 set_m14 3;
    m21 set_m21 4; m22 set_m22 5; m23 set_m23 6; m24 set_m24 7;
    m31 set_m31 8; m32 set_m32 9; m33 set_m33 10; m34 set_m34 11;
    m41 set_m41 12; m42 set_m42 13; m43 set_m43 14; m44 set_m44 15;
}

/// Scaled, from a point that stays where it is.
fn around(x: f64, y: Option<f64>, z: f64, (a, b, c): (f64, f64, f64)) -> Matrix {
    let there = Matrix::moved(a, b, c);
    let scaled = Matrix::scaled(x, y.unwrap_or(x), z);
    there.times(&scaled).times(&Matrix::moved(-a, -b, -c))
}

/// Turned about each of the axes; one angle alone is of the plane.
fn three(x: f64, y: Option<f64>, z: Option<f64>) -> Matrix {
    let (x, y, z) = match (y, z) {
        (None, None) => (0., 0., x),
        (y, z) => (x, y.unwrap_or(0.), z.unwrap_or(0.)),
    };
    let about = Matrix::turned;
    let out = about(0., 0., 1., z).times(&about(0., 1., 0., y));
    let mut out = out.times(&about(1., 0., 0., x));
    out.flat = x == 0. && y == 0.;
    out
}

fn toward(x: f64, y: f64) -> Matrix {
    Matrix::turned(0., 0., 1., y.atan2(x).to_degrees())
}

impl Page {
    fn then(&mut self, this: H<DOMMatrixReadOnly>, other: &Matrix) -> R<H<DOMMatrix>> {
        let m = self.matrix(this)?.times(other);
        Ok(self.new_matrix(m))
    }

    fn after(&mut self, this: H<DOMMatrix>, other: &Matrix) -> R<H<DOMMatrix>> {
        let m = self.matrix(this)?.times(other);
        self.put_matrix(this, m)
    }
}

macro_rules! points {
    ($($get:ident $set:ident $at:expr;)*) => {
        impl host::DOMPointReadOnlyHost for Page {
            fn construct(&mut self, x: f64, y: f64, z: f64, w: f64) -> R<H<DOMPointReadOnly>> {
                Ok(from_key(self.things.add(Thing::Point([x, y, z, w]))))
            }

            $(fn $get(&mut self, this: H<DOMPointReadOnly>) -> R<f64> {
                self.point_at(this, $at)
            })*
        }

        impl host::DOMPointHost for Page {
            fn construct(&mut self, x: f64, y: f64, z: f64, w: f64) -> R<H<DOMPoint>> {
                Ok(from_key(self.things.add(Thing::Point([x, y, z, w]))))
            }

            $(fn $get(&mut self, this: H<DOMPoint>) -> R<f64> {
                self.point_at(this, $at)
            }

            fn $set(&mut self, this: H<DOMPoint>, value: f64) -> R<()> {
                self.set_point(this, $at, value)
            })*
        }
    };
}

points! { x set_x 0; y set_y 1; z set_z 2; w set_w 3; }

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn transforms_are_read_and_written() {
        let read = |t: &str| Matrix::read(t).map(|m| m.css().unwrap());
        assert_eq!(read("none").unwrap(), "matrix(1, 0, 0, 1, 0, 0)");
        assert_eq!(
            read("matrix(1, 0, 0, 1, -320, 0)").unwrap(),
            "matrix(1, 0, 0, 1, -320, 0)"
        );
        assert_eq!(
            read("translate(10px, 20px) scale(2)").unwrap(),
            "matrix(2, 0, 0, 2, 10, 20)"
        );
        assert_eq!(
            read("translate3d(4px, 0, 0)").unwrap(),
            "matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 4, 0, 0, 1)"
        );
        for bad in [
            "translate(10%)",
            "matrix(1, 2)",
            "wobble(3)",
            "scale(2",
            "rotate(3px)",
        ] {
            assert!(read(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn there_and_back_is_nowhere() {
        let m = Matrix::read("translate(10px, 20px) rotate(30deg) scale(2, 3) skewX(10deg)");
        let m = m.unwrap();
        let back = m.times(&m.inverse());
        for (a, b) in back.m.iter().zip(Matrix::IDENTITY.m) {
            assert!((a - b).abs() < 1e-12);
        }
        assert!(back.flat);
        assert!(Matrix::scaled(0., 1., 1.).inverse().m[0].is_nan());
        let quarter = Matrix::turned(0., 0., 1., 90.).apply([1., 0., 0., 1.]);
        assert!((quarter[1] - 1.).abs() < 1e-12 && quarter[0].abs() < 1e-12);
    }
}
