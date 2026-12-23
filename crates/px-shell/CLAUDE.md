# px-shell

The interim browser binary for Phase 18: the `px-ui` chrome in a `px-display`
window, with a real page rendered by our own engine in the content area.

Full specification: `docs/build-spec.md`. Root working agreement:
`/CLAUDE.md` — it applies here too; this file only adds what is local.

## Local invariants

- **Everything runs in one process.** Parse, style, layout, paint and raster
  happen in-process here, next to the window. That is a deliberate stand-in, not
  the architecture: the real split (a content process that never holds a display
  connection, the broker owning the window and the files, frames crossing IPC)
  is Phase 19 integration. Nothing here weakens a rule in another crate; no
  sandbox, IPC or broker code is touched or bypassed, and `px-content` still does
  not link `px-display` (`cargo tree -p px-content`).
- Network only through `px-net`. `https://` and `http://` addresses (argv, address
  bar, links on a web page) load via `px_net::browse`, which runs every request
  through `SecureFetcher` (partitioned state, HSTS, CSP, mixed content, CORS,
  referrer policy, SRI, redirect rules). This crate never opens a socket and has
  no TLS code; the symbol audit (`cargo xtask network`) keeps it so. Only the
  navigation, its `<link rel=stylesheet>` files and its pictures are fetched
  (`<img>`, `<picture>`/`<source>`, `srcset`, `background-image`; see
  `src/images.rs` for the selection rule and the caps: 64 images, 8 MiB each
  compressed, 8 Mpx and 192 MiB of pixels decoded). Pictures go through
  `Loader::image`, a `Destination::Image` fetch on the same secure path, and are
  decoded by `px-image` (PNG/APNG, GIF, JPEG, BMP, ICO; first frame only; WebP
  and SVG are refused). A picture that fails for any reason is skipped and the
  page shows its `alt` text. Web fonts (`@font-face` `url()` sources) are fetched
  too, by `Loader::font`: a CORS-mode request, so a cross-origin font needs
  `Access-Control-Allow-Origin`; at most 32 rules, 8 MiB each, a 3 s phase budget
  and a 100 ms one for `font-display: optional`; unwrapped (TrueType or CFF outlines in TTF/OTF, WOFF, WOFF2, or a collection's first face; ADR 052) and
  validated by `px-text`; a font that fails or arrives late is absent and text
  falls to the next family (ADR 050). `local()` sources are never read. Scripts,
  frames and forms are never requested and never run. Pictures are
  decoded by `px-image` (PNG/APNG, GIF, JPEG, BMP, ICO; first frame only; static
  SVG is drawn at its intrinsic size and loads nothing, ADR 049; WebP is refused).
  Inline `<svg>` elements are drawn too, from their own markup (`px_paint::svg`). A picture that fails for any reason is skipped and the
  page shows its `alt` text. Scripts, fonts, frames and forms are never
  requested and never run. Open connections live in
  `px_net::browse::WebSession` until the window closes. Cookies die with it
  too, unless the reader has turned on "Remember sites after closing" (ADR 054): `Net`
  opens the user's profile (`px_store::profile`) on the first web load or look at the
  settings, and with the switch off nothing is written, not even a directory. No profile
  to open, another window that has it and `--private` mean off, and the panel says so.
  Tests never name the user's own profile: `Net::default()` has none. There is no cache
  and no history store. A local page cannot link out to the web. Any
  failure shows `px-pages`' error page.
- A web page loads on a thread of its own (`src/loads.rs`), in-process; the content /
  network process split is Phase 19. The history changes when the page arrives and not
  before, so Stop leaves the tab as it was, and the address bar names a page that is
  not here yet only when the reader typed it. `Shell::poll` is where results come in;
  nothing else in the shell may wait for the network. A page is shown once its
  stylesheets are in and laid out again when its pictures and fonts are.
- Scrolling never lays out or paints anew: `Laid` holds a `px_paint::scene::Scene`, and a
  history entry holds the `Positions` of the page and of every box in it that was
  scrolled, by element. What is under the pointer is asked of the scene
  (`Laid::link_at`), which knows what covers what; never look a link up by its place on
  the unscrolled page. The page is laid out again when the window's height changes too:
  fixed boxes and `vh` depend on it.
- An address is a `nav::Target`: a location and a `#fragment`, kept apart because the
  fragment is never loaded or sent. History entries that differ only in the fragment
  share a document (`Entry::doc`), so moving between them scrolls and loads nothing.
  Text typed without a scheme is a web address over https (http for this machine) or
  refused; only the command line looks for a file by a relative name, so a file in the
  current directory can never stand in for a site. `file:` URLs that name another
  machine are refused, typed or linked. A web page's `<base href>` is honoured unless
  its `base-uri` policy refuses it; a local page's is ignored.
- A local page reads pictures only from its own directory or below (`Resources::key`:
  no scheme, no absolute path, no `..`). A web page's pictures are `http(s)` URLs;
  `file:` never is. A `data:` picture, font or stylesheet reaches nothing, so it works
  on every page, decoded by `px_net::data_url`; on a web page it goes through `Loader`,
  because the document's CSP still decides (`img-src 'self'` refuses it).
- The `testing` feature (`px-net/testing`) adds proxy support and an extra trust
  anchor file for sandboxes that only allow egress through a TLS-terminating
  proxy (`HTTPS_PROXY`, `PX_TEST_CA_BUNDLE`). It is scanned for in release
  artifacts and never enabled for a shipping build; verification is never off.
- No script execution, no forms, no animation of images: whatever the engine does not yet do
  is simply absent from the picture.
- Page-controlled text (titles) reaches the chrome only through `px_ui::tabs::Tab`,
  which sanitises it. The page never draws a pixel of chrome.
- What is saved and not shown (`src/saving.rs`): `shown_as` says which types the engine
  shows. A file is `name.part` until all of it is there and, if it can run programs or came
  over plaintext from a safe page, until the reader keeps it. Its name is the site's word
  and goes through `px_net::disposition::safe_name`, on screen too.
- Settings (ADR 055): a default is the private side, `px_brand::ui` says what a switch
  costs in words that do not change with it, and only `AppRequest::Set`, a press of the
  reader's, moves one.
- Fonts: the bundled set through `px-layout` for the chrome and as the page's
  fallback, plus the page's own web fonts, plus the machine's installed faces for
  the six generic families only (`fonts::install_system_generics`, once at
  startup, in the browser binary; never in tests, which map generics per page).
  A page cannot probe for an installed font by name (`local()` is ignored); it
  can only see what a generic keyword resolves to.
- Scripting is off, so pages parse with the scripting flag disabled: `<noscript>`
  contents are markup and render. The shell's default stylesheet goes in through
  `add_user_agent_stylesheet`, never as an author sheet (a page's `@layer` rules
  would lose to it). A sheet's `media` attribute is evaluated against the viewport.
- 100% Rust, workspace-path dependencies only.
