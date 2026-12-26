//! What script asks about style (CSSOM): the declarations in a `style` attribute, the
//! computed value of a property, and whether a media query matches.
//!
//! Text goes in and text comes out. Script changes `element.style` by changing the
//! attribute, so there is no second copy of it to keep in step.

use px_dom::{Arena, NodeId};
use style::context::QuirksMode;
use style::parser::ParserContext;
use style::properties::{
    ComputedValues, Importance, NonCustomPropertyId, PropertyDeclarationBlock,
    PropertyDeclarationId, PropertyId, ShorthandId, SourcePropertyDeclaration, declaration_block,
};
use style::servo_arc::Arc;
use style::stylesheets::supports_rule::parse_condition_or_declaration;
use style::stylesheets::{CssRuleType, Origin, UrlExtraData};
use style_traits::ParsingMode;

use crate::engine::StyleEngine;
use crate::lacking;
use crate::view::StyleRoot;

/// What references are relative to where nothing is: they stay as they are written.
pub(crate) fn nowhere() -> UrlExtraData {
    UrlExtraData(Arc::new(
        url::Url::parse("about:blank").expect("a valid literal"),
    ))
}

/// The declarations in the text of a `style` attribute, and whether they are other ones than
/// were read.
pub struct Declarations(PropertyDeclarationBlock, bool);

/// A property by its name in CSS, if this engine has it.
fn property(name: &str) -> Option<PropertyId> {
    PropertyId::parse_enabled_for_all_content(&lacking::name_of(name)).ok()
}

/// Every property, in the order of their names. A shorthand is one too.
#[must_use]
pub fn properties() -> Vec<String> {
    crate::engine::enable_the_css_this_engine_claims_to_support();
    let mut all: Vec<String> = NonCustomPropertyId::iter()
        .filter(|p| p.to_property_id().enabled_for_all_content())
        .map(|p| p.name().to_string())
        .filter(|name| !lacking::is_not_done(name))
        .chain(lacking::names().map(str::to_owned))
        .chain(lacking::other_names().map(str::to_owned))
        .collect();
    all.sort_unstable();
    all.dedup();
    all
}

impl Declarations {
    /// Read them. What is no declaration is not among them.
    #[must_use]
    pub fn parse(text: &str) -> Declarations {
        crate::engine::enable_the_css_this_engine_claims_to_support();
        let all = declaration_block::parse_style_attribute(
            &lacking::readable(text),
            &nowhere(),
            None,
            style::context::QuirksMode::NoQuirks,
            CssRuleType::Style,
        );
        Declarations(all, false)
    }

    /// Whether something has been set to another value, or taken out.
    #[must_use]
    pub fn have_changed(&self) -> bool {
        self.1
    }

    /// As text, shorthands put together again (CSSOM, "serialize a CSS declaration block").
    #[must_use]
    pub fn text(&self) -> String {
        let mut out = String::new();
        // Writing to a string does not fail.
        let _ = self.0.to_css(&mut out);
        lacking::written(out)
    }

