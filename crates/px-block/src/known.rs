//! The rules that come with the browser, and what they and the reader's exceptions make
//! of a request (ADR 058).

use std::sync::{Arc, OnceLock};

use px_websec::origin::{Origin, SiteResolver, Url};
use px_websec::referrer::ReferrerPolicy;

use crate::cname::check_cname_chain;
use crate::filter::{ResourceType, parse_list};
use crate::matcher::{Matcher, MatcherBuilder, Request, Verdict, check_request, is_third_party};
use crate::params::{TrackingParams, strip_tracking_params};
use crate::referrer::{ThirdPartyReferrer, tightened_policy};

/// The list, as text.
pub const TEXT: &str = include_str!("../lists/known.txt");

/// The one of trackers under the site's own name, as text.
pub const DISGUISED: &str = include_str!("../lists/disguised.txt");

/// What is kept from following the reader around.
pub struct Known {
    matcher: Matcher,
    params: TrackingParams,
}

impl std::fmt::Debug for Known {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Known({} rules)", self.matcher.len())
    }
}

impl Known {
    /// The rules that come with the browser. They are read once.
    #[must_use]
    pub fn built_in() -> Arc<Known> {
        static ALL: OnceLock<Arc<Known>> = OnceLock::new();
        Arc::clone(ALL.get_or_init(|| {
            Arc::new(Known {
                matcher: MatcherBuilder::new()
                    .add_list("known", parse_list(TEXT))
                    .add_list("disguised", parse_list(DISGUISED))
                    .build(),
                params: TrackingParams::default(),
            })
        }))
    }

    /// Whether a page of `page` is to do without what is at `url`.
    #[must_use]
    pub fn refuses(
        &self,
        page: &Origin,
        url: &Url,
        resource_type: ResourceType,
        sites: &dyn SiteResolver,
    ) -> bool {
        let request = Request {
            url,
            source_origin: Some(page),
            resource_type,
            is_third_party: is_third_party(url, Some(page), sites),
        };
        matches!(
            check_request(&self.matcher, &request),
            Verdict::Block { .. }
        )
    }

    /// Whether a page of `page` is to do without what is at `url` because its host is only
    /// another name for one of `names`, the names behind it in their order.
    #[must_use]
    pub fn refuses_behind(
        &self,
        page: &Origin,
        url: &Url,
        resource_type: ResourceType,
        names: &[String],
        sites: &dyn SiteResolver,
    ) -> bool {
        let request = Request {
            url,
            source_origin: Some(page),
            resource_type,
            is_third_party: is_third_party(url, Some(page), sites),
        };
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        check_cname_chain(&self.matcher, &request, &names, sites).should_block()
    }

    /// `url` without what was put in it to follow whoever goes there, if anything was.
    #[must_use]
    pub fn unmarked(&self, url: &Url) -> Option<Url> {
        strip_tracking_params(url, &self.params).map(|s| s.url)
    }

    /// Where a link leads that goes by way of whoever counts it (ADR 117).
    #[must_use]
    pub fn beyond(&self, url: &Url) -> Option<Url> {
        crate::between::beyond(url)
    }

