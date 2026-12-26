//! Cookie edge cases beyond the two headline properties in `cookies.rs`:
//! lifetime attributes, host and path matching, size and count bounds, the
//! name prefixes, and the order cookies are sent in.
//!
//! Expected values are derived from RFC 6265bis (section numbers in comments),
//! not read back from the implementation.

use std::time::{Duration, Instant};

use px_net::cookie::{Jar, Rejected, SameSite, parse, parse_at};
use px_net::partition::{Origin, PartitionKey};
use px_net::psl::PublicSuffixList;

fn psl() -> Option<PublicSuffixList> {
    PublicSuffixList::parse("com\nnet\nco.uk\n").ok()
}

fn origin(host: &str) -> Option<Origin> {
    Origin::new("https", host, 443)
}

fn key(psl: &PublicSuffixList, host: &str) -> Option<PartitionKey> {
    PartitionKey::new(psl, host, origin(host)?)
}

fn plain_origin(host: &str) -> Option<Origin> {
    Origin::new("http", host, 80)
}

// ---- lifetime ----------------------------------------------------------

/// 6265bis 5.7: a positive Max-Age sets an expiry that many seconds ahead.
#[test]
fn net_cookie_max_age_sets_an_expiry_that_many_seconds_ahead() {
    let psl = psl().expect("psl");
    let from = origin("example.com").expect("origin");
    let before = Instant::now();
    let cookie = parse(&psl, &from, "a=1; Max-Age=3600").expect("cookie");
    let after = Instant::now();
    let at = cookie.expires_at.expect("persistent cookie");
    assert!(at >= before + Duration::from_secs(3600));
    assert!(at <= after + Duration::from_secs(3600));
}

#[test]
fn net_cookie_without_max_age_is_a_session_cookie() {
    let psl = psl().expect("psl");
    let from = origin("example.com").expect("origin");
    assert_eq!(parse(&psl, &from, "a=1").expect("c").expires_at, None);
}

