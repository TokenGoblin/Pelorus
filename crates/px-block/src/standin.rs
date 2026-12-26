//! What a page gets in place of a tracker's script that it waits for.
//!
//! Google tells sites to go on to the next page once a click has been counted: the link does
//! nothing by itself, and a function that is handed over with the count goes there. A script
//! that never comes never calls it, and the link is dead. So these say that it is done. They
//! count nothing, send nothing and keep nothing.
//!
//! They are ours, written from what the pages of Google for those who build sites say of the
//! functions. Nothing of the scripts that they stand for is in them.

use px_websec::origin::Url;

/// For `gtm.js` and `gtag/js`: whatever is handed over with an event is called, and what hides
/// the page until this is here (at most four seconds, by the site's own clock) is over.
const TAGS: &str = r"(function () {
  var own = document.currentScript, l = /[?&]l=([\w$]+)/.exec(own ? own.src : '');
  var name = l ? l[1] : 'dataLayer', list = window[name] = window[name] || [];
  if (list.counted) return;
  Object.defineProperty(list, 'counted', { value: true });
  function later(f) { setTimeout(function () { f(); }, 0); }
  var model = { get: function () {}, set: function () {}, reset: function () {} };
  function see(e) {
    if (typeof e === 'function') return later(function () { e.call(model); });
    if (!e || typeof e !== 'object') return;
    var more = e[2], f = e.eventCallback;
    if (e[0] === 'event' && more) f = more.event_callback;
    if (e[0] === 'get') f = e[3];
    if (typeof f === 'function') later(f);
  }
  var hide = list.hide, push = list.push;
  if (hide && typeof hide.end === 'function') hide.end();
  for (var i = 0; i < list.length; i++) see(list[i]);
  list.push = function () {
    var n = push.apply(list, arguments);
    for (var i = 0; i < arguments.length; i++) see(arguments[i]);
    return n;
  };
})();";

/// For `analytics.js`.
const COUNTER: &str = r"(function () {
  var name = window.GoogleAnalyticsObject || 'ga', old = window[name];
  function later(f) { setTimeout(function () { f(); }, 0); }
  function said(a) {
    var last = a[a.length - 1];
    if (a[1] === 'hitCallback' && typeof last === 'function') return later(last);
    if (last && typeof last.hitCallback === 'function') later(last.hitCallback);
  }
  var one = { get: function () {}, set: function () { said(arguments); },
              send: function () { said(arguments); } };
  function ga(f) {
    if (typeof f === 'function') return later(function () { f.call(window, one); });
    said(arguments);
  }
  ga.create = ga.getByName = function () { return one; };
  ga.getAll = function () { return [one]; };
  ga.remove = function () {};
  ga.loaded = true;
  window[name] = ga;
  var hide = window.dataLayer && window.dataLayer.hide;
  if (hide && typeof hide.end === 'function') hide.end();
  var q = old && old.q || [];
  for (var i = 0; i < q.length; i++) ga.apply(window, q[i]);
})();";

/// For Tealium's `utag.js`, whose functions shops call as something is pressed, with what to do
/// then.
const TEALIUM: &str = r"(function () {
  if (window.utag && window.utag.link) return;
  function said(data, f) { if (typeof f === 'function') setTimeout(function () { f(); }, 0); }
  function track(what, data, f) {
    if (what && typeof what === 'object') return said(what.data, what.cb);
    said(data, f);
  }
  window.utag = { link: said, view: said, track: track, data: window.utag_data || {},
                  cfg: {}, ext: {}, sender: {}, handler: {}, loader: {}, DB: function () {} };
})();";

/// The script to run in place of the one at `url`, which was refused.
#[must_use]
pub fn stand_in(url: &str) -> Option<&'static str> {
    let url = Url::parse(url)?;
    let path = url.path();
    let host = url.host()?.serialize();
    if path.ends_with("/gtm.js") || path.ends_with("/gtag/js") {
        return Some(TAGS);
    }
    if host.ends_with("tiqcdn.com") && path.ends_with("/utag.js") {
        return Some(TEALIUM);
    }
    let is_counter = host.ends_with("google-analytics.com") && path.ends_with("/analytics.js");
    is_counter.then_some(COUNTER)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_pages_wait_for_has_one() {
        for (url, has) in [
            (
                "https://www.googletagmanager.com/gtm.js?id=GTM-1",
                Some(TAGS),
            ),
            (
                "https://www.googletagmanager.com/gtag/js?id=G-1",
                Some(TAGS),
            ),
            ("https://tags.shop.test/gtm.js?id=GTM-1", Some(TAGS)),
            (
                "https://www.google-analytics.com/analytics.js",
                Some(COUNTER),
            ),
            (
                "https://tags.tiqcdn.com/utag/shop/main/prod/utag.js",
                Some(TEALIUM),
            ),
            ("https://shop.test/utag.js", None),
            ("https://shop.test/analytics.js", None),
            ("https://static.hotjar.com/c/hotjar-1.js", None),
            ("not an address", None),
        ] {
            assert_eq!(stand_in(url), has, "{url}");
        }
    }
}
