//! What a server is told of a request by the browser and not by the page (Fetch Metadata
//! Request Headers): what it is for, how it is made, whether it comes from the site itself,
//! and whether the reader did something for it. A page cannot set any of them, so a site
//! can turn away what others make its readers send. See ADR 079.

use px_websec::cors::RequestMode;
use px_websec::mixed::is_url_potentially_trustworthy;
use px_websec::origin::{Origin, SiteResolver, Url, same_site};

use crate::secure::{Destination, FetchContext};

/// The word for what it is for.
fn dest(d: Destination) -> &'static str {
    match d {
        Destination::Navigation => "document",
        Destination::Iframe => "iframe",
        Destination::Script => "script",
        Destination::Style => "style",
        Destination::Image => "image",
        Destination::Font => "font",
        Destination::Audio => "audio",
        Destination::Video => "video",
        Destination::Track => "track",
        Destination::Object => "object",
        Destination::Embed => "embed",
        Destination::Worker => "worker",
        Destination::SharedWorker => "sharedworker",
        Destination::ServiceWorker => "serviceworker",
        Destination::Manifest => "manifest",
        Destination::Fetch
        | Destination::EventSource
        | Destination::WebSocket
        | Destination::Beacon
        | Destination::Prefetch => "empty",
    }
}

/// Where it comes from, seen from the last of the addresses that it goes by. One that has
/// been to another site on the way does not come from its own any more.
fn site(from: &Origin, by: &[Url], psl: &dyn SiteResolver) -> &'static str {
    let mut out = "same-origin";
    for url in by {
        let to = Origin::from_url(url);
        if from.same_origin(&to) {
            continue;
        }
        if from.is_opaque() || !same_site(from, &to, psl) {
            return "cross-site";
        }
        out = "same-site";
    }
    out
}

/// The headers for a request that goes by the addresses `by`, the last of which is asked
/// now. There are none for one that others could change on its way.
pub(crate) fn headers(
    ctx: &FetchContext,
    mode: RequestMode,
    by: &[Url],
    psl: &dyn SiteResolver,
) -> Vec<(String, String)> {
    let is_page = ctx.destination.is_navigation();
    let mut out: Vec<(&str, &str)> = Vec::new();
    if is_page {
        // Upgrade Insecure Requests, section 3.2.1.
        out.push(("Upgrade-Insecure-Requests", "1"));
    }
    if by.last().is_some_and(is_url_potentially_trustworthy) {
        let mode = match mode {
            _ if ctx.destination == Destination::WebSocket => "websocket",
            RequestMode::Navigate => "navigate",
            RequestMode::SameOrigin => "same-origin",
            RequestMode::NoCors => "no-cors",
            RequestMode::Cors => "cors",
        };
        let site = if ctx.by_user {
            "none"
        } else {
            site(&ctx.initiator, by, psl)
        };
        out.push(("Sec-Fetch-Site", site));
        out.push(("Sec-Fetch-Mode", mode));
        if is_page && (ctx.by_user || ctx.acted) {
            out.push(("Sec-Fetch-User", "?1"));
        }
        out.push(("Sec-Fetch-Dest", dest(ctx.destination)));
    }
    out.into_iter()
        .map(|(n, v)| (n.to_owned(), v.to_owned()))
        .collect()
}
