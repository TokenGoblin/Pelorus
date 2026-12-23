//! `element.style`, computed styles, and media queries.

use px_dom::NodeId;

use super::host::{self, CSSStyleDeclaration, MediaQueryList, rt};
use super::node::length;
use super::things::Thing;
use super::{H, Kind, Page, R, dom, from_key, key};

/// Where declarations are from.
#[derive(Clone, Copy)]
enum From {
    /// The `style` attribute.
    Attribute(NodeId),
    Computed(NodeId),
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
                Some(Thing::Computed(id)) => Ok(From::Computed(*id)),
                _ => Err(rt::HostError::Stale),
            },
        }
    }

    fn style_text(&self, id: NodeId) -> String {
        self.attribute_of(id, "style").unwrap_or_default()
    }

    fn style_attribute(&mut self, this: H<CSSStyleDeclaration>) -> R<NodeId> {
        match self.style_from(this)? {
            From::Attribute(id) => Ok(id),
            From::Computed(_) => dom(
                "NoModificationAllowedError",
                "a computed style cannot be changed",
            ),
        }
    }

    fn put_style(&mut self, id: NodeId, text: &str) -> R<()> {
        self.put_attribute(id, px_dom::name_of("", None, "style"), text)
    }

    fn style_set(
        &mut self,
        this: H<CSSStyleDeclaration>,
        property: &str,
        value: &str,
        important: bool,
    ) -> R<()> {
        let id = self.style_attribute(this)?;
        let text = self.style_text(id);
        if value.is_empty() {
            let without = self.outside.style_without(&text, property);
            if self.attribute_of(id, "style").is_some() {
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
            From::Attribute(id) => {
                let text = self.style_text(id);
                self.outside.style_value(&text, property)
            }
            From::Computed(id) if self.is_shown(id) => (self.outside.computed(id, property), false),
            From::Computed(_) => (String::new(), false),
        })
    }

    pub fn computed_style(&mut self, id: NodeId) -> H<CSSStyleDeclaration> {
        from_key(self.things.add(Thing::Computed(id)))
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
        let From::Attribute(id) = self.style_from(this)? else {
            return Ok(String::new());
        };
        let text = self.style_text(id);
        let mut out = Vec::new();
        for (name, value, important) in self.outside.style(&text) {
            let end = if important { " !important" } else { "" };
            out.push(format!("{name}: {value}{end};"));
        }
        Ok(out.join(" "))
    }

    fn set_css_text(&mut self, this: H<CSSStyleDeclaration>, value: String) -> R<()> {
        let id = self.style_attribute(this)?;
        self.put_style(id, &value)?;
        let tidy = self.css_text(this)?;
        self.put_style(id, &tidy)
    }

    fn length(&mut self, this: H<CSSStyleDeclaration>) -> R<u32> {
        Ok(length(match self.style_from(this)? {
            From::Attribute(id) => {
                let text = self.style_text(id);
                self.outside.style(&text).len()
            }
            From::Computed(_) => self.outside.properties().len(),
        }))
    }

    fn item(&mut self, this: H<CSSStyleDeclaration>, index: u32) -> R<String> {
        let at = index as usize;
        let name = match self.style_from(this)? {
            From::Attribute(id) => {
                let text = self.style_text(id);
                self.outside.style(&text).into_iter().nth(at).map(|d| d.0)
            }
            From::Computed(_) => self.outside.properties().into_iter().nth(at),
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