    /// The names of the properties they set, longhands only.
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        let all = self.0.declarations().iter();
        all.map(|d| d.id().name().into_owned())
            .filter(|n| !lacking::is_second(n))
            .map(lacking::written)
            .collect()
    }

    /// The value of a property, and whether it is important. Empty when they do not set it.
    #[must_use]
    pub fn get(&self, name: &str) -> (String, bool) {
        if let Some(of) = lacking::said_by(name) {
            let all: Vec<(String, bool)> = of.into_iter().map(|n| self.get(n)).collect();
            let important = all.iter().all(|v| v.1);
            if !important && all.iter().any(|v| v.1) {
                return (String::new(), false);
            }
            let values: Vec<String> = all.into_iter().map(|v| v.0).collect();
            return (lacking::together(name, &values, false), important);
        }
        let mut out = String::new();
        let Some(id) = property(name) else {
            return (out, false);
        };
        let _ = self.0.property_value_to_css(&id, &mut out);
        if let Some(id) = lacking::names_filter(&out).and_then(|n| property(&n)) {
            out.clear();
            let _ = self.0.property_value_to_css(&id, &mut out);
        }
        if out == "auto"
            && let Some(id) = lacking::second_of(name).and_then(|n| property(&n))
            && self.0.first_declaration_to_remove(&id).is_some()
        {
            out.clear();
            let _ = self.0.property_value_to_css(&id, &mut out);
        }
        (
            lacking::written(out),
            self.0.property_priority(&id).important(),
        )
    }

    /// Set a property. Returns whether there is such a one and it can have this value.
    pub fn set(&mut self, name: &str, value: &str, important: bool) -> bool {
        let text = format!("{name}:{value}");
        let text = lacking::readable(&text);
        // One may stand for several here (`text-wrap`).
        if text.contains(';') && !value.contains(';') {
            let mut all = text.split(';').filter_map(|one| one.split_once(':'));
            return all.all(|(name, value)| self.set_one(name, value, important));
        }
        text.split_once(':')
            .is_some_and(|(name, value)| self.set_one(name, value, important))
    }

    fn set_one(&mut self, name: &str, value: &str, important: bool) -> bool {
        let Some(id) = property(name) else {
            return false;
        };
        let mut new = SourcePropertyDeclaration::default();
        let read = declaration_block::parse_one_declaration_into(
            &mut new,
            id,
            value,
            Origin::Author,
            &nowhere(),
            None,
            ParsingMode::DEFAULT,
            style::context::QuirksMode::NoQuirks,
            CssRuleType::Style,
        );
        if read.is_err() {
            return false;
        }
        let how = if important {
            Importance::Important
        } else {
            Importance::Normal
        };
        // Two addresses that are not known to lead anywhere are the same to stylo.
        let small = value.to_ascii_lowercase();
        if small.contains("url(") || small.contains("image-set(") {
            let drain = new.drain();
            for d in drain.all_shorthand.declarations().chain(drain.declarations) {
                let id = match d.id() {
                    PropertyDeclarationId::Longhand(l) => PropertyId::NonCustom(l.into()),
                    PropertyDeclarationId::Custom(name) => PropertyId::Custom(name.clone()),
                };
                if let Some(first) = self.0.first_declaration_to_remove(&id) {
                    self.0.remove_property(&id, first);
                }
                self.0.push(d, how);
            }
            self.1 = true;
            return true;
        }
        let mut updates = Default::default();
        if self.0.prepare_for_update(&new, how, &mut updates) {
            self.0.update(new.drain(), how, &mut updates);
            self.1 = true;
        }
        true
    }

    /// Take a property out.
    pub fn remove(&mut self, name: &str) {
        for one in lacking::said_by(name).unwrap_or_default() {
            self.remove(one);
        }
        if let Some(second) = lacking::second_of(name) {
            self.remove(&second);
        }
        if let Some(id) = property(name)
            && let Some(first) = self.0.first_declaration_to_remove(&id)
        {
            self.0.remove_property(&id, first);
            self.1 = true;
        }
    }
}

/// A border, or one side of it, as other browsers say it: always all three, and what is not
/// the same all around not at all. Scripts read the first number of it.
fn line(style: &ComputedValues, id: ShorthandId) -> Option<String> {
    use ShorthandId as S;
    let sides: &[S] = match id {
        S::Border => &[S::BorderTop, S::BorderRight, S::BorderBottom, S::BorderLeft],
        S::BorderBlock => &[S::BorderBlockStart, S::BorderBlockEnd],
        S::BorderInline => &[S::BorderInlineStart, S::BorderInlineEnd],
        S::BorderTop | S::BorderRight | S::BorderBottom | S::BorderLeft => &[id],
        S::BorderBlockStart | S::BorderBlockEnd => &[id],
        S::BorderInlineStart | S::BorderInlineEnd => &[id],
        _ => return None,
    };
    let say = |side: &S| {
        let of = |l| style.computed_value_to_string(PropertyDeclarationId::Longhand(l));
        side.longhands().map(of).collect::<Vec<_>>().join(" ")
    };
    let mut all = sides.iter().map(say);
    let first = all.next()?;
    Some(if all.all(|s| s == first) {
        first
    } else {
        String::new()
    })
}

