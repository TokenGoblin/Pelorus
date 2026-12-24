# ADR 089: texts edited in place

- Status: accepted by the implementer
- Date: 2026-12-24
- Phase: 9b (what is typed) and daily driver, step 15
- Invariants touched: none. 3 (the page's code has only what a page may have) and 11 (nothing
  claims what it does not do) are kept
- Dependencies: none new

## Context

`contenteditable` makes any part of a page a place to write in, and every box for writing with
bold and lists is built on it: reviews, chats with a shop, mail on the web. Phase 9 left it for
later. We had fields, which have a text of their own and nothing else. Here the text is the
document: each letter that is typed changes the tree that the page's own code changes too.

There is a standard for what the page is told (Input Events, Selection API, UI Events) and none
for what the browser does with the tree. The draft for `execCommand` says itself that no browser
does what it says. The editors that are used most expect one thing: that each key is told with
`beforeinput` first, that they may stop it, and that what they do not stop changes little.

## Decision

**A caret is a place in the document.** The lines that are laid out remember which node and which
part of it each letter came from (`px_layout::whence`), so a place in the drawing is one in the
document and back. Moves of the caret, by letter, word, line and page, go by what is drawn.
`Selection.modify` uses the same moves. The page's selection and what is shown chosen are one
thing inside a text that is edited, and only there.

**What is written is done where the page's code is.** `px_script::dom::write` tells `beforeinput`,
changes the tree by the same functions that the page's code calls, and tells `input`. So
observers, scripts and the undo list see one kind of change.

**The tree is changed as little as can be.** Letters go into the text that the caret is in. Enter
makes a second one of the paragraph that it is in, or a `<div>` where there is none, and with
Shift, or where `plaintext-only` is said, a line break. Taking away the start of a paragraph joins it to the one before. A line that
is left empty holds a `<br>`, so that it has a height and the caret a place.

**Undo is the text as it was.** Each step keeps the markup inside the text before it and where the
caret was, and typing in one place is one step. When the page itself has changed the text since,
the steps before that are forgotten: they would undo what the page did.

**`execCommand` does a short list,** and says no to the rest with `false`, which is the answer
that a page is made to expect: `insertText`, `insertHTML`, `insertParagraph`, `insertLineBreak`,
`delete`, `forwardDelete`, `bold`, `italic`, `underline`, `strikeThrough`, `selectAll`, `undo`
and `redo`. A page cannot copy or paste by it.

**What is pasted is plain text** for the page to put in, as it was for fields.

## Alternatives rejected

**A model of the text beside the document,** as editors have. Two of them would have to agree
after each script.

**All of `execCommand`.** Lists, links, colors and sizes each have their own rules for taking
a tree apart, and the editors of the last ten years do that themselves.

**Undo by keeping each change of the tree.** It is smaller. It needs every change to have an
opposite that still fits after a script has touched the same nodes, and that is where it goes
wrong in other browsers. The markup of a text that someone writes by hand is small.

## Consequences

- Every line of a page keeps where its letters come from. It is one entry for each text node
  or break in it.
- A page learns what the reader chose inside its own editable text, letter by letter. It had to:
  it hears every key there already. What the reader chooses elsewhere is not told.
- Undo takes nodes away and makes new ones, so what a page has attached to an element inside the
  text is lost by it. The editors keep their own undo and stop ours.

## Verification

`crates/px-script/tests/write.rs` writes in trees with no window, `crates/px-layout/tests/prose.rs`
goes from every place to the document and back, and `crates/px-shell/tests/scripts.rs` uses keys
and the pointer on a page that is drawn. By hand, five editors that many sites use were typed in
in the window. This is wrong if a key ever changes a tree that the page was not told of, or if a
page hears of something chosen outside its editable text.
