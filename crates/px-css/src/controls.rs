//! Form controls and style: how the state of a control reaches the selectors that ask
//! about it, and what a control looks like before a page says otherwise.
//!
//! [`States`] is stylo's `ElementState` for the elements that have any. It is built from
//! `px-dom`'s [`Forms`] and from what has the keyboard, handed to
//! [`StyleEngine::style_document_with`], and read back by `TElement::state` and by the
//! pseudo-classes. An element that is not in it has no state, which is right for
//! everything but `:read-only`: that is whatever is not `:read-write`.
//!
//! `:hover` and `:active` come with [`Attention`]. A page is laid out anew for them only
//! when [`StyleEngine::minds`] says that one of its rules may ask.

use std::collections::BTreeMap;

use app_units::Au;
use px_dom::form::Forms;
use px_dom::top::Top;
use px_dom::{Arena, NodeId};
use style::properties::ComputedValues;
use style::selector_parser::PseudoElement;
use style::servo_arc::Arc;
use style::values::computed::Appearance;
use stylo_dom::ElementState;

use crate::engine::StyleEngine;
use crate::view::{Dom, StyleRoot};

/// How our own style sheets say `corner-shape`, so that it is known from a page's own.
///
/// It is for the corners that they give: a page that makes a button round
/// (`border-radius: 50%`) means a circle.
pub(crate) const CORNERS: crate::paint::CornerKind = crate::paint::CornerKind::Convex(70);

/// Whether a radius is one that our own style sheets give. They say each a little short of
/// what is meant, so that it is not one that a page would write.
pub(crate) fn is_own_corner(style: &ComputedValues, r: crate::paint::RadiusLen) -> bool {
    let zoom = style.effective_zoom.value();
    let near = |px: f32| (r.abs.to_f32_px() - px * zoom).abs() < 0.017;
    // A share is in parts of 2^20.
    let round = r.abs == Au(0) && (r.pct - 524_078).abs() < 9;
    round || r.pct == 0 && [3.98, 5.98, 9.98, 13.98].into_iter().any(near)
}

/// Whether a box still has the background and the border that our own style sheets give it.
///
/// Browsers draw a button or a field in their own way only while it has those, and a page that
/// gives it others has square corners there unless it says how round they are.
pub(crate) fn keeps_look(style: &ComputedValues) -> bool {
    let rgba = |c: &style::values::computed::Color| crate::paint::rgba(style.resolve_color(c));
    let ground = style.get_background();
    let plain = {
        use style::values::generics::image::GenericImage::None as Nothing;
        ground
            .background_image
            .0
            .iter()
            .all(|i| matches!(i, Nothing))
    };
    let fill = rgba(&ground.background_color);
    let filled = matches!(
        fill,
        [255, 255, 255, 255] | [0xec, 0xec, 0xf0, 255] | [_, _, _, 0]
    );
    let b = style.get_border();
    let one = Au::from_f32_px(style.effective_zoom.value());
    let sides = [
        (
            &b.border_top_color,
            b.border_top_style,
            b.border_top_width.0,
        ),
        (
            &b.border_right_color,
            b.border_right_style,
            b.border_right_width.0,
        ),
        (
            &b.border_bottom_color,
            b.border_bottom_style,
            b.border_bottom_width.0,
        ),
        (
            &b.border_left_color,
            b.border_left_style,
            b.border_left_width.0,
        ),
    ];
    let bordered = sides.into_iter().all(|(color, line, width)| {
        let ours = matches!(
            rgba(color),
            [0x8a, 0x8a, 0x94, 255] | [0xc9, 0xc9, 0xd2, 255]
        );
        line == style::values::computed::BorderStyle::Solid && ours && width <= one + one
    });
    // The marks have none, and are ours as long as we draw them.
    let mark =
        style.clone_appearance() != Appearance::None && sides.iter().all(|s| s.1.none_or_hidden());
    plain && filled && (bordered || mark && fill[3] == 0)
}