/// A shorthand out of the computed values of its longhands, where it can say them.
fn shorthand(style: &ComputedValues, id: ShorthandId) -> String {
    if let Some(line) = line(style, id) {
        return line;
    }
    let mut all = PropertyDeclarationBlock::new();
    for l in id.longhands() {
        // What is used where that is what a script gets: a line of no style is 0 wide.
        let mut used = style::values::resolved::Context {
            style,
            for_property: PropertyId::NonCustom(l.into()),
            current_longhand: Some(l),
        };
        all.push(
            style.computed_or_resolved_declaration(l, Some(&mut used)),
            Importance::Normal,
        );
    }
    let mut out = String::new();
    let _ = all.shorthand_to_css(id, &mut out);
    out
}

/// The colour that a text says, where there is no element for `currentcolor` to be of.
#[must_use]
pub fn color(text: &str) -> Option<crate::paint::Rgba> {
    crate::engine::enable_the_css_this_engine_claims_to_support();
    let url = nowhere();
    let context = ParserContext::new(
        Origin::Author,
        &url,
        Some(CssRuleType::Style),
        ParsingMode::DEFAULT,
        QuirksMode::NoQuirks,
        Default::default(),
        None,
        None,
        Default::default(),
    );
    let mut input = cssparser::ParserInput::new(text);
    let mut input = cssparser::Parser::new(&mut input);
    let read = style::values::specified::Color::parse_and_compute(&context, &mut input, None);
    let black = style::color::AbsoluteColor::BLACK;
    Some(crate::paint::rgba(read.ok()?.resolve_to_absolute(&black)))
}

/// Whether this engine has what `@supports` with this condition asks for, a bare
/// `property: value` included (CSS Conditional Rules, `CSS.supports()`).
#[must_use]
pub fn supports(condition: &str) -> bool {
    crate::engine::enable_the_css_this_engine_claims_to_support();
    holds(condition) || holds(&format!("({condition})"))
}

fn holds(condition: &str) -> bool {
    let condition = lacking::selectors(condition);
    let condition = lacking::readable(&condition);
    let url = nowhere();
    let context = ParserContext::new(
        Origin::Author,
        &url,
        Some(CssRuleType::Style),
        ParsingMode::DEFAULT,
        QuirksMode::NoQuirks,
        Default::default(),
        None,
        None,
        Default::default(),
    );
    let mut input = cssparser::ParserInput::new(&condition);
    let mut input = cssparser::Parser::new(&mut input);
    let read = input.parse_entirely(parse_condition_or_declaration);
    read.is_ok_and(|c| c.eval(&context))
}

/// How an element shows ([`StyleEngine::shown`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shown {
    /// It is not `display: none`.
    pub displayed: bool,
    pub visible: bool,
    /// The pointer is a hand over it.
    pub hand: bool,
}

impl StyleEngine {
    /// The computed value of a property of an element that is in `arena`, which `root` is
    /// the style of. Empty for one that is not, and for no property.
    #[must_use]
    pub fn computed(&self, arena: &Arena, root: &StyleRoot, id: NodeId, name: &str) -> String {
        if let Some(of) = lacking::said_by(name) {
            let of = of.into_iter().map(|n| self.computed(arena, root, id, n));
            return lacking::together(name, &of.collect::<Vec<_>>(), true);
        }
        let Some(property) = property(name) else {
            return String::new();
        };
        let own = root
            .data()
            .borrow(id)
            .and_then(|d| d.styles.get_primary().cloned());
        // Nothing in an element that is not displayed has been styled.
        let Some(style) = own.or_else(|| self.undisplayed(arena, root, id)) else {
            return String::new();
        };
        if let Some(own) = lacking::computed(&style, name) {
            return own;
        }
        match property.as_shorthand() {
            Ok(s) => shorthand(&style, s),
            Err(longhand) => style.computed_value_to_string(longhand),
        }
    }

