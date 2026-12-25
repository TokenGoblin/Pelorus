# px-shell

The browser: the `px-ui` chrome in a `px-display` window, the tabs, the connections and the
profile. Pages are read and drawn in processes of their own (ADR 057), and so are TLS and
HTTP (ADR 064).

Full specification: `docs/build-spec.md`. Root working agreement:
`/CLAUDE.md` — it applies here too; this file only adds what is local.

## Local invariants

- **This process never reads what a site sent.** HTML, CSS, pictures and a site's fonts go
  to a page process as bytes, and pixels and short facts come back. Do not add `px-page`,
  `px-dom`, `px-css` or `px-image` to `[dependencies]`; if the window needs to know
  something about a page, the page says it (`px_ipc::page::FromPage`) and the window
  bounds it, sanitises it and treats it as the page's word.
- `remote::Remote` is where the pages are; `px_page::Local` stands in for it in tests, in
  this process. A fault that needs a real process is tested in
  `crates/px-content/tests/pages.rs`, hostile ones included.
- What a page may do because of the reader (copy, paste, follow a link, send a form) needs
  a grant (`shell::pages::Grants`), given by an input event that can mean it and used
  once. A new act of a page's needs one too.
- `Shell::turn` tells the pages what is new and hears what they say. `Shell::frame` waits
  for a page only as long as `set_patience` says, and draws what there is.
- A browser has several windows, each a `Shell` on a thread of its own (ADR 121). What there is
  once is in `shell::shared::Shared`. What sites keep is changed in `with_sites` alone, and a
  page that may be in another window is told by `tell_page`. Numbers of tabs and pages are never
  used twice in the browser.
- What servers write is read by `reader::Reader`, in a process without a network. Only
  `main.rs` says so (`Net::over`): `Net::default()` reads in this process and is for tests.
- A page in a frame (`shell::frames`, ADR 065) is a `Doc` like any other with `inside` set,
  and is in no history. `root_of` is the page at the top; what a page may do because of the
  reader asks `is_in_active`, and where it may send another is `going::Shell::send` alone.
  Which process it gets is decided in `arrive_in`, by the origins that the network answered
  with. A page is told nothing of what is in its frames but that something came.
- Network only through `px-net`. `https://` and `http://` addresses load via
  `px_net::browse`, which runs every request through `SecureFetcher` (partitioned state,
  HSTS, CSP, mixed content, CORS, referrer policy, SRI, redirect rules). This crate never
  opens a socket and has no TLS code; the symbol audit (`cargo xtask network`) keeps it
  so. A page names what it needs and `Net::serve` fetches it as what it is (a stylesheet,
  a picture, a font) or says no; the page's policy is applied here, from the headers, and
  the page process is not asked. Open connections
  live in `px_net::browse::WebSession` until the last window closes. Cookies die with it too,
  unless the reader has turned on "Remember sites after closing" (ADR 054): `Net` opens
  the user's profile (`px_store::profile`) on the first web load or look at the settings,
  and with the switch off nothing is written, not even a directory. No profile to open,
  another window that has it and `--private` mean off, and the panel says so. Tests never
  name the user's own profile: `Net::default()` has none. There is no cache. A local page
  cannot link out to the web. Any failure shows `px-pages`' error page.
- A web page loads on a thread of its own (`src/loads.rs`), in this process;
  what comes over its connections is read in another. The history changes when the page arrives and not
  before, so Stop leaves the tab as it was, and the address bar names a page that is
  not here yet only when the reader typed it. `Shell::poll` is where results come in;
  nothing else in the shell may wait for the network.
- An address is a `nav::Target`: a location and a `#fragment`, kept apart because the
  fragment is never loaded or sent. History entries that differ only in the fragment
  share a document (`Entry::doc`), so moving between them scrolls and loads nothing.
  Text typed without a scheme is a web address over https (http for this machine) or
  refused; only the command line looks for a file by a relative name, so a file in the
  current directory can never stand in for a site. `file:` URLs that name another
  machine are refused, typed or linked. A web page's `<base href>` is honoured unless
  its `base-uri` policy refuses it; a local page's is ignored.
- A local page has what is in its own directory or below (`arrive::beside`: no scheme, no
  absolute path, no `..`). A web page's pictures are `http(s)` URLs; `file:` never is.
- The `testing` feature (`px-net/testing`) adds proxy support and an extra trust
  anchor file for sandboxes that only allow egress through a TLS-terminating
  proxy (`HTTPS_PROXY`, `PX_TEST_CA_BUNDLE`). It is scanned for in release
  artifacts and never enabled for a shipping build; verification is never off.
- Page-controlled text (titles) reaches the chrome only through `px_ui::tabs::Tab`,
  which sanitises it. The page never draws a pixel of chrome.
- What is saved and not shown (`src/saving.rs`): `shown_as` says which types the engine
  shows. A file is `name.part` until all of it is there and, if it can run programs or came
  over plaintext from a safe page, until the reader keeps it. Its name is the site's word
  and goes through `px_net::disposition::safe_name`, on screen too.
- Files for a page (`shell/picking.rs`, ADR 077): the page asks only on a grant that a press
  of the reader's gave it, and is told of what was picked. Never tell it of a folder, of
  a path or of what is listed.
- Settings (ADR 055): a default is the private side, `px_brand::ui` says what a switch
  costs in words that do not change with it, and only `AppRequest::Set`, a press of the
  reader's, moves one.
- Fonts: the bundled set through `px-layout` for the chrome and as the page's
  fallback, plus the page's own web fonts, plus the machine's installed faces for
  the six generic families only (`fonts::install_system_generics`, once at
  startup, in the browser binary; never in tests, which map generics per page).
  A page cannot probe for an installed font by name (`local()` is ignored); it
  can only see what a generic keyword resolves to.
- 100% Rust, workspace-path dependencies only.
- Programs that use the browser (`shell/programs.rs`, ADR 078): nothing is done that
  `px_broker::grants` does not have a yes for, looked at again when it is done. A tab of theirs
  is `apart`: whatever is fetched or kept for a tab must ask `Shell::how` or `Keeper` whose it is.
  A build without the feature `mcp` has `no_programs.rs` in its place; keep the two alike.
