# ADR 084: The databases that sites keep (`indexedDB`)

- Status: accepted. Whether any of it outlives the window is the owner's to decide, as for
  the rest of what sites keep (ADR 062)
- Date: 2026-12-24
- Phase: 13 (what sites need)
- Invariants touched: none changes. 2 (state is partitioned by top-level site) and 9
  (nobody states who they are) are kept as in ADR 062
- Dependencies: none new

## Context

Shops keep a list of products, a cart or what was looked at last in `indexedDB`, since
`localStorage` is small and holds text only. Several toolkits have no other way that lasts
and some do not start without it. It is also one more place by which a site knows a reader
again.

## Decision

1. **It is kept like the rest.** In the window, in memory, by the site of the page at the
   top and the origin, until the window closes. Nothing is written anywhere, and no switch
   says otherwise. A page in a sandbox, a file and a page of ours have none.
2. **A page works on a copy.** It gets all of a database when it opens it. Transactions run
   there, in the page's process, and nothing waits for the window. What one did goes to the
   window when it is over, as a list of steps, and the window does it too and tells the
   other pages that have the database. A page does not do another's step to a record for
   which its own is still on its way, because the other's came first. So all come to be the
   same.
3. **The window knows nothing of what is in one.** To it a database is records by a key in
   numbered boxes, all bytes (`px_websec::shelf`). What a key path or an index is, only a
   page's process knows, so nothing in the window reads what a page made up.
4. **A new version takes it from the others.** A page that makes a database anew first asks
   its own connections to let go, as the standard says. Pages in other processes are told
   when it is done: they hear `versionchange`, their transactions are given up and their
   connections are closed. The standard has them asked first, and wait for them.
5. **There are limits**: 24 MiB for a database, just under 2 MiB for a record, 32 databases
   and 64 MiB for a site, and 128 MiB for all. The page has the first two by the same code
   and says `QuotaExceededError`. Beyond the others, those that no page has and that were
   used least lately go first. When all are in use the one that grew is gone, and the pages
   that have it are told as in 4.
6. **`indexedDB.databases()` is not there**, and a worker has no `indexedDB`. Scripts look
   for both before they use them.

Text on its way between processes is now a byte for each character where all of them fit in
one (`px_websec::parcel`). Most does, and what is kept is half as long for it.

## Alternatives rejected

**Asking the window for every request.** Then the window would have to know what keys, paths
and indexes are, and read what pages say about them.

**Having no `indexedDB`.** Most toolkits then fall back to `localStorage`, and those that do
not stay empty. Shops are what the reader wants to use.

**An engine for databases from elsewhere.** They are made for files, and nothing here is in
one. It would be the largest dependency there is, for sorted lists.

## Consequences

- Two tabs that change the same record at the same moment can lose one of the changes, which
  the standard does not allow: there a transaction in one tab waits for one in the other.
  A page of a shop that is open twice can so count one thing less. Each transaction is whole
  all the same.
- A page that opens a large database waits for all of it, and has it in memory for as long as
  it is open.
- What a taken process can do with it is what any script of its origin can.

## Verification

`crates/px-script/tests/idb.rs` (what script sees, also with two pages at once; what is
expected there was compared with another implementation, and so were some hundred random
transactions while it was made), the tests in `px_websec::shelf` and in
`crates/px-shell/src/shell/shelves.rs`, and with a window
`crates/px-shell/tests/scripts.rs`
(`a_sites_databases_are_there_until_the_window_closes`) and `tests/frames.rs`
(`the_databases_of_another_site_in_a_frame_are_kept_apart`). The fuzz target `shelf` reads
steps, `page_vocab` has seeds of the messages, and `px-hostile` sends what is no step.