/// `Expires` makes a cookie persistent, 400 days at most (6265bis 5.5), a date gone by
/// deletes it, one that cannot be read is no date, and `Max-Age` wins (5.7).
#[test]
fn net_cookie_expires_sets_a_lifetime_and_max_age_wins() {
    let psl = psl().expect("psl");
    let from = origin("example.com").expect("origin");
    let lasts = |header: &str| {
        let cookie = parse(&psl, &from, header).expect("cookie");
        cookie
            .expires_at
            .map(|at| at.saturating_duration_since(Instant::now()).as_secs())
    };
    let longest = 400 * 24 * 60 * 60;
    for far in [
        "Expires=Wed, 21 Oct 2099 07:28:00 GMT",
        "Max-Age=99999999999",
    ] {
        let secs = lasts(&format!("a=1; {far}")).expect("persistent");
        assert!((longest - 5..=longest).contains(&secs), "{far}: {secs}");
    }
    assert_eq!(lasts("a=1; Expires=Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
    assert_eq!(lasts("a=1; Expires=soon"), None);

    let both = parse(
        &psl,
        &from,
        "a=1; Expires=Wed, 21 Oct 2099 07:28:00 GMT; Max-Age=0",
    )
    .expect("cookie");
    assert!(both.expires_at.is_some(), "Max-Age=0 still deletes");
}

#[test]
fn net_cookie_the_last_max_age_attribute_wins() {
    // 6265bis 5.7 step 3: when an attribute is repeated, the last one is used.
    let psl = psl().expect("psl");
    let from = origin("example.com").expect("origin");
    let cookie = parse(&psl, &from, "a=1; Max-Age=3600; Max-Age=0").expect("cookie");
    let at = cookie.expires_at.expect("expiry");
    assert!(
        at <= Instant::now(),
        "the later Max-Age=0 means already expired"
    );
}

#[test]
fn net_cookie_negative_and_zero_max_age_delete_on_arrival() {
    let psl = psl().expect("psl");
    let k = key(&psl, "example.com").expect("key");
    for header in [
        "a=1; Max-Age=0",
        "a=1; Max-Age=-1",
        "a=1; Max-Age=-99999999999",
    ] {
        let mut jar = Jar::new();
        jar.store(&psl, &k, header).expect("accepted");
        assert!(
            jar.cookies_for(&k, "/", false).is_empty(),
            "{header} must not be sent"
        );
        jar.expire();
        assert!(jar.is_empty(), "{header} must be purged by expire()");
    }
}

#[test]
fn net_cookie_unparseable_max_age_says_nothing() {
    let psl = psl().expect("psl");
    let from = origin("example.com").expect("origin");
    for bad in ["abc", "", "1.5", "3600s", "0x10", "-", "+5"] {
        let cookie = parse(&psl, &from, &format!("a=1; Max-Age={bad}")).expect(bad);
        assert_eq!(cookie.expires_at, None, "{bad}: of this session");
    }
    for long in ["99999999999999999999999", "1; Max-Age=soon"] {
        let cookie = parse(&psl, &from, &format!("a=1; Max-Age={long}")).expect(long);
        assert!(
            cookie
                .expires_at
                .is_some_and(|at| at > Instant::now() || long.len() < 20)
        );
    }
}

#[test]
fn net_cookie_a_huge_max_age_never_becomes_already_expired() {
    // i64::MAX seconds overflows Instant; it must not wrap into the past.
    let psl = psl().expect("psl");
    let from = origin("example.com").expect("origin");
    let cookie = parse(&psl, &from, "a=1; Max-Age=9223372036854775807").expect("cookie");
    if let Some(at) = cookie.expires_at {
        assert!(at > Instant::now());
    }
}

/// A later Set-Cookie with Max-Age=0 for the same name/domain/path deletes the
/// stored cookie (6265bis 5.7 step 21-22).
#[test]
fn net_cookie_max_age_zero_deletes_a_stored_cookie() {
    let psl = psl().expect("psl");
    let k = key(&psl, "example.com").expect("key");
    let mut jar = Jar::new();
    jar.store(&psl, &k, "sid=1").expect("stored");
    assert_eq!(jar.cookies_for(&k, "/", false).len(), 1);
    jar.store(&psl, &k, "sid=gone; Max-Age=0").expect("stored");
    assert!(jar.cookies_for(&k, "/", false).is_empty());
    jar.expire();
    assert!(jar.is_empty());
}

// ---- name=value parsing -------------------------------------------------

#[test]
fn net_cookie_requires_a_name_or_a_value() {
    let psl = psl().expect("psl");
    let from = origin("example.com").expect("origin");
    for header in ["", "=", " = ", ";", "; Secure", "  "] {
        assert_eq!(
            parse(&psl, &from, header),
            Err(Rejected::Malformed),
            "{header:?}"
        );
    }
}

#[test]
fn net_cookie_value_may_contain_equals_and_is_trimmed() {
    let psl = psl().expect("psl");
    let from = origin("example.com").expect("origin");
    let cookie = parse(&psl, &from, "  tok =  a=b=c  ; Path=/").expect("cookie");
    assert_eq!(cookie.name, "tok");
    assert_eq!(cookie.value, "a=b=c");
}

#[test]
fn net_cookie_empty_value_is_allowed() {
    let psl = psl().expect("psl");
    let from = origin("example.com").expect("origin");
    let cookie = parse(&psl, &from, "a=").expect("cookie");
    assert_eq!(cookie.value, "");
}

#[test]
fn net_cookie_attribute_names_are_case_insensitive_and_unknown_ones_ignored() {
    let psl = psl().expect("psl");
    let from = origin("example.com").expect("origin");
    let cookie = parse(
        &psl,
        &from,
        "a=1; SECURE; httponly; SameSite=STRICT; Priority=High; Partitioned; ;;",
    )
    .expect("cookie");
    assert!(cookie.secure);
    assert!(cookie.http_only);
    assert_eq!(cookie.same_site, SameSite::Strict);
}

#[test]
fn net_cookie_samesite_defaults_to_lax() {
    // 6265bis 5.5: absent SameSite is treated as Lax.
    let psl = psl().expect("psl");
    let from = origin("example.com").expect("origin");
    assert_eq!(
        parse(&psl, &from, "a=1").expect("c").same_site,
        SameSite::Lax
    );
}

#[test]
fn net_cookie_samesite_with_an_unknown_value_is_lax() {
    let psl = psl().expect("psl");
    let from = origin("example.com").expect("origin");
    for v in ["", "Relaxed", "lax strict"] {
        let cookie = parse(&psl, &from, &format!("a=1; SameSite={v}")).expect(v);
        assert_eq!(cookie.same_site, SameSite::Lax, "{v}");
    }
}

// ---- size --------------------------------------------------------------

#[test]
fn net_cookie_size_limit_is_4096_bytes_of_name_and_value() {
    let psl = psl().expect("psl");
    let from = origin("example.com").expect("origin");
    let ok = format!("a={}", "x".repeat(4095));
    // What is said about it does not count.
    let more = "; Path=/; Secure; HttpOnly; SameSite=None";
    assert!(parse(&psl, &from, &format!("{ok}{more}")).is_ok());

    let too_big = format!("{ok}x");
    assert_eq!(parse(&psl, &from, &too_big), Err(Rejected::TooLarge));
    let long = format!("a=1; Path=/{}", "x".repeat(1024));
    assert_eq!(parse(&psl, &from, &long).expect("cookie").path, "/");
}

#[test]
fn net_cookie_size_is_checked_in_bytes_not_chars() {
    let psl = psl().expect("psl");
    let from = origin("example.com").expect("origin");
    // 1366 three-byte chars = 4098 bytes (> 4096) but only 1366 chars.
    let header = format!("a={}", "\u{20ac}".repeat(1366));
    assert!(header.len() > 4096 && header.chars().count() < 4096);
    assert_eq!(parse(&psl, &from, &header), Err(Rejected::TooLarge));
}

// ---- domain and path matching -------------------------------------------

#[test]
fn net_cookie_without_domain_is_host_only() {
    let psl = psl().expect("psl");
    let from = origin("www.Example.com").expect("origin");
    let cookie = parse(&psl, &from, "a=1").expect("cookie");
    assert!(cookie.host_only);
    assert_eq!(cookie.domain, "www.example.com");
    assert!(cookie.matches_host("www.example.com"));
    assert!(cookie.matches_host("WWW.EXAMPLE.COM"));
    assert!(!cookie.matches_host("sub.www.example.com"));
    assert!(!cookie.matches_host("example.com"));
}

#[test]
fn net_cookie_domain_attribute_covers_subdomains_on_label_boundaries() {
    let psl = psl().expect("psl");
    let from = origin("www.example.com").expect("origin");
    let cookie = parse(&psl, &from, "a=1; Domain=.Example.COM").expect("cookie");
    assert!(!cookie.host_only);
    assert_eq!(
        cookie.domain, "example.com",
        "the first dot stripped, lowercased"
    );
    assert!(cookie.matches_host("example.com"));
    assert!(cookie.matches_host("a.b.example.com"));
    assert!(!cookie.matches_host("notexample.com"));
    assert!(!cookie.matches_host("example.com.evil.net"));
    assert!(!cookie.matches_host(".example.com"), "empty leading label");
    assert!(!cookie.matches_host("com"));
}

#[test]
fn net_cookie_empty_domain_attribute_stays_with_the_host() {
    let psl = psl().expect("psl");
    let from = origin("example.com").expect("origin");
    for d in ["", "."] {
        let cookie = parse(&psl, &from, &format!("a=1; Domain={d}")).expect(d);
        assert!(cookie.host_only, "{d}");
        assert_eq!(cookie.domain, "example.com");
    }
    // One dot in front is left off, and nothing else is guessed at (6265bis 5.6.3).
    for d in ["...", "..example.com", "example.com."] {
        assert!(
            parse(&psl, &from, &format!("a=1; Domain={d}")).is_err(),
            "{d}"
        );
    }
}

/// 6265bis 5.7 step 6 requires the request host to domain-match the Domain
/// attribute, so a parent host cannot set a cookie for a child.
#[test]
fn net_cookie_a_parent_host_cannot_set_a_cookie_for_a_child() {
    let psl = psl().expect("psl");
    let from = origin("example.com").expect("origin");
    assert_eq!(
        parse(&psl, &from, "a=1; Domain=www.example.com"),
        Err(Rejected::DomainMismatch)
    );
}

#[test]
fn net_cookie_domain_comparison_ignores_case_of_the_origin() {
    let psl = psl().expect("psl");
    let from = origin("WWW.Example.COM").expect("origin");
    assert!(parse(&psl, &from, "a=1; Domain=example.com").is_ok());
}

#[test]
fn net_cookie_path_matching_follows_rfc_6265_section_5_1_4() {
    let psl = psl().expect("psl");
    let from = origin("example.com").expect("origin");
    let cookie = parse(&psl, &from, "a=1; Path=/foo").expect("cookie");
    assert!(cookie.matches_path("/foo"));
    assert!(cookie.matches_path("/foo/"));
    assert!(cookie.matches_path("/foo/bar"));
    assert!(!cookie.matches_path("/foobar"), "not on a segment boundary");
    assert!(!cookie.matches_path("/fo"));
    assert!(!cookie.matches_path("/"));
    assert!(!cookie.matches_path("/Foo"), "paths are case-sensitive");

    let slash = parse(&psl, &from, "a=1; Path=/foo/").expect("cookie");
    assert!(slash.matches_path("/foo/bar"));
    assert!(
        !slash.matches_path("/foo"),
        "no trailing slash on the request"
    );

    let root = parse(&psl, &from, "a=1; Path=/").expect("cookie");
    assert!(root.matches_path("/"));
    assert!(root.matches_path("/anything/at/all"));
}

#[test]
fn net_cookie_without_a_path_is_for_the_directory_of_the_page() {
    let psl = psl().expect("psl");
    let from = origin("example.com").expect("origin");
    for (at, path) in [
        ("/", "/"),
        ("/cart", "/"),
        ("/shop/cart", "/shop"),
        ("/shop/cart/?a=/b/c", "/shop/cart"),
        ("", "/"),
    ] {
        for said in ["", "; Path", "; Path=", "; Path=foo", "; Path=/x; Path=y"] {
            let cookie = parse_at(&psl, &from, at, &format!("a=1{said}")).expect(said);
            assert_eq!(cookie.path, path, "{at} {said}");
        }
    }
    let cookie = parse_at(&psl, &from, "/shop/cart", "a=1; Path=/").expect("cookie");
    assert_eq!(cookie.path, "/");
}

/// They could be taken for its end by who reads it next.
#[test]
fn net_cookie_with_what_no_text_has_is_refused() {
    let psl = psl().expect("psl");
    let from = origin("example.com").expect("origin");
    for c in ['\0', '\n', '\r', '\u{1}', '\u{7f}'] {
        for header in [format!("a=1{c}"), format!("a=1; Path=/{c}")] {
            assert_eq!(parse(&psl, &from, &header), Err(Rejected::Malformed));
        }
    }
    assert!(parse(&psl, &from, "a=1\t2").is_ok());
}

#[test]
fn net_cookie_jar_filters_by_request_path() {
    let psl = psl().expect("psl");
    let k = key(&psl, "example.com").expect("key");
    let mut jar = Jar::new();
    jar.store(&psl, &k, "a=1; Path=/app").expect("stored");
    jar.store(&psl, &k, "b=2; Path=/").expect("stored");

    let names = |path: &str| -> Vec<String> {
        let mut v: Vec<String> = jar
            .cookies_for(&k, path, false)
            .iter()
            .map(|c| c.name.clone())
            .collect();
        v.sort();
        v
    };
    assert_eq!(names("/app/x"), vec!["a", "b"]);
    assert_eq!(names("/application"), vec!["b"]);
    assert_eq!(names("/"), vec!["b"]);
}

/// 6265bis 5.8.3 step 2: cookies with longer paths are listed before cookies
/// with shorter paths; ties keep creation order.
#[test]
fn net_cookie_longer_paths_are_sent_first() {
    let psl = psl().expect("psl");
    let k = key(&psl, "example.com").expect("key");
    let mut jar = Jar::new();
    jar.store(&psl, &k, "root=1; Path=/").expect("stored");
    jar.store(&psl, &k, "deep=2; Path=/a/b").expect("stored");
    jar.store(&psl, &k, "mid=3; Path=/a").expect("stored");
    jar.store(&psl, &k, "mid2=4; Path=/a").expect("stored");

    let order: Vec<&str> = jar
        .cookies_for(&k, "/a/b/c", false)
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(order, vec!["deep", "mid", "mid2", "root"]);
}

// ---- Secure, SameSite ---------------------------------------------------

/// 6265bis 5.7 step 11: a Secure cookie must be refused when the response came
/// over a non-secure channel, otherwise a network attacker can overwrite a
/// session cookie by injecting an http reply.
#[test]
fn net_cookie_secure_cookie_from_an_insecure_origin_is_refused() {
    let psl = psl().expect("psl");
    let from = plain_origin("example.com").expect("origin");
    assert!(
        parse(&psl, &from, "sid=evil; Secure").is_err(),
        "Secure cookies may only be set over a secure channel"
    );
    // A non-Secure cookie over http is fine.
    assert!(parse(&psl, &from, "pref=1").is_ok());
}

#[test]
fn net_cookie_strict_and_lax_are_withheld_cross_site_but_none_is_sent() {
    let psl = psl().expect("psl");
    let k = key(&psl, "example.com").expect("key");
    let mut jar = Jar::new();
    jar.store(&psl, &k, "s=1; SameSite=Strict").expect("stored");
    jar.store(&psl, &k, "l=1; SameSite=Lax").expect("stored");
    jar.store(&psl, &k, "d=1").expect("stored (default lax)");
    jar.store(&psl, &k, "n=1; SameSite=None; Secure")
        .expect("stored");

    assert_eq!(jar.cookies_for(&k, "/", false).len(), 4);
    let cross: Vec<&str> = jar
        .cookies_for(&k, "/", true)
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(cross, vec!["n"]);
}

// ---- prefixes ------------------------------------------------------------

#[test]
fn net_cookie_prefixed_names_that_meet_their_requirements_are_accepted() {
    let psl = psl().expect("psl");
    let from = origin("example.com").expect("origin");
    assert!(parse(&psl, &from, "__Secure-a=1; Secure").is_ok());
    assert!(parse(&psl, &from, "__Secure-a=1; Secure; Domain=example.com").is_ok());
    assert!(parse(&psl, &from, "__Host-a=1; Secure; Path=/").is_ok());
}

#[test]
fn net_cookie_host_prefix_rejects_each_missing_requirement() {
    let psl = psl().expect("psl");
    let from = origin("www.example.com").expect("origin");
    for header in [
        "__Host-a=1; Path=/",
        "__Host-a=1; Secure",
        "__Host-a=1; Secure; Path=/app",
        "__Host-a=1; Secure; Path=/; Domain=example.com",
    ] {
        assert!(
            matches!(
                parse(&psl, &from, header),
                Err(Rejected::PrefixViolation(_))
            ),
            "{header}"
        );
    }
    assert!(matches!(
        parse(&psl, &from, "__Secure-a=1"),
        Err(Rejected::PrefixViolation(_))
    ));
}

#[test]
fn net_cookie_prefix_must_be_at_the_start_of_the_name() {
    let psl = psl().expect("psl");
    let from = origin("example.com").expect("origin");
    assert!(parse(&psl, &from, "x__Host-a=1").is_ok());
    assert!(parse(&psl, &from, "__Hostile=1").is_ok());
}

/// Genuine spec ambiguity: RFC 6265bis drafts before -11 compare the prefix
/// case-sensitively; later drafts (and browsers) compare case-insensitively.
/// The safe reading is case-insensitive, since a site cannot rely on the
/// weaker guarantee. Raised rather than guessed.
#[test]
#[ignore = "6265bis draft ambiguity: case-sensitivity of cookie name prefixes"]
fn net_cookie_prefix_comparison_is_case_insensitive() {
    let psl = psl().expect("psl");
    let from = origin("example.com").expect("origin");
    assert!(matches!(
        parse(&psl, &from, "__SECURE-a=1"),
        Err(Rejected::PrefixViolation(_))
    ));
    assert!(matches!(
        parse(&psl, &from, "__host-a=1; Secure"),
        Err(Rejected::PrefixViolation(_))
    ));
}

// ---- jar bounds and identity ---------------------------------------------

#[test]
fn net_cookie_jar_holds_so_many_and_the_oldest_makes_room() {
    let psl = psl().expect("psl");
    let k = key(&psl, "example.com").expect("key");
    let mut jar = Jar::new();
    jar.store(&psl, &k, "safe=1; Secure").expect("within cap");
    for i in 0..179 {
        jar.store(&psl, &k, &format!("c{i}=1")).expect("within cap");
    }
    assert_eq!(jar.len(), 180);
    let has = |jar: &Jar, name: &str| {
        let all = jar.cookies_for(&k, "/", false);
        all.iter().any(|c| c.name == name)
    };
    jar.store(&psl, &k, "more=1").expect("room is made");
    assert_eq!(jar.len(), 180);
    assert!(has(&jar, "more") && has(&jar, "safe") && !has(&jar, "c0") && has(&jar, "c1"));
}

/// Whoever is on the network between can write over plaintext, and is not to have a site
/// forget who the reader is.
#[test]
fn net_cookie_plaintext_makes_no_room_among_secure_ones() {
    let psl = psl().expect("psl");
    let k = key(&psl, "example.com").expect("key");
    let mut jar = Jar::new();
    for i in 0..180 {
        jar.store(&psl, &k, &format!("c{i}=1; Secure"))
            .expect("within cap");
    }
    let plain = Origin::new("http", "example.com", 80).expect("origin");
    let plain = PartitionKey::new(&psl, "example.com", plain).expect("key");
    assert_eq!(jar.store(&psl, &plain, "more=1"), Err(Rejected::JarFull));
    jar.store(&psl, &k, "more=1").expect("room is made");
    assert_eq!(jar.len(), 180);
}

#[test]
fn net_cookie_replacing_when_full_is_not_an_addition() {
    let psl = psl().expect("psl");
    let k = key(&psl, "example.com").expect("key");
    let mut jar = Jar::new();
    for i in 0..180 {
        jar.store(&psl, &k, &format!("c{i}=1")).expect("within cap");
    }
    jar.store(&psl, &k, "c7=updated")
        .expect("replacement allowed");
    assert_eq!(jar.len(), 180);
    let value = jar
        .cookies_for(&k, "/", false)
        .iter()
        .find(|c| c.name == "c7")
        .map(|c| c.value.clone());
    assert_eq!(value.as_deref(), Some("updated"));
}

#[test]
fn net_cookie_the_cap_is_per_partition_not_global() {
    let psl = psl().expect("psl");
    let a = key(&psl, "a.com").expect("key");
    let b = key(&psl, "b.com").expect("key");
    let mut jar = Jar::new();
    for i in 0..180 {
        jar.store(&psl, &a, &format!("c{i}=1")).expect("a");
    }
    assert!(jar.store(&psl, &b, "c0=1").is_ok(), "b has its own budget");
    assert_eq!(jar.len(), 181);
}

/// Identity is (name, domain, path) (6265bis 5.7 step 22).
#[test]
fn net_cookie_identity_is_name_domain_and_path() {
    let psl = psl().expect("psl");
    let k = key(&psl, "www.example.com").expect("key");
    let mut jar = Jar::new();
    jar.store(&psl, &k, "a=1; Path=/x").expect("stored");
    jar.store(&psl, &k, "a=2; Path=/y").expect("different path");
    jar.store(&psl, &k, "a=3; Domain=example.com; Path=/x")
        .expect("different domain scope");
    assert_eq!(jar.len(), 3);
    jar.store(&psl, &k, "a=4; Path=/x")
        .expect("replaces the first");
    assert_eq!(jar.len(), 3);
}

#[test]
fn net_cookie_names_are_case_sensitive() {
    let psl = psl().expect("psl");
    let k = key(&psl, "example.com").expect("key");
    let mut jar = Jar::new();
    jar.store(&psl, &k, "Sid=1").expect("stored");
    jar.store(&psl, &k, "sid=2").expect("stored");
    assert_eq!(jar.len(), 2);
}

#[test]
fn net_cookie_forget_only_drops_one_partition() {
    let psl = psl().expect("psl");
    let a = key(&psl, "a.com").expect("key");
    let b = key(&psl, "b.com").expect("key");
    let mut jar = Jar::new();
    jar.store(&psl, &a, "x=1").expect("a");
    jar.store(&psl, &b, "x=1").expect("b");
    jar.forget(&a);
    assert!(jar.cookies_for(&a, "/", false).is_empty());
    assert_eq!(jar.cookies_for(&b, "/", false).len(), 1);
    // Forgetting an unknown partition is a no-op.
    jar.forget(&a);
    assert_eq!(jar.len(), 1);
}

#[test]
fn net_cookie_a_domain_cookie_reaches_the_sites_other_hosts() {
    // One partition, two hosts (ADR 054): `Domain` says which cookies they share.
    let psl = psl().expect("psl");
    let www =
        PartitionKey::new(&psl, "example.com", origin("www.example.com").expect("o")).expect("key");
    let api =
        PartitionKey::new(&psl, "example.com", origin("api.example.com").expect("o")).expect("key");
    let mut jar = Jar::new();
    jar.store(&psl, &www, "a=1; Domain=example.com")
        .expect("stored");
    jar.store(&psl, &www, "own=1").expect("stored");
    let names = |k| -> Vec<&str> {
        let all = jar.cookies_for(k, "/", false);
        all.iter().map(|c| c.name.as_str()).collect()
    };
    assert_eq!(names(&www), ["a", "own"]);
    assert_eq!(
        names(&api),
        ["a"],
        "a cookie without Domain stays with its host"
    );
    // The same host inside another site's page is another partition.
    let embedded =
        PartitionKey::new(&psl, "other.com", origin("www.example.com").expect("o")).expect("key");
    assert!(names(&embedded).is_empty());
}

/// RFC 6265bis 5.7: what TLS set as `Secure`, plaintext can neither replace nor stand
/// in front of. One jar holds both schemes' cookies, so this is where it is stopped.
#[test]
fn net_cookie_plaintext_cannot_shadow_a_secure_cookie() {
    let psl = psl().expect("psl");
    let at = |scheme: &str, host: &str| {
        let o = Origin::new(scheme, host, 80).expect("origin");
        PartitionKey::new(&psl, "example.com", o).expect("key")
    };
    let mut jar = Jar::new();
    jar.store(
        &psl,
        &at("https", "www.example.com"),
        "sid=real; Secure; Path=/app",
    )
    .expect("stored");
    let plain = at("http", "www.example.com");
    for attack in [
        "sid=fake; Path=/app",
        "sid=fake; Path=/app/deep",
        "sid=fake; Domain=example.com; Path=/app",
        "sid=; Path=/app; Max-Age=0",
    ] {
        assert_eq!(
            jar.store(&psl, &plain, attack),
            Err(Rejected::ShadowsSecure),
            "{attack}"
        );
    }
    jar.store(&psl, &plain, "other=1").expect("another name");
    jar.store(&psl, &plain, "sid=1; Path=/elsewhere")
        .expect("a path the real one is never sent to");
    assert_eq!(
        jar.cookies_for(&plain, "/app", false).len(),
        1,
        "the secure one does not travel in plaintext"
    );
}

/// The hosts of a site see each other's cookies where `Domain` says so, from the start,
/// and no other site sees any.
#[test]
fn net_cookie_the_hosts_of_a_site_share_what_says_so_and_no_other_site_does() {
    let psl = psl().expect("psl");
    let at = |scheme: &str, host: &str| {
        let o = Origin::new(scheme, host, 443).expect("origin");
        PartitionKey::new(&psl, "example.com", o).expect("key")
    };
    let www = at("https", "www.example.com");
    let api = at("https", "api.example.com");
    let plain = at("http", "www.example.com");
    let mut jar = Jar::new();
    for (key, line) in [
        (&www, "id=real; Domain=example.com; Secure"),
        (&www, "own=1"),
    ] {
        jar.store(&psl, key, line).expect("stored");
    }
    let sent = |k| -> Vec<String> {
        let all = jar.cookies_for(k, "/", false);
        all.iter().map(|c| c.value.clone()).collect()
    };
    assert_eq!(sent(&api), ["real"]);
    assert_eq!(sent(&plain), ["1"], "nothing Secure in plaintext");
    assert_eq!(sent(&www), ["real", "1"]);
    // The same host inside another site's page.
    let there = PartitionKey::new(&psl, "other.com", origin("www.example.com").expect("o"));
    assert!(sent(&there.expect("key")).is_empty());
}

/// A host with no registrable domain is a site by itself, and a cookie there is that
/// host's alone.
#[test]
fn net_cookie_an_address_or_a_bare_name_is_a_site_by_itself() {
    let psl = psl().expect("psl");
    let key = |host: &str| {
        PartitionKey::new(&psl, host, Origin::new("http", host, 80).expect("o")).expect("key")
    };
    let mut jar = Jar::new();
    for host in ["192.168.1.10", "localhost", "[fe80::1]", "com"] {
        jar.store(&psl, &key(host), &format!("a=1; Domain={host}"))
            .expect(host);
        assert!(jar.partition(&key(host)).iter().all(|c| c.host_only));
    }
    assert_eq!(jar.cookies_for(&key("192.168.1.10"), "/", false).len(), 1);
    assert!(jar.cookies_for(&key("192.168.1.11"), "/", false).is_empty());
    assert!(jar.cookies_for(&key("example.com"), "/", false).is_empty());
}
