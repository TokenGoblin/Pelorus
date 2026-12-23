//! `@container` (CSS Conditional Rules 5): whether what it asks is so of the box around an
//! element.
//!
//! stylo has all of this but its Servo half does not read the rule. So the rules in one go
//! for elements with a state that is named after its condition ([`crate::lacking`]), and
//! here is what says whether an element has it. How large boxes are is what the last layout
//! came to; see [`crate::engine::StyleEngine::set_containers`].

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use app_units::Au;
use px_dom::NodeId;
use style::context::QuirksMode;
use style::device::Device;
use style::dom::TElement;
use style::parser::ParserContext;
use style::stylesheets::container_rule::ContainerCondition;
use style::stylesheets::{CssRuleType, Origin};
use style::stylist::Stylist;
use style::values::AtomIdent;
use style_traits::ParsingMode;

use crate::dom::StyleElement;

/// The content boxes of the elements that `@container` may ask about, in the page's own
/// pixels. The height only of those whose height it may ask about.
pub type Sizes = Arc<BTreeMap<NodeId, (Au, Option<Au>)>>;

/// What conditions come to that have been read, by the state that stands for each.
type Known = HashMap<AtomIdent, Rc<Vec<ContainerCondition>>>;

/// What it takes to answer.
pub(crate) struct Queries {
    /// It has no rules. A condition is read against a screen, which this one has.
    stylist: Stylist,
    known: RefCell<Known>,
}

impl core::fmt::Debug for Queries {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("Queries")
    }
}

impl Queries {
    pub fn new(device: Device, quirks: QuirksMode) -> Queries {
        Queries {
            stylist: Stylist::new(device, quirks),
            known: RefCell::default(),
        }
    }

    fn read(&self, state: &AtomIdent) -> Option<Rc<Vec<ContainerCondition>>> {
        if let Some(known) = self.known.borrow().get(state) {
            return Some(known.clone());
        }
        let prelude = crate::lacking::asked_by(state)?;
        let url = crate::script::nowhere();
        let context = ParserContext::new(
            Origin::Author,
            &url,
            Some(CssRuleType::Container),
            ParsingMode::DEFAULT,
            QuirksMode::NoQuirks,
            Default::default(),
            None,
            None,
            Default::default(),
        );
        let mut input = cssparser::ParserInput::new(&prelude);
        let mut input = cssparser::Parser::new(&mut input);
        let all = input.parse_entirely(|i| {
            i.parse_comma_separated(|i| ContainerCondition::parse(&context, i))
        });
        // One that cannot be read is never so.
        let all = Rc::new(all.unwrap_or_default());
        self.known.borrow_mut().insert(state.clone(), all.clone());
        Some(all)
    }

    /// Whether an element has this state of ours. No state of the page's is one.
    pub fn is_so(&self, element: StyleElement<'_>, state: &AtomIdent) -> bool {
        let Some(all) = self.read(state) else {
            return false;
        };
        let mut root = element;
        while let Some(up) = root.traversal_parent() {
            root = up;
        }
        if let Some(style) = root
            .borrow_data()
            .and_then(|d| d.styles.get_primary().cloned())
        {
            let size = style.get_font().clone_font_size().computed_size().px();
            self.stylist.device().set_root_font_size(size);
        }
        let mut unused = Default::default();
        all.iter().any(|c| {
            c.matches(&self.stylist, element, None, &mut unused)
                .to_bool(false)
        })
    }
}
