//! What the browser says of itself, to a server and to a script alike. The two must agree:
//! a page that is told one thing and whose server is told another has learned something.

/// The user agent every request names: no product, version or system (ADR 001,
/// ADR 053). Changing it makes everyone who has updated tell themselves apart from
/// everyone who has not, so it does not follow releases.
pub const USER_AGENT: &str = "Mozilla/5.0";

/// The language every request asks for, whatever the system's own is: a language
/// list is one of the easier ways to tell people apart.
pub const ACCEPT_LANGUAGE: &str = "en-US,en;q=0.5";

/// The first of those, which is what a script is told.
pub const LANGUAGE: &str = "en-US";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_is_told_the_language_that_servers_are() {
        assert_eq!(ACCEPT_LANGUAGE.split(',').next(), Some(LANGUAGE));
    }
}
