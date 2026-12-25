# ADR 093: Pages of one origin reach into each other

- Status: accepted by the implementer
- Date: 2026-12-24
- Phase: 14 (frames) and daily driver, steps 13 and 14
- Invariants touched: 2 (partitions) and 9 (authority from the channel), which it keeps
- Dependencies: none new
- Replaces: what ADR 065 rejected as "Same-origin frames that reach into each other"

## Context

A page and one of its own origin in a frame may do with each other what they like: read and
change each other's documents, call each other's functions. The web is full of it. Windows for
help on a shop's page make an empty frame and draw themselves in it, so that the shop's styles
do not touch them. Editors of text did the same before `contenteditable` was usable, and mail
and old site builders still do. ADR 065 left it out, because an engine lends its page to one
realm at a time. All of these stayed empty.

## Decision

1. **Who may is said by the window.** Two pages reach each other only when the window has put
   them in one process, both have an origin that is somebody's, and it is the same. The window
   says so as it opens the page in the frame (`Within::of`): in which page it is, and in which
   frame of it. A page process never finds this out by comparing addresses, and a page of
   another origin is not in it to begin with (ADR 065). For these all stays as it was: messages,
   and a `SecurityError` for the rest. So does it for a sandboxed frame without
   `allow-same-origin`.
2. **Each page keeps its own realm and its own document.** An object belongs to one page, and
   has that page's number in it. A member that is called on an object of another page is called
   over there, in that page's realm and on its document. So scripts run as the page whose they
   are, and `instanceof` tells the two apart, as the standard has it.
3. **What is put into the other page moves.** `appendChild` and its like adopt what comes from
   elsewhere: the nodes go from one document to the other, and what scripts hold of them, with
   their listeners, goes with them.
4. **While one page works, those of its process are lent out.** Their scripts and documents are
   where the ones at work can find them, and each takes back its own afterwards and shows what
   was changed in it. It is one thread, and only one page works at a time.
5. **An empty frame has its page at once.** A script looks into a frame in the line after the
   one that made it, before the window has heard of it. The page is made on the spot when the
   frame has no address, is not written in the markup and is not in a sandbox. The window hears
   that something is there (`Inside::Own`) and gives it a place, a number and a depth like any
   other, by the rules of the page around it.
6. **So has one that waits for its page,** until that comes, as the standard has it, and
   whatever origin that will be of: it is a page of whoever looks. It is not said to the window,
   and it goes when the first page comes. Scripts that kept the frame's window from before go
   on with that of the page that is there now, if it is of their origin; if not, that window is
   shut like any other.
7. **A range goes where its ends are put.** One that this page made and that is given an end in
   the other is one of the other's from there on. What goes through a tree is made where the
   tree is.
8. **The keyboard is given and not taken.** A page in a frame gets what is typed when the reader
   presses something in it. Editors keep their buttons in one page and the text in another, so
   a script can move it (`FromPage::Focus`), and the window looks at who asks: only the page
   that has it, or one that may do anything with that page. What the reader presses gives it
   back when the page says that the press is not to move it.
9. **`document.write` into a frame** starts its page anew, as it does in a page's own document:
   what is written is read as it comes, scripts in it run, and what it needs is fetched under
   the policy of the page that it is in. It has loaded when all that is there.

## Alternatives rejected

**One realm for all pages of an origin.** `window`, `Array` and what a page has put on them
would be shared, and scripts of a frame would write over those of the page around it.

**One document with several roots.** Nodes would not need to move. Every walk, every index and
every style would have to know where it may not go.

**A copy of the document for whoever looks,** kept the same by messages. It would do for pages
in two processes, which these are not.

## Consequences

- Each member of the DOM has a comparison more: is this object of this page? It is one number
  against another, and nothing is looked up when it is.
- A page in a process with others of its origin can be changed by them. They were in one memory
  before; it is the origin, not the frame, that keeps things apart.
- `document.domain` does not make two origins one, and is not to.
- An object whose page is gone answers with an error. Other browsers keep the document as long
  as someone holds it.
  The members and constructors of its window go on working on what is still there: programs that
  record a visit take them from a frame that they make for it and remove at once.

## Verification

- `crates/px-script/tests/kin.rs`: what two pages can do with each other, what moves, and an
  object whose page is gone.
- `crates/px-shell/tests/frames.rs`: a page fills an empty frame and hears of what is pressed in
  it; a page and one of its origin in a frame; a page that is written into a frame; and
  `a_frame_of_another_origin_stays_shut`, for another origin, a sandbox, and an empty frame that
  was looked into before it went elsewhere;
  `the_window_of_a_frame_is_that_of_whatever_comes`; and
  `what_is_typed_goes_where_pages_of_one_origin_agree_on`, with a page of another origin that
  asks for the keyboard all the time.
- `px-hostile` says of frames that have nothing in them that there is a page of its own, and
  asks for the keyboard for each.
- Seeds in `page_vocab`: `frame-own`, `open-near` and `focus`.

This is wrong if a script ever reads anything of a page of another origin, if two pages can be
made to reach each other by something that a page process says, or if one of another origin
gets what the reader types without having been pressed or given it.
