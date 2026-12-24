# ADR 081: Files that a page makes

- Status: accepted
- Date: 2026-12-24
- Phase: 13 (what sites need), with downloads (`px_net::save`)
- Invariants touched: none. A content process still opens no file (ADR 057); the window
  writes, where and as it does for what arrives from a site
- Dependencies: none new

## Context

Shops make an invoice, a list of orders or a label in the page itself: script puts the bytes
in a `Blob`, makes a link to it with `download`, and has the link pressed. Here nothing came
of that. A link of the page's own site with `download` showed what it should have saved.

## Decision

1. **A link says that it is for saving**, and under which name (`FromPage::Follow::save`). A
   navigation for saving is a file whatever its type, if every address on the way is of the
   page's own origin, as html asks. What the server calls it goes before what the page does.
2. **A page hands the window a file that is in the page** (`FromPage::Save`): what a `blob:`
   or `data:` address stands for, with a name and a type. Longer ones go in pieces like what
   it sends to a site, 60 MiB at most, and the window says so when one is more.
3. **One for each press.** The window lets a page do it when the reader has pressed something
   in it since the last one, only in the tab in front, and never for a frame. Nothing is
   asked first: the panel opens and shows the file, as for any other.
4. **It is a file from the internet like others**: the name is cleaned the same way, what
   could be run waits for the reader's answer, and none is overwritten.
5. **Tabs that a program drives save nothing** (ADR 078).

An address that script takes back right after pressing the link still stands for what it was,
until script is done. All pages do it in that order.

## Alternatives rejected

**Letting the page's process write it.** It would need the folder, and is the one that reads
what sites send.

**Asking before each.** The reader has just pressed "Download". A question that always gets
the same answer teaches to press yes.

**As many as it likes after one press.** That is how a page fills a folder.

## Consequences

A page that makes two files on one press gets one. Shops do that rarely, and the second press
gets the other.

## Verification

`crates/px-shell/tests/downloads.rs`
(`a_page_saves_a_file_that_it_made_once_for_each_press`), `crates/px-net/tests/saving.rs`
(`a_link_for_saving_...`), and the page `act` of `px-hostile`, which hands over a file that
nobody asked for and gets nothing.
