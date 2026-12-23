# 075 — A worker is a page without a document

- **Status:** accepted by the implementer
- **Date:** 2026-12-23
- **Phase:** daily driver, step 13
- **Invariants touched:** none changes. Invariants 2 and 5 hold as for a frame.
- **Dependencies:** none

## Context

Shops and what they embed do their heavy work in a `Worker`: search in a catalogue, reading a
video or a scanned code, what a payment form reckons, tools that measure. A page that has to
have one and finds none stops. The standard has a worker run beside the page, with no
document, and the two send each other copies of values.

## Decision

**A worker is a frame that has no place.** The page says that it has one as it does of an
`<iframe>` (`px_ipc::page::Inside::Work`), and the window opens a page for it: with a load, a
process, the policy and the origin of the page it is of, and messages back and forth
(`FromPage::Post`). So there is no second way for something to be started, to ask the network,
to talk with another, or to end. What is of a frame but not of a worker (a place in the
picture, input, history, cookies for scripts) it never comes to.

**It has a process of its own**, also when the page's other frames of the same origin share
one. That is what it is for: what it is busy with does not keep the page from anything. The
watchdog lets it run twelve times as long without a pause as a page (two minutes), since
nobody waits for it, but not for ever.

**It is of the page's own origin, or there is none.** The page's process refuses another, and
the window does again by what the network knows of the page. The script is asked for as a
worker's (`worker-src`), from the origin alone, and has to be called a script by its server.
One that the page made itself (`blob:`, `data:`) is handed over as text, and is relative to
the page.

**Its global object is a window with things taken away** (`px_script`'s `dom/worker.rs`). What
stays is a list; whatever is added to a page later is not in a worker until somebody puts it
on that list. `Window`'s object goes by the name `DedicatedWorkerGlobalScope`.

**`importScripts` does not wait.** A page process never waits for the network, so when a worker
asks for a script that is not here, it is stopped, the script is fetched, and the worker begins
again from its first line in a new engine with the script at hand. Nothing that it asked for
until then is done, so nobody can tell but by the clock. What a page tells it meanwhile is
kept. This holds until its script has run once; after that `importScripts` fails for anything
that it has not had before.

## Alternatives rejected

- **A thread in the page's process.** The engine's values cannot leave a thread, so the state
  would be apart all the same, and everything a page process asks for would have to go through
  the page's own loop, which is what a worker is there to be free of.
- **A second engine on the page's own thread.** Simplest, and it would answer. But a page that
  moves work out of its own way would find it in its way.
- **A list of all that a worker does not have.** It would be out of date with the next API.

## Consequences

- A worker costs a process, so a page can have few: the limit on frames and on processes
  (ADR 045) holds for both together, and one that is over it gets an `error`.
- `SharedWorker` and service workers are not there, and nothing says that they are.
- A module worker's own script is asked for by `worker-src`, and what it imports by
  `script-src`.
- A port cannot be given to a worker yet (as to no other page).

## Verification

- `crates/px-shell/tests/scripts.rs`: `a_page_has_work_done_beside_it`.
- `crates/px-content/src/bin/px-hostile.rs`: workers of another site, from a page that is of
  none.
- `crates/px-content/src/watchdog.rs`: a worker has longer, and not for ever.
