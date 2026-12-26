//! `element.style`, computed styles, and media queries.

use px_dom::NodeId;

use super::host::{self, CSSStyleDeclaration, MediaQueryList, rt};
use super::node::length;
use super::sheets::Part;
use super::things::Thing;
use super::{H, Kind, Page, R, dom, from_key, key};

/// Where declarations are from.
#[derive(Clone, Copy)]
enum From {
    /// The `style` attribute.
    Attribute(NodeId),
    /// A rule of a stylesheet.
    Rule(u32),
    Computed(NodeId, Option<super::Pseudo>),
}

/// `background-color` for `backgroundColor`, `-webkit-x` for `webkitX`.
fn property_name(name: &str) -> String {
    if name == "cssFloat" {
        return "float".to_owned();
    }
    if name.contains('-') {
        return name.to_owned();
    }
    let mut out = String::new();
    if name.starts_with("webkit") && name.len() > "webkit".len() {
        out.push('-');
    }
    for c in name.chars() {
        if c.is_ascii_uppercase() {
            out.push('-');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

/// `backgroundColor` for `background-color`.
fn script_name(property: &str) -> String {
    let mut out = String::new();
    let mut up = false;
    for c in property.trim_start_matches('-').chars() {
        if c == '-' {
            up = true;
        } else if std::mem::take(&mut up) {
            out.push(c.to_ascii_uppercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// Every name a property goes by in script.
pub(crate) fn names(p: &mut Page) -> Vec<String> {
    if p.style_names.is_empty() {
        let mut all = vec!["cssFloat".to_owned()];
        for property in p.outside.properties() {
            let name = script_name(&property);
            // One with a dash in front has a name in both cases (CSSOM, "webkit-cased").
            if let Some(rest) = name.strip_prefix("webkit") {
                all.push(format!("Webkit{rest}"));
            }
            if name != property {
                all.push(name);
            }
            all.push(property);
        }
        p.style_names = all;
    }
    p.style_names.clone()
}

impl Page {
    fn style_from(&self, this: H<CSSStyleDeclaration>) -> R<From> {
        match Kind::of(this.index()) {
            Some(Kind::Style) => Ok(From::Attribute(self.node(this)?)),
            _ => match self.things.get(key(this)) {
                Some(Thing::Computed(id, part)) => Ok(From::Computed(*id, *part)),
                Some(Thing::Css(Part::Style(id))) => Ok(From::Rule(*id)),
                _ => Err(rt::HostError::Stale),
            },
        }
    }

    /// The text of the declarations, for those that are written somewhere.
    fn style_text(&self, from: From) -> String {
        match from {
            From::Attribute(id) => self.attribute_of(id, "style").unwrap_or_default(),
            From::Rule(id) => self.rule_style(id).0,
            From::Computed(..) => String::new(),
        }
    }

    fn put_style(&mut self, from: From, text: &str) -> R<()> {
        match from {
            From::Attribute(id) => {
                self.put_attribute(id, px_dom::name_of("", None, "style"), text)?;
            }
            From::Rule(id) => self.put_rule_style(id, text),
            From::Computed(..) => {
                let says = "a computed style cannot be changed";
                return dom("NoModificationAllowedError", says);
            }
        }
        Ok(())
    }

    /// The declarations that are written there: name, value, whether it is important.
    fn declarations(&mut self, from: From) -> Vec<(String, String, bool)> {
        let text = self.style_text(from);
        match from {
            From::Rule(id) if !self.rule_style(id).1 => self.outside.descriptors(&text),
            _ => self.outside.style(&text),
        }
    }

    fn style_set(
        &mut self,
        this: H<CSSStyleDeclaration>,
        property: &str,
        value: &str,
        important: bool,
    ) -> R<()> {
        let id = self.style_from(this)?;
        if matches!(id, From::Computed(..)) {
            return self.put_style(id, "");
        }
        let text = self.style_text(id);
        if value.is_empty() {
            let without = self.outside.style_without(&text, property);
            if without != text {
                self.put_style(id, &without)?;
            }
            return Ok(());
        }
        // A value that is none changes nothing, and says nothing.
        match self.outside.style_with(&text, property, value, important) {
            Some(new) if new != text => self.put_style(id, &new),
            _ => Ok(()),
        }
    }

    fn style_get(&mut self, this: H<CSSStyleDeclaration>, property: &str) -> R<(String, bool)> {
        Ok(match self.style_from(this)? {
            From::Rule(id) if !self.rule_style(id).1 => {
                let all = self.declarations(From::Rule(id)).into_iter();
                let mut all = all.filter(|d| d.0.eq_ignore_ascii_case(property));
                all.next().map(|d| (d.1, d.2)).unwrap_or_default()
            }
            from @ (From::Attribute(_) | From::Rule(_)) => {
                let text = self.style_text(from);
                self.outside.style_value(&text, property)
            }
            From::Computed(id, part) if self.is_shown(id) => {
                (self.outside.computed(id, part, property), false)
            }
            From::Computed(..) => (String::new(), false),
        })
    }

    /// What there is to go through in a computed style: nothing, where there is none.
    fn computed_names(&mut self, id: NodeId) -> Vec<String> {
        if !self.is_shown(id) {
            return Vec::new();
        }
        let mut all = self.outside.properties();
        all.extend(self.outside.own_properties(id));
        all
    }

    pub fn computed_style(
        &mut self,
        id: NodeId,
        part: Option<super::Pseudo>,
    ) -> H<CSSStyleDeclaration> {
        from_key(self.things.add(Thing::Computed(id, part)))
    }
}

/// The name of a property as it is known: in small letters, but for a page's own.
fn known(property: String) -> String {
    if property.starts_with("--") {
        property
    } else {
        property.to_ascii_lowercase()
    }
}

impl host::CSSStyleDeclarationHost for Page {
    fn css_text(&mut self, this: H<CSSStyleDeclaration>) -> R<String> {
        let from = self.style_from(this)?;
        match from {
            From::Computed(..) => return Ok(String::new()),
            From::Rule(id) if !self.rule_style(id).1 => {}
            _ => return Ok(self.outside.style_tidy(&self.style_text(from))),
        }
        let mut out = Vec::new();
        for (name, value, important) in self.declarations(from) {
            let end = if important { " !important" } else { "" };
            out.push(format!("{name}: {value}{end};"));
        }
        Ok(out.join(" "))
    }

    fn set_css_text(&mut self, this: H<CSSStyleDeclaration>, value: String) -> R<()> {
        let id = self.style_from(this)?;
        let tidy = self.outside.style_tidy(&value);
        self.put_style(id, &tidy)
    }

    fn length(&mut self, this: H<CSSStyleDeclaration>) -> R<u32> {
        Ok(length(match self.style_from(this)? {
            From::Computed(id, _) => self.computed_names(id).len(),
            from => self.declarations(from).len(),
        }))
    }

    fn item(&mut self, this: H<CSSStyleDeclaration>, index: u32) -> R<String> {
        let at = index as usize;
        let name = match self.style_from(this)? {
            From::Computed(id, _) => self.computed_names(id).into_iter().nth(at),
            from => self.declarations(from).into_iter().nth(at).map(|d| d.0),
        };
        Ok(name.unwrap_or_default())
    }

    fn get_property_value(&mut self, this: H<CSSStyleDeclaration>, property: String) -> R<String> {
        Ok(self.style_get(this, &known(property))?.0)
    }

    fn get_property_priority(
        &mut self,
        this: H<CSSStyleDeclaration>,
        property: String,
    ) -> R<String> {
        let important = self.style_get(this, &known(property))?.1;
        Ok(if important { "important" } else { "" }.to_owned())
    }

    fn set_property(
        &mut self,
        this: H<CSSStyleDeclaration>,
        property: String,
        value: String,
        priority: String,
    ) -> R<()> {
        let important = priority.eq_ignore_ascii_case("important");
        if !important && !priority.is_empty() {
            return Ok(());
        }
        self.style_set(this, &known(property), &value, important)
    }

    fn remove_property(&mut self, this: H<CSSStyleDeclaration>, property: String) -> R<String> {
        let property = known(property);
        let had = self.style_get(this, &property)?.0;
        self.style_set(this, &property, "", false)?;
        Ok(had)
    }

    fn anonymous_getter(&mut self, this: H<CSSStyleDeclaration>, name: String) -> R<String> {
        Ok(self.style_get(this, &property_name(&name))?.0)
    }

    fn anonymous_setter(
        &mut self,
        this: H<CSSStyleDeclaration>,
        name: String,
        value: String,
    ) -> R<()> {
        self.style_set(this, &property_name(&name), &value, false)
    }
}

impl host::CSSHost for Page {
    fn supports(&mut self, property: String, value: Option<String>) -> R<bool> {
        Ok(match value {
            Some(v) => {
                let name = property_name(&property);
                let own = name.starts_with("--") && name.len() > 2;
                own || self.outside.style_with("", &name, &v, false).is_some()
            }
            None => self.outside.supports(&property),
        })
    }

    /// CSSOM, "serialize an identifier".
    fn escape(&mut self, ident: String) -> R<String> {
        let mut out = String::new();
        let mut before = None;
        let alone = ident == "-";
        for (i, c) in ident.chars().enumerate() {
            let second = i == 1 && before == Some('-');
            match c {
                '\0' => out.push('\u{FFFD}'),
                '\x01'..='\x1F' | '\x7F' => out.push_str(&format!("\\{:x} ", u32::from(c))),
                '0'..='9' if i == 0 || second => {
                    out.push_str(&format!("\\{:x} ", u32::from(c)));
                }
                '-' if alone => out.push_str("\\-"),
                c if c >= '\u{80}' || c == '-' || c == '_' || c.is_ascii_alphanumeric() => {
                    out.push(c);
                }
                c => {
                    out.push('\\');
                    out.push(c);
                }
            }
            before = Some(c);
        }
        Ok(out)
    }
}

impl Page {
    fn media_text(&self, this: H<MediaQueryList>) -> R<String> {
        match self.things.get(key(this)) {
            Some(Thing::Media(q)) => Ok(q.clone()),
            _ => Err(rt::HostError::Stale),
        }
    }
}

impl host::MediaQueryListHost for Page {
    fn media(&mut self, this: H<MediaQueryList>) -> R<String> {
        self.media_text(this)
    }

    fn matches(&mut self, this: H<MediaQueryList>) -> R<bool> {
        let q = self.media_text(this)?;
        Ok(self.outside.media(&q))
    }

    fn add_listener(
        &mut self,
        this: H<MediaQueryList>,
        callback: Option<rt::Callback<host::EventListener>>,
    ) -> R<()> {
        let plain = host::AddEventListenerOptionsOrBoolean::Boolean(false);
        let to = this.upcast();
        host::EventTargetHost::add_event_listener(self, to, "change".to_owned(), callback, plain)
    }

    fn remove_listener(
        &mut self,
        this: H<MediaQueryList>,
        callback: Option<rt::Callback<host::EventListener>>,
    ) -> R<()> {
        let plain = host::EventListenerOptionsOrBoolean::Boolean(false);
        let to = this.upcast();
        host::EventTargetHost::remove_event_listener(self, to, "change".to_owned(), callback, plain)
    }
}

#[cfg(test)]
mod tests {
    use super::{property_name, script_name};

    #[test]
    fn a_property_has_a_name_in_script_and_back() {
        for (css, script) in [
            ("background-color", "backgroundColor"),
            ("color", "color"),
            ("border-top-left-radius", "borderTopLeftRadius"),
        ] {
            assert_eq!(script_name(css), script);
            assert_eq!(property_name(script), css);
        }
        assert_eq!(property_name("cssFloat"), "float");
        assert_eq!(property_name("webkitTransform"), "-webkit-transform");
        assert_eq!(property_name("background-color"), "background-color");
    }
}
