//! What an element looks like before the page says anything: the user-agent stylesheet of
//! HTML's Rendering section (15.3), but for form controls ([`px_css::controls::SHEET`]),
//! and for tables, the shape of list markers and the attributes that set a style (the
//! presentational hints of `px-css`).
//!
//! Where it departs from the standard it is for the look of the window: the page's words
//! are a dark grey in the machine's own sans-serif, links are the accent blue, and the
//! highlight is a softer yellow. A page that sets any of these gets what it asked for.

/// For `StyleEngine::add_user_agent_stylesheet`.
pub const SHEET: &str = "
html, body, address, blockquote, center, dialog, div, figure, figcaption, footer, form,
header, hr, listing, main, p, plaintext, pre, search, xmp, article, aside, h1, h2, h3, h4,
h5, h6, hgroup, nav, section, dir, dd, dl, dt, menu, ol, ul, details, summary, fieldset,
legend { display: block }

area, base, basefont, datalist, head, link, meta, noembed, noframes, param, rp, script,
style, template, title, source, track { display: none }
slot { display: contents }
[hidden]:not([hidden=until-found i]) { display: none }
[inert], [inert] * { pointer-events: none !important; user-select: none !important }

html { font-family: sans-serif; color: #1b1b1f }
body { margin: 8px }

[dir=ltr i] { direction: ltr; unicode-bidi: isolate }
[dir=rtl i] { direction: rtl; unicode-bidi: isolate }
bdi, output, [dir=auto i] { unicode-bidi: isolate }
textarea[dir=auto i], pre[dir=auto i] { unicode-bidi: plaintext }
bdo, bdo[dir] { unicode-bidi: isolate-override }

address, cite, dfn, em, i, var { font-style: italic }
b, strong { font-weight: bolder }
code, kbd, listing, plaintext, pre, samp, tt, xmp { font-family: monospace }
listing, plaintext, pre, xmp { white-space: pre; margin: 1em 0 }
big { font-size: larger }
small { font-size: smaller }
sub { vertical-align: sub }
sup { vertical-align: super }
sub, sup { line-height: normal; font-size: smaller }
del, s, strike { text-decoration: line-through }
ins, u { text-decoration: underline }
abbr[title], acronym[title] { text-decoration: underline dotted }
mark { background: #ffe680; color: #1b1b1f }
nobr { white-space: nowrap }
nobr wbr { white-space: normal }
q::before { content: open-quote }
q::after { content: close-quote }
:link { color: #0b57d0; text-decoration: underline }

rt { font-size: 50%; line-height: normal; white-space: nowrap; text-indent: 0 }
ruby > rt { display: inline-block }

p, dir, dl, menu, ol, ul { margin: 1em 0 }
blockquote, figure { margin: 1em 40px }
dd { margin-inline-start: 40px }
dir, menu, ol, ul { padding-inline-start: 40px }
:is(dir, menu, ol, ul) :is(dir, dl, menu, ol, ul), dl :is(dir, dl, menu, ol, ul) {
  margin-top: 0; margin-bottom: 0 }
li { display: list-item }

h1 { margin: 0.67em 0; font-size: 2em }
h2 { margin: 0.83em 0; font-size: 1.5em }
h3 { margin: 1em 0; font-size: 1.17em }
h4 { margin: 1.33em 0 }
h5 { margin: 1.67em 0; font-size: 0.83em }
h6 { margin: 2.33em 0; font-size: 0.67em }
h1, h2, h3, h4, h5, h6, th { font-weight: bold }

/* In the middle, unless what is around it says otherwise. */
th { text-align: -moz-center-or-inherit }
center, div[align=center i], div[align=middle i] { text-align: -webkit-center }
div[align=left i] { text-align: -webkit-left }
div[align=right i] { text-align: -webkit-right }
div[align=justify i] { text-align: justify }
:is(p, h1, h2, h3, h4, h5, h6)[align=center i] { text-align: center }
:is(p, h1, h2, h3, h4, h5, h6)[align=left i] { text-align: left }
:is(p, h1, h2, h3, h4, h5, h6)[align=right i] { text-align: right }
:is(p, h1, h2, h3, h4, h5, h6)[align=justify i] { text-align: justify }
img[align=left i] { float: left }
img[align=right i] { float: right }
img:is([align=top i], [align=texttop i]) { vertical-align: top }
img:is([align=middle i], [align=absmiddle i], [align=center i]) { vertical-align: middle }

video { object-fit: contain }

iframe { border: 2px inset }
iframe:is([frameborder=\"0\"], [frameborder=no i]) { border-width: 0 }
frameset { overflow: hidden; background: #c4c4cc; grid-auto-rows: 0 }
html > frameset { height: 100vh }
frame { width: 100%; height: 100%; box-sizing: border-box; background: #fff }
iframe[align=left i] { float: left }
iframe[align=right i] { float: right }

hr { margin: 0.5em auto; border: 1px inset; color: gray; overflow: hidden }

details > summary:first-of-type { display: list-item; counter-increment: list-item 0;
  list-style: disclosure-closed inside }
details[open] > summary:first-of-type { list-style-type: disclosure-open }

dialog:not([open]) { display: none }
dialog { position: absolute; left: 0; right: 0; width: fit-content; height: fit-content;
  margin: auto; border: 1px solid #c9c9d2; border-radius: 13.98px; corner-shape: superellipse(2.125);
  padding: 1em; background: #fff; color: #1b1b1f }
dialog:modal { position: fixed; overflow: auto; top: 0; bottom: 0;
  max-width: calc(100% - 38px); max-height: calc(100% - 38px) }
dialog::backdrop { background: rgba(0, 0, 0, 0.3) }
[popover]:not(:popover-open):not(dialog[open]) { display: none }
dialog:popover-open { display: block }
[popover] { position: fixed; inset: 0; width: fit-content; height: fit-content; margin: auto;
  border: 1px solid #c9c9d2; border-radius: 9.98px; corner-shape: superellipse(2.125); padding: 0.25em;
  overflow: auto; background: #fff; color: #1b1b1f }
:not(:root):fullscreen { position: fixed !important; inset: 0 !important; margin: 0 !important;
  box-sizing: border-box !important; width: 100% !important; height: 100% !important;
  min-width: 0 !important; max-width: none !important; min-height: 0 !important;
  max-height: none !important; transform: none !important; object-fit: contain }
iframe:fullscreen { border: none !important; padding: 0 !important }
:not(:root):fullscreen::backdrop { background: #000 }
";
