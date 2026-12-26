# 136 — A script may wait for an answer

- **Status:** Accepted
- **Date:** 2026-12-26
- **Phase:** 8 (scripts and the network)
- **Invariants touched:** none
- **Dependencies:** none new

## Context

```js
const x = new XMLHttpRequest(); x.open('GET', '/stock/71', false); x.send();
show(x.responseText);
```

The `false` has `send` return with the answer. Nobody recommends it any more, and older shops do
it all the same: whether there is one left, what it costs to ship, the next step of a checkout.
Here it failed as if there was no network, and what came after it in the script was not done.

A page has always waited for the reader (`confirm`, ADR 083). The process waits with everything in
it, which is one site, and the window goes on.

## Decision

1. **`send` waits when it was asked to.** The process says `FromPage::Waits` with the number of
   what it needs, then what it needs, and hears nothing else until that is here.
2. **It goes past what the process has not taken in yet.** The window keeps what it says to a busy
   process until that has done the last. What is waited for is handed over at once.
3. **It ends.** After half a minute, when the reader stops the page or leaves it, or when the
   window is gone, `send` throws a `NetworkError`, as for a server that is not there.
4. **It is asked for as everything else a script asks for:** the page's own rules (`connect-src`),
   the same reading of other sites' answers, the same limits, trackers left out.
5. **The time does not count as the script's** for the watchdog (ADR 040).

6. **A script that sets a cookie and reads them waits too.** Until now it read back what it had
   written, also where the cookie was refused. Scripts look for how far up a domain they may set
   one (`com`, `shop.com`, `www.shop.com`) by whether it is there afterwards, and took the first,
   which nobody keeps: the reader's answer to a banner was gone with the page. It is asked once
   for each time that something was set in between.

`importScripts` stays as it is (ADR 075): it does without waiting.

## Alternatives rejected

**Failing, as before.** It is what the standard would like to come to, and no browser has done it.

**Going back to the start of the script when the answer is here,** as a worker does for
`importScripts`. What the script did until then to its page would be done twice.

## Consequences

- A site can hold up its own pages, as it can with a loop that does not end. Pages of other sites
  are in other processes.
- What a page of the same process said in the same task before the script ran is said after what
  the script waits for.

## Verification

- `crates/px-content/tests/framed.rs`:
  `sandbox_framed_a_script_waits_for_the_network_and_the_window_does_not`, and
  `sandbox_framed_a_script_reads_the_cookies_that_there_are`.
- `crates/px-content/src/bin/px-hostile.rs`: a process that says that it waits for what it never
  asked for.

This is wrong if anything but the pages of the site that asked stands still while it waits.
