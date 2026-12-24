//! `img.decode()`: a promise of a picture that is there.

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::object::builtins::JsPromise;
use boa_engine::{Context, JsResult, JsValue};
use px_dom::NodeId;

use super::host::HTMLImageElement;
use super::{H, Page, boa};

/// Who waits for the picture of an element, and what the engine keeps for them: what to call
/// once it is there, and what if it will not come.
pub(crate) struct Awaited {
    of: NodeId,
    good: u64,
    bad: u64,
}

impl Awaited {
    pub fn of(&self) -> NodeId {
        self.of
    }

    pub fn held(&self, held: &mut dyn FnMut(u64)) {
        held(self.good);
        held(self.bad);
    }
}

pub(super) fn decode(
    ctx: &mut Context,
    page: &Rc<RefCell<Page>>,
    this: H<HTMLImageElement>,
) -> JsResult<JsValue> {
    let (promise, f) = JsPromise::new_pending(ctx);
    let (good, bad) = (
        boa::keep(ctx, &f.resolve.into())?,
        boa::keep(ctx, &f.reject.into())?,
    );
    let id = page.borrow().node(this);
    let of = id.map_err(|e| boa::host_error(ctx, e))?;
    let is_asked = {
        let mut p = page.borrow_mut();
        p.awaited.push(Awaited { of, good, bad });
        let asks = ["src", "srcset"].iter().any(|n| {
            let value = p.attribute_of(of, n);
            value.is_some_and(|v| !v.is_empty())
        });
        asks && p.outside.picture(of).is_none()
    };
    if !is_asked {
        settle(ctx, page, of)?;
    }
    Ok(promise.into())
}

/// Something became of the picture of an element.
pub(super) fn settle(ctx: &mut Context, page: &Rc<RefCell<Page>>, of: NodeId) -> JsResult<()> {
    let (all, is_here) = {
        let mut p = page.borrow_mut();
        if p.awaited.is_empty() {
            return Ok(());
        }
        let all = std::mem::take(&mut p.awaited);
        let (all, others): (Vec<_>, Vec<_>) = all.into_iter().partition(|a| a.of == of);
        p.awaited = others;
        (
            all,
            p.outside.picture(of).is_some_and(|size| size != (0, 0)),
        )
    };
    for a in all {
        let (f, said) = if is_here {
            (a.good, JsValue::undefined())
        } else {
            let why = boa::dom_exception(ctx, "EncodingError", "there is no picture");
            (a.bad, why.into_opaque(ctx)?)
        };
        if let Some(f) = boa::kept_value(ctx, f)?.as_object() {
            f.call(&JsValue::undefined(), &[said], ctx)?;
        }
    }
    Ok(())
}
