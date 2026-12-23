# 054 — Cookies belong to a site, and are kept

- **Status:** accepted 2026-12-22 as a switch that is off until the reader turns it on.
  The switch is the owner's: "should we make cookies a feature toggle or something",
  and "Give the user the choice". That it starts out off was proposed by the
  maintainers and follows the owner's rule in ADR 055.
- **Date:** 2026-12-22
- **Phase:** 13 (storage), 19 (privacy)
- **Invariants touched:** 2 (what a cookie's partition is), only with the switch on,
  and then not between sites: what one top-level site stores is unreachable from every
  other either way. With it off cookies are keyed by the letter of the invariant. No
  new crate.

## Context

Invariant 2 keys cookies by `(eTLD+1 of top-level, origin)`, and the jar did so to
the letter: a jar per *origin*. Three things follow that no site expects.

- `Domain=example.com`, set while signing in at `accounts.example.com`, never reaches
  `www.example.com`. The attribute did nothing at all, and signing in on one host of a
  site did not sign the visitor in on the next. Most large sites work that way.
- A cookie set over `http` is gone after the redirect to `https`, and one set on one
  port is unknown on another. RFC 6265 has neither rule; `Secure` is what keeps a
  cookie off plaintext.
- A page whose host has no registrable domain, `192.168.1.1`, `localhost` or a machine
  name on the home network, has no key, so it was not refused a cookie: it could not
  be opened.

And the jar was forgotten with the window, so nobody could stay signed in.

The outer half of the key is what invariant 2 is for: a tracker embedded in two sites
must not see one jar. The inner half, for cookies, is a job the cookie's own `Domain`,
`Path`, `Secure` and `SameSite` already do, and do with the site's say.

## Decision

**Settings has a switch, "Remember sites after closing", and it is off.**

Off, there is a jar per `(top-level site, origin)`, in memory, forgotten when the window
closes. Nothing is written: a profile directory is not even made. The cost is the first
two points above. A site that signs people in on one host and is used on another does not
stay signed in, even while the window is open.

On, points 1 to 8 hold. Turning it on takes in what the window has; turning it off deletes
the file and empties the jar, because what a site's hosts have shared no longer says which
of them it came from. The switch says what it does in the same words whichever way it
stands: that sites can keep the reader signed in and can tell that they have been there
before, that a site's hosts share, that the file is not encrypted yet, and that turning it
off deletes it. A window with no profile, and a second one beside the one that has it,
show it off and say why it cannot be moved.

What is not a matter of the switch is the outer half of the key. There is no setting that
lets one site see another's cookies (build-spec, Appendix A).

1. **A jar per top-level site.** Within it a cookie goes where RFC 6265bis sends it:
   by host, path, `Secure` and `SameSite`. `Jar` still takes a `PartitionKey` for
   everything; there is still no way to ask without one. Connections, TLS, preflights
   and storage keep the full pair.
2. **Plaintext cannot touch what is `Secure`** (RFC 6265bis 5.7): with one jar for both
   schemes, a cookie set over `http` that would replace or shadow a `Secure` one is
   refused.
3. **A host with no registrable domain is a site by itself** (HTML, "obtain a site"):
   an address, `localhost`, a bare name, a public suffix. The narrowest partition there
   is, never a shared one. A cookie there belongs to exactly that host, whatever its
   `Domain` says.
4. **Cookies with an expiry are kept on disk** by `px-store`, in the profile directory
   under `CONFIG_DIR`, when the site they belong to is the site being visited. A
   third party's cookies, already confined to the site it is embedded in, die with the
   window whatever they ask for. Session cookies die with it too.
5. **No cookie outlives 400 days** (RFC 6265bis 5.5), whatever it asks for. `Expires`
   is read by that document's one forgiving algorithm; a date it cannot read makes a
   session cookie, which is forgotten sooner than asked and never later.
6. **One window owns the profile.** A lock on a file in it says so. A second one, a
   profile that cannot be opened and a profile from a newer version all run without
   one: nothing is remembered, and nothing of it is touched.
7. **Every hop of a navigation belongs to its own site.** A link or a form that is
   redirected through three sites reads and sets each one's cookies in that one's own
   partition, as it would had the reader gone there. `SameSite` still goes by who sent
   the reader: `Strict` only from the site itself or the address bar, `Lax` with a link
   but not with another site's `POST`.
8. **The directory is the user's alone**: mode 0700 on Linux; on Windows it is under
   the user's local application data, which the system keeps to that user.

## Alternatives rejected

**Off, but with a site's hosts sharing while the window is open.** Signing in would work
in more places. It would also be a change to invariant 2 that nobody had turned on, so it
is the owner's to ask for.

**On from the start, as other browsers are.** It keeps a record of where someone has been
that they did not ask for.

**Keep the origin key and copy `Domain` cookies into sibling jars.** The same reach
with more places to get deletion wrong.

**Key by schemeful site.** Purer, and it signs people out on the first `http` link.
Rule 2 covers what it protects.

**Keep third-party cookies too.** They are partitioned, so they cannot follow anyone
between sites; they can still recognise a returning visitor inside one, and nothing a
visitor asked for depends on that yet. Revisit if a real sign-in does.

**Encrypt the file.** Phase 19 has that ADR. A key in the system's keyring protects from
other users of the machine, which the directory's mode does already, and not from a
program running as this one.

## What would show this to be wrong

A cookie set under one top-level site sent under another. `net_cookie_*` and
`tests/leak.rs` in `px-store` look for it, over the jar and over the file.

A file, or one host's cookie at another, in a window where nobody moved the switch:
`nothing_is_written_until_the_reader_turns_it_on` and
`until_it_is_turned_on_every_host_has_its_own_and_nothing_is_written`.
