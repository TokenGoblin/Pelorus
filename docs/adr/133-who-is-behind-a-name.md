# 133 — Who is behind a name of the site's own

- **Status:** accepted
- **Date:** 2026-12-26
- **Phase:** 19
- **Invariants touched:** none. Constrained by 2 (partitioning), 4 (what the network is for)
  and 5 (silence by default). Adds to 008 (the audited unsafe core), 014 (who resolves names)
  and 058 (trackers).
- **Dependencies:** none new. `windows-sys` gets one more feature
  (`Win32_NetworkManagement_Dns`).

## Context

A company that follows people from shop to shop is kept away by its name. So it has its
customers give it another: `metrics.shop.example` belongs to the shop, and the shop's name
server says that it is only another name (`CNAME`) for a host of the company. The address in
the page looks like the shop's own. No list has it, and it gets the shop's cookies, the one
for the sign-in with them.

ADR 058 left this open. `px-block` could judge the names behind a name from the start, and
nothing told it any, because the standard library gives addresses and nothing else.

## Decision

1. **Before something is loaded from a host of the page's own site that is not the page's own
   host, the system is asked what names are behind it.** Each is then judged as if the address
   had it, by the same rules. If one of them is a tracker's, nothing is asked of that host.
   This is off where the rules are off: for a site that the reader lets have everything.
2. **The system is asked, by its own means**: `res_query` on Linux, `DnsQuery_W` on Windows.
   The question goes to the name server that the system asks already. Nobody new hears of it,
   and ADR 014 stands. Most often connecting asks the same a moment later. Names that name
   servers are not to be asked for are left alone (`.localhost`, `.local`, `.onion`,
   `.invalid`).
3. **The two calls are in `px-sandbox`** (`names.rs`), which has every call of this kind (ADR
   008). On Linux it hands on the bytes of the answer, which `px-net`'s reader for such
   messages reads. It is safe Rust, bounded and fuzzed (`dns_answer`). On Windows the system
   has read them.
4. **What is found is remembered for ten minutes, in memory, by site.** A host is only asked
   about for pages of its own site, and what is remembered for one site has its own room, so
   none learns anything of another (invariant 2). It goes with the cookies.
5. **Where there is no such name, nothing is kept away**: connecting finds out whether there is
   a way to the host, which may be in the hosts file. **An answer that cannot be read, or one
   that has not come after ten seconds, keeps it away.** Whoever runs the name server chooses
   both. So does a page that asks for so many names that have no answer that there is no turn
   left: a site has sixteen at a time.
6. **Eight companies are new on the list** that are mostly met this way.

## Alternatives rejected

- **Ask a name server ourselves.** Which one the system asks is written in places that this
  process has no business in, and differs with every network and VPN. A question that goes
  elsewhere than all others tells somebody new.
- **`getaddrinfo` with the flag for the real name.** It says only the last name. Behind many a
  company is another one that lends it machines, and then the company's own name is lost.
- **Ask for every host.** What another site is called is judged already. Whoever wants to hide
  gains nothing by hiding behind a stranger.
- **A list of all such names of all shops.** There are such lists, with tens of thousands of
  lines. They are other people's work under their licences, and out of date the day a shop
  picks a new name.
- **Judge by address.** The machines are rented, and the next customer is somebody else.

## Consequences

- One question more for each host of a site's own, once in ten minutes, or once in ten seconds
  while there is no answer. It is asked before the cache is looked at, so it is asked also for
  what comes from there.
- On Linux a name that only the hosts file has is asked for at the name server, which connecting
  alone would not do. Windows looks into that file by itself.
- The process of the window reads the message, as the system's library does there for every
  address already. The process that reads pages has no way to the network (ADR 064).
- On Linux this needs a GNU C library from 2021 or later (2.34).
- A company can have the shop send on what it wants to know through the shop's own machines, or
  give it an address in place of a name. Neither can be told from the shop's own doing.
  `disguised.txt` still knows some of them by how they ask.
- A site whose sign-in or basket is served by one of these companies under the shop's name
  would lose it. The shield says how many were kept away, and lets the site have everything.

## Verification

- `crates/px-net/tests/aliases.rs`: such a host is never connected to, others are, and nothing
  is kept away where the rules are off.
- `crates/px-net/tests/dns_wire.rs` and the fuzz target `dns_answer` for the message.
- `crates/px-sandbox/src/names.rs`: the list of Windows' records is read, also a broken one.

Wrong if a name is ever asked for that no page asked for, or if a page can have its trackers
let through by what it asks for besides.
