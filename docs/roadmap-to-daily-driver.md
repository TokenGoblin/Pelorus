# From today's main to a browser for every day

Written 2026-12-22 from the code, not from the phase percentages. "Finished" is the
Phase 23 gate in `docs/build-spec.md`: forty real sites green, thirty days of use
with no fallback, fifty tabs for a day with stable memory. This file orders the
work between here and there. Sizes are relative (S, M, L, XL); there are no dates.

## Where it is

`px-shell` is the program a person would run. It opens `http(s)` pages over
HTTP/1.1 with real TLS checks, HSTS, CSP, CORS and mixed-content rules, and draws
HTML and CSS: block, inline, flex, grid and table layout, web fonts, PNG,
GIF, JPEG, WebP and SVG, in tabs with back, forward and reload. Forms can be filled in and
sent. Scripts run, change the page (ADR 059) and fetch data for it (ADR 060).

In the shell today:

- **Every change styles, lays out and draws the whole page again** (step 13). What text
  measures is remembered, so a page of ten thousand elements takes about a tenth of a second;
  one that changes many times a second is still slow.
- **Cookies and history are remembered only if that is turned on.** Bookmarks are kept
  when they are made.
- **The network has the user's full rights.** Pages are read and drawn in sandboxed
  processes, one for each site in a tab (ADR 057). What fetches them, with TLS, HTTP and
  the cookies, is still in the window's process.
- `px-update` and `px-a11y` are libraries nobody calls. `px-mcp` is empty.

## The order

Script comes after the sandbox on purpose: running a page's code in the process that
owns the window and the user's files is the one thing not to do on the way.

### A. A good reader of pages that do not need scripts

| # | Work | Size |
|---|---|---|
| 1 | Page effects: `data:` URLs, gradients, shadows, opacity, outlines, border styles, `text-overflow`, `@import` (done) | S |
| 2 | Addresses: a bare `example.com`, `#fragment` links, `<base href>` (done) | S |
| 3 | Requests sites accept: `Accept`, a generic `User-Agent`, compressed responses (done) | M |
| 4 | Loading off the UI thread, connections reused, images in parallel, Stop works (done) | M |
| 5 | Scrolling: `position: fixed` and `sticky`, scrolling boxes inside a page (done) | M |
| 6 | Cookies that outlive a page load and the window, partitioned by site (done, as a switch that is off; ADR 054) | M |
| 7 | Forms: fields, focus, caret, typing, checkboxes, menus, submit (done; what is left is in `docs/backlog.md`) | L |
| 8 | Select and copy, find in page, zoom, the standard look of every element, other scripts and symbols, saving files, bookmarks, history, settings (done; what is left is in `docs/backlog.md`; ADR 056) | L |

### B. Safe enough to meet hostile pages

| # | Work | Size |
|---|---|---|
| 9 | Parse, style, lay out and paint in the sandboxed content process (done, ADR 057); network in its own | L |
| 10 | Content blocking and tracking protection switched on (`px-block`) (done, ADR 058) | S |

### C. Pages that are programs

| # | Work | Size |
|---|---|---|
| 11 | The DOM for scripts: the binding host, events, change the page and lay it out again (done, ADR 059; what is left is in `docs/backlog.md`) | XL |
| 12 | `window`, timers, `fetch`, storage, history, observers, modules, custom elements, shadow trees, stylesheet objects, XPath, the HTML element interfaces (done, ADR 059 to 062; what is left is in `docs/backlog.md`) | XL |
| 13 | Relayout of what changed instead of the whole page; script speed work in Boa | XL |
| 14 | Frames, each other site in its own process | L |
| 15 | WebP (done, ADR 063), then canvas; AVIF and video by decision | L |

### D. A product

| # | Work | Size |
|---|---|---|
| 16 | Signed updates and releases, Windows code signing (Phase 20; nothing ships before it) | M |
| 17 | The MCP subsystem, off by default (Phase 21) | M |
| 18 | Screen readers, input methods on Linux, high-DPI on Windows | L |
| 19 | Dark mode, animation, transforms, the long tail of CSS | L |
| 20 | The forty sites, fixed one at a time; then the thirty days | XL |

Of step 9 the network's own process is left. What the
network reads is parsed by safe code in the meantime.

12, 13 and 20 are most of the project. Servo and Ladybird have had paid teams on
the same work for years, and neither is a daily driver yet.

## What may never match a mainstream browser

- **Speed on heavy web apps.** No JIT is a settled decision (invariant 6): 10 to 50
  times slower script than Chrome. Mail, maps, office suites and dashboards will feel
  it most, and some will not be usable.
- **Protected video.** Netflix and the like need a licensed DRM module. A non-goal.
- **Video calls** (WebRTC), **WebGL** and **browser extensions**. Non-goals.
- **Sites that test for a known browser.** Some banks, shops and bot checks refuse
  anything they do not recognise, however correct it is.

The realistic aim is a private everyday browser for reading, searching, shopping and
ordinary logins, with another browser kept for the list above.

## Decisions that are the owner's

- The forty sites (`tests/compat/sites.toml`). `compat-list` stays red until they are
  named, and items 3 to 15 are ordered by guess until then. ADR 002 has the scheme
  for keeping them out of a public repository.
- Whether to ship EasyList and EasyPrivacy, and to fetch newer ones with the updates
  (ADR 058). The built-in list is short.
- Open decisions 3 (video), 6 (login partitioning), 9 (licence) and 10 (distribution)
  in the build spec, when their items come up.
