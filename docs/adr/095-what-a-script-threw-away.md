# ADR 095: What a script has thrown away is given back

- Status: accepted by the implementer
- Date: 2026-12-24
- Phase: 11 (bindings) and daily driver, step 13
- Invariants touched: 6 (no `unsafe` beyond the crates that may), which it keeps
- Dependencies: none new

## Context

The tree is the page's own, in an arena, and the script engine has objects that stand for its
nodes. A script may put anything on such an object and expects to find it there the next time
it comes by the node, however it comes there. So the glue has kept the object of every node that
a script ever had, and the arena every node, for as long as the page was open.

Pages that are open all day change what they show: a chat, a list that goes on as it is
scrolled, prices that move. A page that swapped 40 rows at a time had 800,000 nodes and 667 MB
after a few seconds of that, and would have come to the limit of its process in less than a
minute. Nothing of it could be seen or reached.

The engine collects cycles among its own objects. It does not see that there is a way from one
node to the next through the arena, nor what the page keeps for it. Telling it so with a tracing
hook takes `unsafe`, which `px-script` may not have.

## Decision

1. **From time to time it is looked** which trees are adrift: those that are not the document's,
   with their shadow trees and what is in their templates (`Arena::adrift`). It is done between
   tasks, when there are twice as many nodes as were left the last time, and 20,000 more at
   least, or when scripts have made 64 MiB of canvases and pictures.
2. **Whatever here goes by a node of a tree keeps all of it:** an event that has been there, a list
   or a walk of it, a range that ends in it, a picture on its way that will be told that it
   came. An observer that watches a node does not keep it, as the standard has it. This list
   (`gone::name_all`) errs on the side of keeping.
3. **The engine says of the rest which a script still has a way to.** For each tree the objects of
   its nodes, and the listeners that only they have, are put together in one list, and each of
   the objects is a weak key to that list. Then the glue lets go of them and has the engine
   collect. If one is still there, all of its tree is, with everything on it, and is kept again
   as before. If none is, nobody can tell that the tree was ever there, and it goes.
4. **A stale handle finds nothing.** Nodes have generations (ADR 018), so what was missed names
   no other node than the one it was for.

## Alternatives rejected

**Counting how often each node is held.** A row whose listener says `row.remove()` holds itself.
That is what nearly every page writes.

**Forgetting the object of a node when a script has let it go, and making another later.** What
the script had put on it would be gone, and `===` would say that it is another.

**Our own cells in the engine's heap,** which it would trace through the arena. It needs a trait
whose implementation is `unsafe`.

## Consequences

- The page above stays at 72 MB, and gets its work done in a third of the time.
- A look costs two collections. As the next one waits for twice as many nodes, it is a small
  part of what making them has cost.
- A `WeakRef` to an element can now come up empty, as in other browsers.
- A tree that has a frame in it is kept until the frame is forgotten.

## Verification

- `crates/px-script/tests/gone.rs`: what a script has a way to by a variable, a function, a
  listener, a style, a list, a range, a walk or an event stays with what is on it; so do shadow
  trees, templates and other documents; rows that hold themselves go; a picture that nobody holds
  is told that it came; and canvases give their pixels back.
- `crates/px-dom` `adrift`: what hangs together.

This is wrong if a script ever finds an element without what it put on it, or finds nothing
where it had an element.
