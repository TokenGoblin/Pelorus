# 128 — Only sites that the reader does something on are remembered

- **Status:** accepted by the implementer
- **Date:** 2026-12-26
- **Phase:** 19 (bounce tracking)
- **Invariants touched:** none changes. It narrows what ADR 054 keeps.
- **Dependencies:** none

## Context

Who follows readers with links has them go by way of an address of its own. For that moment it is
the site being visited, and with "Remember sites after closing" turned on its cookies were kept
like those of any other: it knew the reader the next time, and counted where they went. Our list
sends the reader past those that say where they lead (ADR 117). It can't have all of them.

## Decision

**Cookies are kept from one window to the next only for a site that the reader has pressed or typed
something on**, in this window or in the one in which something of it was first kept. Turning the
page with the wheel, moving the pointer and coming there do not count. A press in a frame counts for
the site that has the frame, whose jar it is.

What other sites set lasts until the window closes, as it does for all of them with the switch off.
Nothing breaks on the way: a sign-in that goes by way of a third site finds its cookies there.

Settings says so: "Sites you do something on can keep you signed in".

A site that the reader does something on later in the same window has what it set before kept too.

## Alternatives rejected

- **Forgetting only what redirects**, and keeping what shows a page. One that shows an empty page
  and leads on by script is as common.
- **Deleting such cookies within the window**, as others do after an hour. The window is where
  sign-ins by way of a third site happen, and it closes soon enough.
- **Counting an address that is typed as something done.** Nobody types a tracker's, but a link
  from another program comes the same way.

## Consequences

- A choice that a page takes without a press, such as one by the time of day, is made again next
  time. So is what a site that was only read had put away.
- A tracker whose page the reader presses something on, thinking it is another's, is kept. ADR 126
  and 127 are about that.

## Verification

`only_sites_that_the_reader_does_something_on_are_remembered` in `px-shell`: one that sends the
reader on, one that is looked at, and one that is pressed, over four windows.