/// What the user-agent stylesheet says of form controls, for
/// [`StyleEngine::add_user_agent_stylesheet`].
///
/// Fields and buttons are boxes like any other, so a page that styles them gets what it
/// asked for. The outer sizes are the ones browsers have (a border and a padding of
/// three pixels between them), because pages are laid out around them. The parts CSS has
/// no words for (the tick, the dot, the arrow of a menu, the thumb of a range) are
/// drawn by `px-paint` while `appearance` is `auto`, which is what this sheet sets and
/// a page's `appearance: none` takes away.
pub const SHEET: &str = "@namespace svg url(http://www.w3.org/2000/svg); \
     svg|svg svg|* { transform-origin: 0 0 } \
     svg|svg svg|svg, svg|symbol, svg|marker, svg|pattern { overflow: hidden } \
     input, button, select, textarea, meter, progress { \
       display: inline-block; appearance: auto; margin: 0; \
       font: 400 13.3333px/normal system-ui, sans-serif; letter-spacing: normal; \
       word-spacing: normal; text-transform: none; text-indent: 0; text-shadow: none; \
       text-align: start; color: #1b1b1f } \
     input, select, textarea { background: #fff; border: 1px solid #8a8a94; \
       border-radius: 5.98px; corner-shape: superellipse(2.125); padding: 2px 3px } \
     textarea { font-family: monospace; white-space: pre-wrap; vertical-align: text-bottom; \
       resize: both } \
     button, select, input:is([type=submit], [type=reset], [type=button], [type=image], \
       [type=file], [type=checkbox], [type=radio], [type=search]) { box-sizing: border-box } \
     button, input:is([type=submit], [type=reset], [type=button], [type=file]) { \
       background: #ececf0; border: 1px solid #8a8a94; border-radius: 5.98px; \
       corner-shape: superellipse(2.125); padding: 2px 7px; text-align: center } \
     select { padding: 2px 6px } \
     input:is([type=checkbox], [type=radio]) { border: 0; \
       padding: 0; background: none; border-radius: 3.98px; margin: 3px 3px 3px 4px } \
     input[type=radio] { border-radius: 49.98%; corner-shape: round; margin: 3px 3px 0 5px } \
     input[type=range] { border: 0; padding: 0; background: none; margin: 2px } \
     input[type=color] { box-sizing: border-box; width: 50px; height: 27px; padding: 2px; \
       cursor: pointer } \
     input[type=image] { border: 0; padding: 0; background: none } \
     meter, progress { width: 10em; height: 1em; vertical-align: -0.2em } \
     input:disabled, select:disabled, textarea:disabled, button:disabled { \
       color: #85858f; border-color: #c9c9d2 } \
     ::placeholder { color: #75757f } \
     ::slider-thumb, ::slider-track, ::slider-fill { appearance: auto; box-sizing: border-box } \
     :focus-visible { outline: 2px solid #0b57d0; outline-offset: 1px } \
     fieldset { display: block; margin: 0 2px; padding: 0.35em 0.75em 0.625em; \
       border: 1px solid #c9c9d2; border-radius: 9.98px; corner-shape: superellipse(2.125); \
       min-inline-size: min-content } \
     legend { display: block; padding: 0 2px } \
     option, optgroup, datalist { display: none } \
     input[type=hidden] { display: none !important }";

/// What has the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Focus {
    pub node: NodeId,
    /// Whether to show it: the reader got there with the keyboard, or it takes text.
    pub visible: bool,
}

/// Where the reader is: what has the keyboard, and what the pointer is on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Attention {
    pub focus: Option<Focus>,
    /// The element under the pointer.
    pub over: Option<NodeId>,
    /// The one it is pressed on.
    pub pressed: Option<NodeId>,
    /// The one that the address names.
    pub target: Option<NodeId>,
}

/// The state of each element that has any.
#[derive(Clone, Debug, Default)]
pub struct States(BTreeMap<NodeId, ElementState>);

