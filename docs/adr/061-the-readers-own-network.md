# 061 — A website does not reach the reader's own network

- **Status:** accepted by the implementer, under the owner's rule that privacy comes
  first (ADR 055)
- **Date:** 2026-12-23
- **Phase:** daily driver, step 12 (`docs/roadmap-to-daily-driver.md`)
- **Invariants touched:** none changes. 11 (privacy is the default): this is one more
  thing that is private without being asked for.
- **Dependencies:** none.

## Context

A page is read inside the reader's home or office. A router, a printer, a camera or a
program on the computer answers whoever is there, often with no password, and to them a
request that a page makes is the reader's. Sites have used that to change the settings of
routers and to find out what runs on a computer, which tells one reader from another.
With pictures it has always been possible. With `fetch` (ADR 060) it is easy.

The standard for it is Local Network Access (WICG). Browsers that follow it ask the reader.

## Decision

**A page reaches nothing nearer to the reader than where it came from itself.** There are
three places: the internet, the reader's own network, the reader's own computer
(`px_net::place`). A page from the internet gets to the internet. One from a device at home
gets to the internet and to the other devices. One from this computer gets everywhere.

**The address decides, not the name.** It is looked at when a connection is made, and
again when one that was kept is used again, so a name that points elsewhere the second
time gains nothing. Of a name with several addresses only those that are far enough are
tried.

**It holds for all that a page loads and for forms that it sends** with a body. A link is
followed: that is how a router's own page is opened, and it tells the device nothing but
which page is wanted. The reader's own typing goes anywhere.

**Nobody is asked.** A question about addresses is one that a reader cannot judge, and a
page could keep asking it. The request fails as if nothing were there. Sending a form says
why, on the page that comes instead.

## Alternatives rejected

**A prompt,** as in the standard. See above; a switch for one site in Settings is the
way to do it if somebody misses it, and is in `docs/backlog.md`.

**Refusing by name** (`localhost`, `192.168.`). Any site can point a name of its own at any
address.

**The preflight of the earlier proposal** (Private Network Access), where the device says
who may ask. It was given up because devices do not.

## Consequences

- Sites that talk to a program on the computer, as some players, wallets and sign-in
  helpers have it, do not find it.
- A company's site that is on the internet and loads things from inside does so no longer.
- Following a link can still ask a device for a page with an address of the site's
  choosing. A device that changes its settings when asked for a page is not protected.
- Whether a name is of the inside can still be told by how long the refusal takes.
