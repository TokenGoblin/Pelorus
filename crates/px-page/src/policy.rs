//! What a page's site lets it use of what it has in itself: its Content-Security-Policy,
//! as the network got it, and what its `<meta>` elements add.
//!
//! The network checks every address that is asked for under the document's policy whatever
//! this process says. What is checked here is what no request is made for (an inline
//! style, a script in the markup, a `data:` picture), and what only a `<meta>` said.

use px_websec::csp::{
    CspUrl, Disposition, EvalKind, InlineType, Origin, Policy, PolicySet, PolicySource,
    RequestKind, RequestOptions, SandboxAllow,
};

/// See the module documentation. One of these that is new forbids nothing.
#[derive(Clone, Debug, Default)]
pub struct Rules {
    set: PolicySet,
    /// There are some of a `<meta>`, which the network does not know of.
    own: bool,
}

impl Rules {
    /// The policies in `text`, one to a line. One that cannot be read forbids everything.
    #[must_use]
    pub fn read(text: &str) -> Rules {
        let mut set = PolicySet::new();
        for line in text.lines() {
            let read = Policy::parse(line.as_bytes(), Disposition::Enforce, PolicySource::Header);
            set.push(read.unwrap_or_else(|_| Policy::deny_all()));
        }
        Rules { set, own: false }
    }

    /// Nothing at all is allowed: nobody would say what is.
    #[must_use]
    pub fn none_known() -> Rules {
        let mut set = PolicySet::new();
        set.push(Policy::deny_all());
        Rules { set, own: false }
    }

    /// Add what a `<meta http-equiv=content-security-policy>` says.
    pub fn add_meta(&mut self, content: &str) {
        self.set.add_meta(content.as_bytes());
        self.own = true;
    }

    fn inline(&self, kind: InlineType, nonce: Option<&str>, text: &str) -> bool {
        self.set.is_empty() || !self.set.check_inline(kind, nonce, text).is_blocked()
    }

    /// Whether an inline `<style>` applies.
    #[must_use]
    pub fn allows_style(&self, text: &str, nonce: Option<&str>) -> bool {
        self.inline(InlineType::Style, nonce, text)
    }

    /// Whether an inline `<script>` runs.
    #[must_use]
    pub fn allows_script(&self, text: &str, nonce: Option<&str>) -> bool {
        self.inline(InlineType::Script, nonce, text)
    }

    /// Whether the text of an event handler attribute runs.
    #[must_use]
    pub fn allows_handler(&self, text: &str) -> bool {
        self.inline(InlineType::ScriptAttribute, None, text)
    }

    /// Whether a `javascript:` address runs.
    #[must_use]
    pub fn allows_address(&self, text: &str) -> bool {
        self.inline(InlineType::Navigation, None, text)
    }

    /// Whether text becomes code (`eval`).
    #[must_use]
    pub fn allows_eval(&self) -> bool {
        self.set.is_empty() || !self.set.check_eval(EvalKind::Eval).is_blocked()
    }

    /// Whether the page runs scripts at all: a `sandbox` may say no.
    #[must_use]
    pub fn runs_scripts(&self) -> bool {
        self.set.sandbox_flags().is_none_or(|f| f.allows_scripts())
    }

    /// Whether it may have the reader answer something before it goes on.
    #[must_use]
    pub fn asks_the_reader(&self) -> bool {
        let flags = self.set.sandbox_flags();
        flags.is_none_or(|f| f.allows(SandboxAllow::Modals))
    }

    /// Whether an address that reaches nothing (`data:`, `blob:`) may be used as this.
    #[must_use]
    pub fn allows_inside(&self, key: &str, kind: RequestKind) -> bool {
        let url = if px_websec::data_url::is_data_url(key) {
            "data:,"
        } else {
            key
        };
        self.set.is_empty() || self.allows(url, kind, "", None, true)
    }

    /// Whether the page at `document` may have what is at an address in an `<object>` or an
    /// `<embed>` (`object-src`). The network is only asked for a picture, or for a page.
    #[must_use]
    pub fn allows_embedded(&self, key: &str, document: Option<&str>) -> bool {
        if document.is_none() || px_websec::data_url::is_data_url(key) {
            return self.allows_inside(key, RequestKind::Object);
        }
        let document = document.unwrap_or_default();
        self.set.is_empty() || self.allows(key, RequestKind::Object, document, None, true)
    }

    /// Whether what `<meta>` elements say lets the page at `document` ask for `url`. What
    /// the site said with the page is for the network to check.
    #[must_use]
    pub fn may_ask(
        &self,
        url: &str,
        kind: RequestKind,
        document: &str,
        nonce: Option<&str>,
        parsed: bool,
    ) -> bool {
        !self.own || self.allows(url, kind, document, nonce, parsed)
    }

    fn allows(
        &self,
        url: &str,
        kind: RequestKind,
        document: &str,
        nonce: Option<&str>,
        parsed: bool,
    ) -> bool {
        let Some(url) = CspUrl::parse(url) else {
            return false;
        };
        let options = RequestOptions {
            nonce,
            integrity: &[],
            parser_inserted: parsed,
            redirect_count: 0,
        };
        let own = Origin::from_url_str(document);
        !self
            .set
            .check_request(kind, &url, &own, &options)
            .is_blocked()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_with_no_policy_may_use_what_it_has() {
        let r = Rules::read("");
        assert!(r.allows_style("a{}", None) && r.allows_script("1", None));
        assert!(
            r.allows_eval() && r.runs_scripts() && r.allows_inside("data:,a", RequestKind::Image)
        );
    }

    #[test]
    fn a_nonce_lets_one_script_run_and_a_handler_not() {
        let r = Rules::read("script-src 'nonce-abc'; img-src 'self'");
        assert!(r.allows_script("1", Some("abc")));
        assert!(!r.allows_script("1", Some("other")) && !r.allows_script("1", None));
        assert!(!r.allows_handler("1") && !r.allows_address("1") && !r.allows_eval());
        assert!(r.allows_style("a{}", None));
        assert!(
            !r.allows_inside("data:,a", RequestKind::Image)
                && r.allows_inside("data:,a", RequestKind::Font)
        );
    }

    #[test]
    fn what_nobody_answers_for_is_forbidden() {
        let r = Rules::none_known();
        assert!(!r.allows_script("1", None) && !r.allows_style("a{}", None));
        assert!(!r.allows_inside("data:,a", RequestKind::Image));
    }

    #[test]
    fn a_meta_is_checked_here() {
        let page = "https://a.example/x";
        let mut r = Rules::read("img-src 'none'");
        let ask = |r: &Rules, u: &str| r.may_ask(u, RequestKind::Script, page, None, true);
        // The network's to say.
        assert!(ask(&r, "https://b.example/s.js"));
        r.add_meta("script-src 'self'");
        assert!(!ask(&r, "https://b.example/s.js"));
        assert!(ask(&r, "https://a.example/s.js"));
        let boxed = Rules::read("sandbox allow-forms");
        assert!(!boxed.runs_scripts());
        assert!(Rules::read("sandbox allow-scripts").runs_scripts());
        assert!(!Rules::read("sandbox allow-scripts").asks_the_reader());
        assert!(Rules::read("sandbox allow-modals").asks_the_reader());
    }
}
