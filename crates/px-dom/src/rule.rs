//! A rule of a stylesheet as text, in the parts that script has it in (CSSOM).
//!
//! `px-css` reads them and `px-script` changes them; this is what the two say it in.

/// What sort of rule it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleKind {
    Style,
    Import,
    Namespace,
    Media,
    Supports,
    Container,
    /// `@layer` with rules in it.
    Layer,
    StartingStyle,
    FontFace,
    Keyframes,
    Keyframe,
    Page,
    CounterStyle,
    /// Declarations that stand after a rule in a rule.
    Nested,
    /// One there is no more to know of than its text.
    Other,
}

/// A rule and what it is made of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    pub kind: RuleKind,
    /// What stands before its braces: selectors, a condition, a name. For an import its
    /// address and for a namespace its prefix.
    pub head: String,
    /// Its declarations. For an import its media, for a namespace its address.
    pub style: String,
    pub rules: Vec<Rule>,
    /// All of it, for one that is not made of the above.
    pub text: String,
}

impl RuleKind {
    /// Whether it holds rules that script can add to.
    #[must_use]
    pub fn is_group(self) -> bool {
        use RuleKind::*;
        matches!(
            self,
            Style | Media | Supports | Container | Layer | StartingStyle
        )
    }

    /// The text of a rule of this sort made of these parts (CSSOM, "serialize a CSS
    /// rule"); `None` for one that has a text of its own.
    #[must_use]
    pub fn write(self, head: &str, style: &str, rules: &[String]) -> Option<String> {
        let at = match self {
            RuleKind::Style | RuleKind::Keyframe => "",
            RuleKind::Media => "@media",
            RuleKind::Supports => "@supports",
            RuleKind::Container => "@container",
            RuleKind::Layer => "@layer",
            RuleKind::StartingStyle => "@starting-style",
            RuleKind::Keyframes => "@keyframes",
            RuleKind::Nested => return Some(style.to_owned()),
            _ => return None,
        };
        let mut out = String::from(at);
        for word in [head, "{"] {
            if !out.is_empty() && !word.is_empty() {
                out.push(' ');
            }
            out.push_str(word);
        }
        if rules.is_empty() && matches!(self, RuleKind::Style | RuleKind::Keyframe) {
            if !style.is_empty() {
                out.push(' ');
                out.push_str(style);
            }
            out.push_str(" }");
            return Some(out);
        }
        for line in Some(style)
            .into_iter()
            .filter(|s| !s.is_empty())
            .chain(rules.iter().map(|r| &**r))
        {
            out.push_str("\n  ");
            out.push_str(&line.replace('\n', "\n  "));
        }
        out.push_str("\n}");
        Some(out)
    }
}