    /// The properties of a page's own (`--x`) that an element has a value of.
    #[must_use]
    pub fn own_properties(&self, arena: &Arena, root: &StyleRoot, id: NodeId) -> Vec<String> {
        let data = root.data().borrow(id);
        let own = data.and_then(|d| d.styles.get_primary().cloned());
        let Some(style) = own.or_else(|| self.undisplayed(arena, root, id)) else {
            return Vec::new();
        };
        let all = style.custom_properties();
        let maps = [&all.inherited, &all.non_inherited].into_iter();
        let named = |m: &style::custom_properties_map::CustomPropertiesMap| {
            let all = (0..m.len()).filter_map(|i| m.get_index(i));
            let has = all.filter(|(_, value)| value.is_some());
            has.map(|(name, _)| format!("--{name}")).collect::<Vec<_>>()
        };
        maps.flat_map(named).collect()
    }

    /// What a reader who cannot see it has to know of an element, without the detour of
    /// [`StyleEngine::computed`]: it is asked of every element of a page. Nothing for one that
    /// has no style.
    #[must_use]
    pub fn shown(&self, arena: &Arena, root: &StyleRoot, id: NodeId) -> Option<Shown> {
        let data = root.data().borrow(id);
        let own = data.and_then(|d| d.styles.get_primary().cloned());
        let style = own.or_else(|| self.undisplayed(arena, root, id))?;
        let visibility = style.get_inherited_box().clone_visibility();
        let cursor = style.get_inherited_ui().clone_cursor().keyword;
        Some(Shown {
            displayed: !style.clone_display().is_none(),
            visible: visibility == style::computed_values::visibility::T::Visible,
            hand: cursor == style::values::specified::ui::CursorKind::Pointer,
        })
    }

    /// Whether an element is displayed: it and all that is around it, up to the document.
    #[must_use]
    pub fn is_displayed(&self, arena: &Arena, root: &StyleRoot, id: NodeId) -> bool {
        let shown = |n: NodeId| {
            let data = root.data().borrow(n);
            let style = data.as_ref().and_then(|d| d.styles.get_primary());
            style.is_some_and(|s| !s.clone_display().is_none())
        };
        let mut last = id;
        for up in std::iter::once(id).chain(arena.ancestors(id)) {
            last = up;
            if up != arena.document() && !shown(up) {
                return false;
            }
        }
        last == arena.document()
    }

    /// The computed value of a property of a `::before` or `::after` that an element does not
    /// have: what it would inherit, and otherwise what the property begins with.
    #[must_use]
    pub fn computed_of_none(
        &self,
        arena: &Arena,
        root: &StyleRoot,
        id: NodeId,
        name: &str,
    ) -> String {
        let known = property(name);
        let longhand = known.as_ref().and_then(|p| p.as_shorthand().err());
        let inherited = longhand.is_some_and(|l| match l {
            PropertyDeclarationId::Longhand(l) => l.inherited(),
            PropertyDeclarationId::Custom(_) => true,
        });
        if name.eq_ignore_ascii_case("content") {
            "none".to_owned()
        } else if inherited {
            self.computed(arena, root, id, name)
        } else {
            let first = ComputedValues::initial_values_with_font_override(
                style::properties::style_structs::Font::initial_values(),
            );
            longhand.map_or(String::new(), |l| first.computed_value_to_string(l))
        }
    }

    /// What `user-select` of an element says of itself: whether its text can be selected.
    /// `None` leaves it to what is around it.
    #[must_use]
    pub fn selects(root: &StyleRoot, id: NodeId) -> Option<bool> {
        use style::values::computed::UserSelect;
        let data = root.data().borrow(id)?;
        match data.styles.get_primary()?.get_ui().clone_user_select() {
            UserSelect::None => Some(false),
            UserSelect::Auto => None,
            _ => Some(true),
        }
    }

    /// Whether a media query matches here. One that cannot be read does not.
    #[must_use]
    pub fn matches_media(&self, query: &str) -> bool {
        crate::media::holds(query, self.stylist().device(), self.stylist().quirks_mode())
    }
}
