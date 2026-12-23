# px-page

A page from its bytes to its pixels, and everything a reader does with it. Runs in the
content process (ADR 057); what a site sent is read here and nowhere else.

Full specification: `docs/build-spec.md`. Root working agreement:
`/CLAUDE.md` — it applies here too; this file only adds what is local.

## Local invariants

- Only `px-content` links this crate; tests may (`cargo xtask unsafe-headers`). It opens
  no file and no socket and depends on nothing that does. What a page needs is asked for
  (`FromPage::Needs`) and may not come.
- Nothing here is a security decision about the page's own site: assume that the page
  has taken this process over. CSP, `base-uri`, mixed content and where a link may go are
  answered by the window from what the network told it. What is checked here is checked
  for correctness.
- `Load` is a state machine that never waits: Body, Rules, Sheets, Rest, Whole. A page
  can be shown from Rest on, once its stylesheets are in, and is laid out again when its
  pictures and fonts are.
- `View::settle` says only what has changed since it last said it. A new `FromPage` that
  carries state goes through `Told`, or the window gets it at every tick.
- Scrolling never lays out or paints anew: `Laid` holds a `px_paint::scene::Scene`, and
  `Positions` how far the page and every box in it are scrolled, by element. What is under
  the pointer is asked of the scene (`Laid::link_at`), which knows what covers what; never
  look a link up by its place on the unscrolled page. The page is laid out again when the
  window's height changes too: fixed boxes and `vh` depend on it.
- Pictures: 64 for a page, 8 MiB each compressed, 8 Mpx and 192 MiB of pixels decoded
  (`images.rs`, with the `srcset` rule). One that fails is skipped and its `alt` shows. SVG
  loads nothing (ADR 049). Fonts: 32 rules, 8 MiB each; `local()` is never read (ADR 050).
  A `data:` address reaches nothing, but the page's policy is still asked.
- Pages parse with scripting off, so `<noscript>` renders. The default stylesheet goes in
  through `add_user_agent_stylesheet`, never as an author sheet.
