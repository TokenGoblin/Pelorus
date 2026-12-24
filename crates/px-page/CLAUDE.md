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
- `Load` is a state machine that never waits: Body, Rules, Sheets, Reading, Rest, Whole.
  With scripts the document is read as they run (Reading). A page can be shown once its
  stylesheets are in, and is laid out again when its pictures and fonts are. After Whole
  it goes on for what scripts add.
- `Live` is the page as it is. While a script runs it is lent to it (`run.rs`): take it
  only through `View::with_scripts`, and hold no borrow of the arena across that. What
  scripts want done they ask for, and `View::obey` does it once they have ended.
- What a script asks that hangs on style alone is answered from `Live::styles`, which does not
  lay out (ADR 097). What needs a box calls `Live::lay_out` first.
- An act of the reader is told to the scripts first and done after, unless one of them
  answered for it (`acts.rs`). A click does the same whoever clicked (`View::activate`).
- `View::settle` says only what has changed since it last said it. A new `FromPage` that
  carries state goes through `Told`, or the window gets it at every tick.
- Scrolling never lays out or paints anew: `Laid` holds a `px_paint::scene::Scene`, and
  `Positions` how far the page and every box in it are scrolled, by element. What is under
  the pointer is asked of the scene (`Laid::link_at`), which knows what covers what; never
  look a link up by its place on the unscrolled page. The page is laid out again when the
  window's height changes too: fixed boxes and `vh` depend on it.
- While the page's own thread is busy another one draws what was painted last further down
  (`ahead.rs`, ADR 076). It changes nothing of the page. Whatever is drawn that only that
  thread has must keep the page from being shared (`View::paint`), or it vanishes.
- Pictures: 64 for a page, 8 MiB each compressed, 8 Mpx and 192 MiB of pixels decoded
  (`images.rs`, with the `srcset` rule). One that fails is skipped and its `alt` shows. SVG
  loads nothing (ADR 049). Fonts: 32 rules, 8 MiB each; `local()` is never read (ADR 050).
  A `data:` address reaches nothing, but the page's policy is still asked.
- What is in an `<iframe>` is another page, which this one never sees (`frames.rs`, ADR 065).
  It says what each frame is to have and where it is in the picture. A page that is in a
  frame itself is told so little (`Within`) that it fits in a line; do not add to that
  what another site could learn from.
- Pages of ours and those whose policy forbids it run no script, and then `<noscript>`
  renders. The default stylesheet goes in
  through `add_user_agent_stylesheet`, never as an author sheet.
- `tell.rs` says a page in words for a program that the reader lets read it (ADR 078). What is
  not shown is not in it, and what is in a password field never is.
