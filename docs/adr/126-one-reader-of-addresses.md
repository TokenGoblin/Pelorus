# 126 — One reader of addresses, and whose they are

- **Status:** accepted by the implementer
- **Date:** 2026-12-26
- **Phase:** 18 (origin display), and daily driver, step 7
- **Invariants touched:** none changes. 11 (nothing tricks the reader): the part of an address that
  somebody had to register stands out, and what goes before it cannot push it out of sight.
- **Dependencies:** `url` 2.5.8, now of `px-websec` too. build-spec §3 names it, and `px-css` and
  `px-script` have it already (ADR 059), so nothing new is in the lock file. It brings `idna`.

## Context

The specification has the address bar show the registrable domain apart from the rest, letters of
other scripts in Punycode, and a corpus of addresses that are made to look like another site's, all
of which must fail. There was no corpus, and the whole host stood out alike.

Writing one found more than that:

- `https://bank.example@else.test/` was shown as it was written, until the load was refused.
- A host in letters other than a to z, such as `bücher.example`, was no address at all. Links to
  such sites did nothing.
- `px-websec` had a parser of its own, which this crate's rules say to keep small and which three
  others had to agree with. A link that it could not read became the name of a file beside the
  page, a backslash was not a slash, and `/a/../b` in a whole address went out as it was. Of the
  732 of the URL Standard's own tests that apply, 293 came out wrong.

## Decision

**Addresses are read by `url`, everywhere.** `px_websec::origin::Url` keeps its form and its limit
of 8192 bytes, and is a thin cover over it. `reference::resolve` is its `join`. What a policy
decides about is then what is fetched, what a script reads in `location`, and what is shown. What is
no address is nothing: it does not fall back to being relative.

**The host in the address bar has its registrable domain in the text's color, and all else of the
address muted**: `www.` and other names before it, the port, the path. Of a number, or a name that
the public suffix list has as a suffix, all of the host stands out. A name to sign in with is not
shown: nothing opens with one.

**Punycode is always shown as such**, not only for names in mixed scripts as the specification has
it. Which mixtures are honest is a long table that has been got wrong before, and a name all in one
script can pass for another. It costs readers of such names their looks. A later record may show
those that the reader's own languages are written in.

**When it is too long, the beginning goes**, with an ellipsis, and the registrable domain with it
only as the last. That goes for the address bar, for who asks for something or says something in a
page's name, and for addresses in lists. Where a page asks for a file, only the registrable domain
is named.

## Alternatives rejected

- **`idna` alone, in our parser.** That fixes one of the three, and leaves two parsers.
- **Showing names in their own letters where one script makes up all of it**, as others do.
  `аррӏе` in Cyrillic is one script. They keep lists of such words, and of sites worth copying.
- **A warning for names that look like others.** It would be wrong often, and in Punycode there is
  nothing left to warn of.

## Consequences

- A document whose address had `/../` in it goes by the shorter one, in history too.
- The window's process reads the public suffix list, once, when it first shows an address of the
  web.

## Verification

- `tests/spoof/addresses.txt`: each line as a link and as typed, in `px-shell`'s
  `no_address_passes_for_another_sites`.
- `a_long_address_loses_its_beginning_and_never_whose_it_is` and
  `a_short_address_says_whose_it_is` in `px-ui`, at every width.
- `a_reference_is_read_as_the_web_reads_it` in `px-websec`. All of the 732 were compared by hand
  once, from the copy of them that `url` comes with.