impl States {
    /// The states that `forms` and the reader give the elements of `arena`.
    #[must_use]
    pub fn of(arena: &Arena, forms: &Forms, on: Attention) -> States {
        use ElementState as E;
        let mut out = BTreeMap::new();
        for id in forms.known() {
            let Some(t) = forms.traits(id) else { continue };
            let mut s = E::empty();
            let either = |v: Option<bool>, yes: E, no: E| match v {
                Some(true) => yes,
                Some(false) => no,
                None => E::empty(),
            };
            s |= either(t.disabled, E::DISABLED, E::ENABLED);
            s |= either(t.required, E::REQUIRED, E::OPTIONAL_);
            s |= either(t.valid, E::VALID, E::INVALID);
            if t.touched {
                s |= either(t.valid, E::USER_VALID, E::USER_INVALID);
            }
            for (on, flag) in [
                (t.checked, E::CHECKED),
                (t.indeterminate, E::INDETERMINATE),
                (t.writable, E::READWRITE),
                (t.placeholder_shown, E::PLACEHOLDER_SHOWN),
                (t.default, E::DEFAULT),
            ] {
                if on {
                    s |= flag;
                }
            }
            out.insert(id, s);
        }
        for (id, why) in arena.top_layer() {
            *out.entry(id).or_insert(E::empty()) |= match why {
                Top::Modal => E::MODAL,
                Top::Popover => E::POPOVER_OPEN,
                Top::Whole => E::FULLSCREEN,
            };
        }
        for id in arena.wholes() {
            *out.entry(id).or_insert(E::empty()) |= E::FULLSCREEN;
        }
        if let Some(f) = on.focus.filter(|f| arena.contains(f.node)) {
            let own = if f.visible {
                E::FOCUS | E::FOCUSRING
            } else {
                E::FOCUS
            };
            *out.entry(f.node).or_insert(E::empty()) |= own;
            for id in std::iter::once(f.node).chain(arena.ancestors(f.node)) {
                *out.entry(id).or_insert(E::empty()) |= E::FOCUS_WITHIN;
            }
        }
        if let Some(node) = on.target.filter(|n| arena.contains(*n)) {
            *out.entry(node).or_insert(E::empty()) |= E::URLTARGET;
        }
        for (node, flag) in [(on.over, E::HOVER), (on.pressed, E::ACTIVE)] {
            let Some(node) = node.filter(|n| arena.contains(*n)) else {
                continue;
            };
            // The slots and shadow trees around it too: it is in them for the reader.
            for id in std::iter::once(node).chain(arena.on_the_way(node)) {
                *out.entry(id).or_insert(E::empty()) |= flag;
            }
        }
        States(out)
    }

    pub(crate) fn get(&self, id: NodeId) -> ElementState {
        self.0.get(&id).copied().unwrap_or(ElementState::empty())
    }
}

/// The style of a control's `::placeholder`, by control.
pub(crate) type Placeholders = BTreeMap<NodeId, Arc<ComputedValues>>;