    /// The referrer policy for a request to `url`, which tells another site no more than
    /// which site this is.
    #[must_use]
    pub fn referrer_policy(
        &self,
        page: &Origin,
        url: &Url,
        policy: ReferrerPolicy,
        sites: &dyn SiteResolver,
    ) -> ReferrerPolicy {
        let other = is_third_party(url, Some(page), sites);
        tightened_policy(policy, other, ThirdPartyReferrer::OriginOnly)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(h: &str) -> Option<String> {
        let mut parts: Vec<&str> = h.rsplit('.').take(2).collect();
        parts.reverse();
        Some(parts.join("."))
    }

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn every_line_of_the_list_is_a_rule_about_other_sites() {
        let list = parse_list(TEXT);
        let lines = TEXT
            .lines()
            .filter(|l| !l.is_empty() && !l.starts_with('!'));
        let lines: Vec<&str> = lines.collect();
        assert_eq!(list.rules.len(), lines.len());
        assert!(list.rules.iter().all(|r| r.third_party == Some(true)));
        let mut once = lines.clone();
        once.sort_unstable();
        once.dedup();
        assert_eq!(once.len(), lines.len(), "a line is there twice");
    }

    #[test]
    fn a_tracker_is_refused_to_others_and_not_to_itself() {
        let known = Known::built_in();
        let page = Origin::from_url(&url("https://news.test/"));
        let refuses =
            |page: &Origin, u: &str| known.refuses(page, &url(u), ResourceType::Image, &site);
        assert!(refuses(&page, "https://stats.g.doubleclick.net/r?x=1"));
        assert!(refuses(
            &page,
            "https://www.facebook.com/tr?id=1&ev=PageView"
        ));
        for fine in [
            "https://news.test/a.png",
            "https://notdoubleclick.net/a.png",
            "https://www.facebook.com/photo.png",
            "https://www.google.com/logo.png",
        ] {
            assert!(!refuses(&page, fine), "{fine}");
        }
        let own = Origin::from_url(&url("https://www.hotjar.com/"));
        assert!(!refuses(&own, "https://static.hotjar.com/logo.png"));
    }

    /// One that is asked for under the site's own name is known by how it is asked.
    #[test]
    fn a_tracker_under_the_sites_own_name_is_refused_too() {
        let list = parse_list(DISGUISED);
        let lines = DISGUISED.lines();
        let lines = lines.filter(|l| !l.is_empty() && !l.starts_with('!'));
        assert_eq!(list.rules.len(), lines.count());
        let known = Known::built_in();
        let page = Origin::from_url(&url("https://www.shop.test/"));
        let refuses = |u: &str| known.refuses(&page, &url(u), ResourceType::Image, &site);
        for bad in [
            "https://smetrics.shop.test/b/ss/shopprod/1/JS-2.22.0-LDQM/s51?AQB=1&ndh=1&AQE=1",
            "https://metrics.shop.test/b/ss/a,b/10/JS-2.9.0/s1",
            "https://metrics.shop.test/b/ss/a/5?x=1&AQB=1",
            "https://sstats.shop.test/id?d_visid_ver=5.2.0&d_fieldgroup=A",
            "https://data.shop.test/g/collect?v=2&tid=G-ABC123&gtm=45",
            "https://www.shop.test/collect?v=1&_v=j9&tid=UA-1-1",
            "https://tags.shop.test/gtm.js?id=GTM-ABC",
            "https://tags.shop.test/gtag/js?id=G-ABC&l=dataLayer",
            "https://capi.shop.test/tr?id=12&ev=PageView&dl=https",
        ] {
            assert!(refuses(bad), "{bad}");
        }
        for fine in [
            "https://www.shop.test/b/ss/shoes.jpg",
            "https://www.shop.test/id?d=1",
            "https://www.shop.test/api/collect?v=1&id=7",
            "https://www.shop.test/g/collect?v=2&store=5",
            "https://www.shop.test/js/gtm.js",
            "https://www.shop.test/tr?id=12",
        ] {
            assert!(!refuses(fine), "{fine}");
        }
    }

    #[test]
    fn a_link_loses_its_mark_and_nothing_else() {
        let known = Known::built_in();
        let of = |u: &str| known.unmarked(&url(u)).map(|u| u.serialize(false));
        assert_eq!(
            of("https://a.test/x?id=7&fbclid=abc&utm_source=mail#top").as_deref(),
            Some("https://a.test/x?id=7#top")
        );
        assert_eq!(of("https://a.test/x?id=7&source=mail"), None);
    }

    #[test]
    fn another_site_is_told_no_more_than_where_from() {
        let known = Known::built_in();
        let page = Origin::from_url(&url("https://a.test/"));
        let policy =
            |u: &str| known.referrer_policy(&page, &url(u), ReferrerPolicy::UnsafeUrl, &site);
        assert_eq!(policy("https://www.a.test/"), ReferrerPolicy::UnsafeUrl);
        assert_eq!(
            policy("https://b.test/"),
            ReferrerPolicy::StrictOriginWhenCrossOrigin
        );
    }
}
