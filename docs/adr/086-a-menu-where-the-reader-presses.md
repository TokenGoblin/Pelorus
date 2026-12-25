# ADR 086: A menu where the reader presses, and links in tabs behind

> **Note, 2026-12-25:** the key for a menu, and Shift with F10, have it too. Only the page knows
> where what has the keyboard is, so it says that as well (`FromPage::MenuAt`). It is asked for as
> a press is: once for each such key, and wherever the page says, it is within the page.

- Status: accepted
- Date: 2026-12-24
- Phase: 13 (what sites need), and daily driver
- Invariants touched: 11 (nothing that tricks, ADR 055), which it keeps
- Dependencies: none new

## Context

Somebody who shops opens several things from a list, each in a tab of its own, and goes back
to the list between them. The middle button and Control did nothing on a link, so the only
way was to open one, go back, and find the place again. The second button did nothing either:
the address of a link could not be copied, nor a photo saved, and somebody who does not know
Control and C could not copy at all.

Other browsers have all of this, and with it two things that readers complain of: menus with
dozens of entries, some of which advertise, and sites that turn the menu off so that nothing
can be copied or saved.

## Decision

1. **The middle button, or Control and a press, opens a link in a tab behind this one.**
   Several stand in the order in which they were pressed. With Shift the tab comes to the
   front. The window decides that by what it saw of the press; the page only says which link.
2. **The second button opens a menu about what is there:** a link (open, copy its address,
   save), a picture (the same), a field (cut, copy, paste, select all), text that is selected
   (copy, select all), and else the page (back, forward, reload, select all). Nothing else is
   ever in it.
3. **It is made by the window.** The page is asked what is at that point and answers once.
   Where the menu opens is where the press was, and one that nobody pressed for is not opened.
   Addresses are worked out by the window, so what is copied is what would be opened.
4. **A page may put a menu of its own in its place**, as maps and editors do, by the event
   that the standard has for that. **With Shift the reader gets this one whatever the page
   does.**
5. **What is saved from it is saved**, from whatever site and whatever that says of it. The
   question about files that can be run is asked as ever.

It looks as the menu under the three dots does.

## Alternatives rejected

**Never letting a page have its own.** Two menus over each other where a site has a use for
one, which is worse for the reader of an ordinary page than having to hold Shift is on a
spiteful one.

**"Open in new window", "Search for...", "Inspect".** No second window is there, no search
service has been chosen, and there is nothing to inspect with.

## Consequences

- A page is told of both buttons (`mousedown`, `mouseup`, `auxclick`, `contextmenu`) as in
  other browsers.
- A picture that is a background, or is drawn by a script, is not offered: the page does not
  say that there is one.

## Verification

`crates/px-shell/tests/reading.rs` (`links_open_in_tabs_behind_...`, `a_menu_says_...`,
`a_page_may_see_to_the_press_...`), `crates/px-shell/tests/downloads.rs`
(`what_is_pressed_is_saved_...`), `crates/px-ui/src/menu.rs`, and `px-hostile` for a page that
asks for a menu by itself.