impl StyleEngine {
    /// Whether any rule may go for one of these elements, or not any more, because the
    /// pointer has come to it or left it, or was pressed on it or let go.
    #[must_use]
    pub fn minds(&self, arena: &Arena, nodes: &[NodeId], pressing: bool) -> bool {
        use style::invalidation::element::invalidation_map::{InvalidationMap, StateDependency};
        let state = if pressing {
            ElementState::ACTIVE
        } else {
            ElementState::HOVER
        };
        let asks = |all: &[StateDependency]| all.iter().any(|d| d.state.intersects(state));
        /// The rules in the bucket of an id or a class. Each is in one, by the rarest thing
        /// that it asks of an element.
        fn named<'a, V: AsRef<[StateDependency]> + 'static>(
            hash: &'a style::selector_map::MaybeCaseInsensitiveHashMap<style::Atom, V>,
            name: &str,
            quirks: style::context::QuirksMode,
        ) -> &'a [StateDependency] {
            let found = hash.get(&style::Atom::from(name), quirks);
            found.map_or(&[], AsRef::as_ref)
        }
        let quirks = self.stylist().quirks_mode();
        let goes_for = |rules: &InvalidationMap, id: NodeId| {
            let map = &rules.state_affecting_selectors;
            let classes = arena.attribute(id, "class").unwrap_or_default();
            let element = arena.get(id).and_then(px_dom::Node::element_name);
            asks(&map.root)
                || asks(&map.other)
                || asks(&map.rare_pseudo_classes)
                || map.attribute_hash.values().any(|v| asks(v))
                || map.namespace_hash.values().any(|v| asks(v))
                || arena
                    .attribute(id, "id")
                    .is_some_and(|v| asks(named(&map.id_hash, v, quirks)))
                || classes
                    .split_ascii_whitespace()
                    .any(|c| asks(named(&map.class_hash, c, quirks)))
                || element.is_some_and(|n| {
                    let name = style::LocalName::from(&*n.local);
                    map.local_name_hash.get(&name).is_some_and(|v| asks(v))
                })
        };
        let of = |data: &style::stylist::CascadeData| {
            let maps = [
                data.invalidation_map(),
                data.relative_selector_invalidation_map(),
            ];
            nodes
                .iter()
                .any(|id| maps.iter().any(|map| goes_for(map, *id)))
        };
        self.stylist().iter_origins().any(|(data, _)| of(data)) || self.of_shadows().any(of)
    }

    /// The `::placeholder` styles of the controls that show one.
    pub(crate) fn placeholders(
        &self,
        arena: &Arena,
        root: &StyleRoot,
        forms: &Forms,
    ) -> Placeholders {
        let shown: Vec<NodeId> = forms
            .controls()
            .iter()
            .filter(|c| !c.placeholder.is_empty())
            .map(|c| c.node)
            .collect();
        if shown.is_empty() {
            return Placeholders::new();
        }
        crate::view::with_dom(arena, root, |dom| {
            shown
                .into_iter()
                .filter_map(|id| Some((id, self.placeholder(dom, id)?)))
                .collect()
        })
        .unwrap_or_default()
    }

    /// The styles of the thumbs and of the tracks of the ranges, and of what is full of the
    /// bars and of their tracks.
    pub(crate) fn sliders(
        &self,
        arena: &Arena,
        root: &StyleRoot,
        forms: &Forms,
    ) -> [Placeholders; 2] {
        use px_dom::form::Kind;
        let mut sliders = Vec::new();
        for c in forms.drawn() {
            match c.kind {
                Kind::Range => sliders.push((c.node, PseudoElement::SliderThumb)),
                Kind::Bar(_) => sliders.push((c.node, PseudoElement::SliderFill)),
                _ => {}
            }
        }
        if sliders.is_empty() {
            return Default::default();
        }
        crate::view::with_dom(arena, root, |dom| {
            let of = |id: NodeId, part| Some((id, self.pseudo_of(dom, id, part)?));
            let track = &PseudoElement::SliderTrack;
            [
                sliders.iter().filter_map(|(id, p)| of(*id, p)).collect(),
                sliders
                    .iter()
                    .filter_map(|(id, _)| of(*id, track))
                    .collect(),
            ]
        })
        .unwrap_or_default()
    }

    /// What is drawn behind each element of the top layer, over all that is under it.
    pub(crate) fn backdrops(&self, arena: &Arena, root: &StyleRoot) -> Placeholders {
        let all: Vec<NodeId> = arena.top_layer().map(|t| t.0).collect();
        if all.is_empty() {
            return Placeholders::new();
        }
        crate::view::with_dom(arena, root, |dom| {
            let of = |id| Some((id, self.pseudo_of(dom, id, &PseudoElement::Backdrop)?));
            all.into_iter().filter_map(of).collect()
        })
        .unwrap_or_default()
    }

    fn placeholder(&self, dom: Dom<'_>, id: NodeId) -> Option<Arc<ComputedValues>> {
        self.pseudo_of(dom, id, &PseudoElement::Placeholder)
    }

    fn pseudo_of(
        &self,
        dom: Dom<'_>,
        id: NodeId,
        pseudo: &PseudoElement,
    ) -> Option<Arc<ComputedValues>> {
        use style::dom::TElement as _;
        let element = crate::dom::StyleElement::new(dom.node(id)?)?;
        let style = element.borrow_data()?.styles.get_primary()?.clone();
        let guard = self.shared_lock().read();
        self.stylist().lazily_compute_pseudo_element_style(
            &style::shared_lock::StylesheetGuards::same(&guard),
            element,
            pseudo,
            style::stylist::RuleInclusion::All,
            &style,
            false,
            None,
        )
    }
}

/// The thumb or the track of a range as a page has it drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part {
    /// Border and padding are in both of these. `None` where the page does not say.
    pub width: Option<Au>,
    pub height: Option<Au>,
    pub background: [u8; 4],
    /// How wide its border is on every side, and of what color.
    pub border: (Au, [u8; 4]),
    /// Of every corner.
    pub radius: Au,
    /// How far down it is moved.
    pub margin_top: Au,
}

/// How a page has a part of a slider drawn that is `room` wide; `None` where it leaves
/// that to the browser, unless this is `bare`.
fn part(style: Option<&ComputedValues>, room: Au, bare: bool) -> Option<Part> {
    use style::values::computed::Size;
    let style = style.filter(|s| bare || s.clone_appearance() == Appearance::None)?;
    let rgba = |c: &style::values::computed::Color| crate::paint::rgba(style.resolve_color(c));
    let edge = style.get_border();
    let border = if edge.border_top_style.none_or_hidden() {
        Au(0)
    } else {
        edge.border_top_width.0
    };
    let padding = style.get_padding();
    let around = |a: &style::values::computed::NonNegativeLengthPercentage,
                  b: &style::values::computed::NonNegativeLengthPercentage| {
        if style.clone_box_sizing() == style::computed_values::box_sizing::T::BorderBox {
            Au(0)
        } else {
            a.0.to_used_value(room) + b.0.to_used_value(room) + border + border
        }
    };
    let across = around(&padding.padding_left, &padding.padding_right);
    let down = around(&padding.padding_top, &padding.padding_bottom);
    let size = |s: &Size, basis: Option<Au>, around: Au| match s {
        Size::LengthPercentage(lp) => Some(lp.0.maybe_to_used_value(basis)?.max(Au(0)) + around),
        _ => None,
    };
    let width = size(&style.clone_width(), Some(room), across);
    let height = size(&style.clone_height(), None, down);
    let of = width.unwrap_or(room).min(height.unwrap_or(room));
    Some(Part {
        width,
        height,
        background: rgba(&style.get_background().clone_background_color()),
        border: (border, rgba(&edge.border_top_color)),
        radius: edge.border_top_left_radius.0.width.0.to_used_value(of),
        margin_top: match style.clone_margin_top() {
            style::values::computed::Margin::LengthPercentage(ref lp) => lp.to_used_value(room),
            _ => Au(0),
        },
    })
}

/// How large an element is drawn, in hundredths: what the page's zoom, the screen's scale and
/// the CSS `zoom` around it come to. CSS lengths have it in them already; this is for ours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Zoom(pub u32);

impl Default for Zoom {
    fn default() -> Self {
        Self::ONE
    }
}

impl Zoom {
    pub const ONE: Self = Self(100);

    #[must_use]
    pub fn of(style: &ComputedValues) -> Self {
        let zoom = (style.effective_zoom.value() * 100.0).round();
        Self(zoom.clamp(1.0, 10_000.0) as u32)
    }

    /// `n` px at this size, in whole pixels: a line is never lost, and never blurred.
    #[must_use]
    pub fn px(self, n: i32) -> Au {
        let long = i64::from(n) * i64::from(self.0) / 100;
        let long = i32::try_from(long).unwrap_or(n);
        Au::from_px(if n > 0 { long.max(1) } else { long })
    }
}

/// What a control's text and its native parts are drawn with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlStyle {
    pub color: [u8; 4],
    /// The placeholder's, with its opacity in it.
    pub placeholder: [u8; 4],
    pub caret: [u8; 4],
    /// `accent-color`, if the page says one.
    pub accent: Option<[u8; 4]>,
    /// `appearance` is not `none`: draw the parts CSS has no words for.
    pub native: bool,
    /// `visibility` is `visible`.
    pub visible: bool,
    /// Of a range, what the page draws itself. The thumb of a bar is what is full of it.
    pub thumb: Option<Part>,
    pub track: Option<Part>,
    pub zoom: Zoom,
}

/// The [`ControlStyle`] of an element that has been styled, `room` wide inside.
#[must_use]
pub fn control_style(dom: Dom<'_>, id: NodeId, room: Au) -> Option<ControlStyle> {
    use style::computed_values::visibility::T as Visibility;
    use style::dom::TElement as _;
    use style::values::generics::color::GenericCaretColor;
    let element = crate::dom::StyleElement::new(dom.node(id)?)?;
    let style = element.borrow_data()?.styles.get_primary()?.clone();
    let text = |s: &ComputedValues| s.get_inherited_text().clone_color();
    let color = crate::paint::rgba(text(&style));
    let placeholder = dom.root().placeholder(id).map_or(color, |p| {
        let mut c = crate::paint::rgba(text(p));
        let opacity = p.get_effects().opacity.clamp(0.0, 1.0);
        c[3] = (f32::from(c[3]) * opacity).round() as u8;
        c
    });
    let GenericCaretColor(caret) = style.clone_caret_color();
    let native = style.clone_appearance() != Appearance::None;
    // The track of a range that is not drawn by the browser is the page's to draw.
    let [thumb, track] = dom.root().slider(id);
    let bar = matches!(element.local_name().as_ref(), "progress" | "meter");
    let (thumb, track) = if bar {
        // One that has no colour of its own is not the page's.
        let of = |s| part(s, room, !native).filter(|p| !native && p.background[3] > 0);
        (of(thumb), of(track))
    } else {
        (part(thumb, room, false), part(track, room, !native))
    };
    Some(ControlStyle {
        color,
        placeholder,
        caret: match caret {
            style::values::generics::color::GenericColorOrAuto::Color(c) => {
                crate::paint::rgba(c.resolve_to_absolute(&text(&style)))
            }
            style::values::generics::color::GenericColorOrAuto::Auto => color,
        },
        accent: crate::lacking::accent(&style).map(crate::paint::rgba),
        native,
        visible: style.clone_visibility() == Visibility::Visible,
        thumb,
        track,
        zoom: Zoom::of(&style),
    })
}
