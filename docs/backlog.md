# Backlog

Out-of-phase defects land here, not in the current phase. Phases that absorb
every defect they encounter never close.

Format: one entry per defect.

```

## <short title>
- **Found in:** phase NN, <crate or file>
- **Belongs to:** phase NN (or: unassigned)
- **What:** <the defect, concretely>
- **Why deferred:** <why it is not this phase's work>
```

---

## Release-artifact scan for test-only capabilities

- **Found in:** phase 0, `.github/workflows/gate.yml`
- **Belongs to:** phase 8 (local CA anchor) and phase 12 (testdriver shim), and
  must exist before either ships
- **What:** §14.4 requires CI to scan built release binaries for the test CA's
  fingerprint and the WebDriver/automation entry symbols, and fail if either is
  present. Symbol absence in the artifact, not a feature flag being off — flags
  get enabled by accident. No such job exists.
- **Why deferred:** neither capability exists yet, so the scan would assert the
  absence of something that was never there and would pass for the wrong
  reason. It must land in the same phase as the capability it polices, not
  after it.

## Symbol audit for network and filesystem confinement

- **Found in:** phase 0, `CLAUDE.md`
- **Belongs to:** phase 3 (network side), phase 13 (filesystem side)
- **What:** the working agreement states "No network calls outside px-net and
  px-update. No filesystem access outside px-broker and px-store. CI enforces
  by symbol audit." CI does not. The rule is currently a convention.
- **Why deferred:** every crate is empty, so the audit has nothing to inspect
  and no baseline to hold. It needs to arrive with the first crate that could
  violate it, which is px-net in phase 3.

## Miri, ASAN, TSAN, loom and fuzz jobs

- **Found in:** phase 0, `.github/workflows/gate.yml`
- **Belongs to:** phase 1 (fuzz + loom, px-ipc), phase 2 (ASAN/TSAN,
  px-sandbox), phase 4 (Miri, px-dom)
- **What:** §4.5 requires Miri on px-dom, px-ipc and px-store unit tests, ASAN
  and TSAN builds of px-sandbox, loom for lock-free code in px-ipc, and
  cargo-fuzz targets for every parser and every IPC deserializer. None exist.
- **Why deferred:** each covers a crate that is currently an empty skeleton.
  Adding them now would mean six green jobs that inspect nothing, which is
  worse than no job — a passing check nobody has read is a check people stop
  reading.

## Windows half of the reproducibility gate does not vary the username

- **Found in:** phase 0, `.github/workflows/gate.yml`
- **Belongs to:** unassigned; revisit if a username ever reaches a binary
- **What:** gate check 2 asks for hashes reproducible across machines with
  different paths *and usernames*. The Linux job creates a second user and
  builds as them. On a hosted Windows runner a second interactive account is
  not practical, so the Windows job varies path, `HOME` and `CARGO_HOME` only.
- **Why deferred:** the residual risk is narrow — a username reaches a binary
  through a path, and paths are remapped — but that is an argument rather than
  a test, and it is recorded as one in `docs/phase-00-gate-report.md`.

## GitHub runner kernel features for the sandbox suite

- **Found in:** phase 0, while writing the CI matrix
- **Belongs to:** phase 2, confirmed by phase 17
- **What:** the sandbox gates need Landlock, seccomp-bpf and unprivileged user
  namespaces on the Linux runner. Hosted runner kernels may not offer all
  three, and §14.5 already flags that several distributions restrict
  unprivileged user namespaces by default.
- **Why deferred:** phase 2's ADR on the Linux fallback ladder is where this
  gets decided. Worth knowing before that ADR is written that CI itself may be
  one of the environments where the sandbox is unavailable.

## deny.toml licence allowlist is speculative

- **Found in:** phase 0, `deny.toml`
- **Belongs to:** phase 3
- **What:** the allowlist permits what §3's named dependencies are expected to
  carry. It has never matched a real crate, and cargo-deny warns about every
  unused allowance.
- **Why deferred:** correcting it against reality requires having the
  dependencies. Prune it when phase 3 lands the first ones.

## IPC has no request/response correlation id

- **Found in:** phase 1, `crates/px-ipc/src/message.rs`
- **Belongs to:** phase 2, with the socket transport
- **What:** `Request` and `Response` carry no id, so if a reply is ever lost or
  reordered, response N answers request N-k and **neither side can detect it**.
  `serve_once` closes the channel on any reply failure, which makes the state
  unreachable today rather than merely unlikely — but the protocol has no way
  to notice if a future caller is less strict.
- **Why deferred:** it is a wire-format change, and the transport is being
  replaced in phase 2 anyway (ADR 005). Doing both at once is one migration
  instead of two.

## Spec amendments owed after audit 001

- **Found in:** phase 1, `docs/spec-audit-001.md`
- **Belongs to:** whoever next edits the spec; several block later phases
- **What:** thirteen findings. The spec is factually wrong in §14.5 (the Linux
  sandbox is four mechanisms, not one, and "the sysctl" has three spellings),
  §2.1 (Cargo cannot template a `[[bin]]` name), §2.2 (allowlist), §8 (tells a
  maintainer to commit archives ADR 002 forbids), and §3/§9 Phase 1 (handle
  passing, never delivered and moving to px-sandbox). §11 has no supply-chain
  row and no row for the gate checks being the least-reviewed code. §13 is
  missing four decisions that are now open.
- **Why deferred:** amending the spec mid-phase, unattended, is how a
  specification stops being a shared reference. These are recorded and should
  be applied deliberately, together, by someone who can weigh them.

## Nobody owns the broker's audit log or the consent prompts

- **Found in:** phase 1, audit 001 finding 7
- **Belongs to:** unassigned — needs a phase
- **What:** §3 and §7.3 both assign the audit log to the broker. What exists is
  a 256-entry in-memory ring buffer that a hostile channel can flush with 256
  denials, which is exactly what an attacker generates. Not append-only, not
  durable, not user-readable. Phase 21's gate ("every tool call denied *and*
  logged") inherits it. §3 also assigns consent prompts to the broker and no
  phase builds them.
- **Why deferred:** it is a phase-assignment question, not a defect to fix in
  place. The ring buffer is an honest Phase 1 skeleton; what is missing is
  anyone owning its replacement.

## Where the compat replay runs

- **Found in:** phase 1, audit 001 finding 6
- **Belongs to:** before phase 23, which has no venue without it
- **What:** ADR 002 keeps the traffic archives out of this public repository.
  §8's replay therefore cannot run here at all, and Phase 23's gate ("compat
  suite green on all forty sites") has nowhere to execute.
- **Why deferred:** it depends on the site list, which is the user's to write.

## No test asserts the content process's environment is empty

- **Found in:** phase 1, audit 001 finding 10
- **Belongs to:** phase 2
- **What:** `env_clear()` appears exactly once — at the call site. Nothing
  asserts the child sees an empty environment, and it is currently the *only*
  enforcement of invariant 1's "no ambient authority" before the sandbox
  exists.
- **Why deferred:** phase 2 is building the spawn path and will own this.

## px-css cannot be forbid(unsafe_code) — a hard rule will have to bend

- **Found in:** phase 1, `docs/research/stylo-requirements.md`
- **Belongs to:** an ADR before phase 5, and an amendment to `/CLAUDE.md`
- **What:** stylo's `TElement` trait declares six `unsafe fn` methods, so any
  crate implementing it must write `unsafe fn` — which `#![forbid(unsafe_code)]`
  rejects outright. Verified by compiling a probe against the pinned toolchain:
  `error: implementation of an 'unsafe' method`. `/CLAUDE.md`'s first hard rule
  and Phase 0's gate check 4 both say every crate but `px-sandbox` carries
  `forbid(unsafe_code)`.
- **Why deferred:** it is a rule change, and the useful version is *narrower*
  than a waiver. The research note proposes: `unsafe fn` declarations permitted
  in `px-css`, but zero `unsafe` blocks and zero `unsafe impl` — greppable, and
  enforceable by `ci/gate-unsafe-headers.sh` as a distinct rule rather than an
  exemption. Decide it before Phase 5, not during.

## stylo's build script breaks the reproducible-build gate

- **Found in:** phase 1, `docs/research/stylo-requirements.md`
- **Belongs to:** an ADR before phase 5
- **What:** stylo's `build.rs` shells out to Python 3 and Mako. Invariant 7 says
  same source plus same toolchain gives the same binary hash; a build that
  depends on an external interpreter and a template library does not, and Phase
  0's reproducibility gate has held since the workspace was empty.
- **Why deferred:** the options — pin and vendor the generator, commit its
  output, or accept a documented exception to invariant 7 — are a decision, and
  invariant 7 is load-bearing enough that it should not be amended by whoever
  happens to hit this first.

## Phase 4's gate omits the mutation-side snapshot path stylo needs — CLOSED

- **Found in:** phase 1, `docs/research/stylo-requirements.md`
- **Belongs to:** phase 4
- **What:** stylo's invalidation needs prior-state snapshots recorded on the
  mutation path (`ServoElementSnapshot`-shaped, keyed by an opaque node id).
  That is a `px-dom` feature, it is absent from Phase 4's gate, and retrofitting
  it means touching every attribute setter twice.
- **Why deferred:** phase 4 owns it; recorded now so the gate can be written
  with it rather than amended after.
- **Closed in phase 4.** `crates/px-dom/src/snapshot.rs` and the attribute
  mutators on `Arena`. Modelled in this crate's types rather than importing
  stylo, which is a Phase 5 dependency and would need an ADR — and a Phase 4
  crate depending on the thing Phase 5 exists to try is backwards. `ElementState`
  is absent for the same reason: it is stylo's, and there is no state to record
  until something computes style.
- **What is gated, and how:** twelve tests, plus a source check in
  `ci/gate-dom.sh`. The source check is the load-bearing one. A sink that
  reaches into `NodeData::Element { attrs }` and pushes directly builds exactly
  the right tree and passes the whole conformance corpus; it is wrong only in
  that nothing recorded what the attribute used to be. A first attempt to test
  that failed instructively — the test called the arena method directly, so
  rewriting the sink to bypass the arena left it green.
- **Still owed by Phase 5:** the `has_snapshot` / `handled_snapshot` bits are
  derived from the table rather than stored on the node, and `ElementState`
  has no representation yet. Both are Phase 5's to reconcile with stylo's
  actual `ElementSnapshot` trait.

## Style fixtures must run with debug assertions on

- **Found in:** phase 1, `docs/research/stylo-requirements.md`
- **Belongs to:** phase 5
- **What:** stylo's `ElementDataWrapper` is an `UnsafeCell` whose aliasing check
  is `#[cfg(debug_assertions)]` only. In a release build, aliasing is silent
  undefined behaviour rather than a panic — and `parallel.rs`'s module doc
  claiming "we'll generally panic if something goes wrong" is stale relative to
  `data.rs` at the same commit.
- **Why deferred:** phase 5 owns the fixtures; the constraint needs to be in
  their CI job when it is written.

## Miri is not run on px-ipc

- **Found in:** phase 1, `.github/workflows/gate.yml`
- **Belongs to:** phase 2
- **What:** build-spec §4.5 names Miri on `px-dom`, `px-ipc` and `px-store`
  unit tests. `px-ipc` now exists and has 15 of them; there is no Miri job.
- **Why deferred:** Miri needs a nightly toolchain, and ADR 006 fences nightly
  to `fuzz/` with a CI assertion that nothing else resolves to it. Adding a
  second nightly consumer means amending that ADR, which is a decision rather
  than a chore. `px-ipc` has no `unsafe` and no FFI, so what Miri would add
  today is UB detection in `std` calls — real but not urgent.

## check_not_serializable cannot see an aliased derive macro

- **Found in:** phase 1, `ci/check_not_serializable.py`
- **Belongs to:** unassigned
- **What:** `use serde::Serialize as Ser; #[derive(Ser)]` passes the textual
  check.
- **Why deferred:** the structural check beside it — `px-broker` has no `serde`
  dependency, so it cannot name the trait under any alias — is what actually
  holds the property. Defeating the textual check requires a deliberate hand
  *and* adding the dependency the other check rejects. Recorded so nobody
  mistakes the textual check for the guarantee.

## Orphaned pipes leak a worker thread per restart

- **Found in:** phase 1, `crates/px-broker/src/lib.rs`
- **Belongs to:** phase 17
- **What:** if a content process orphans its stdout to a grandchild and exits,
  killing the child does not close the pipe, so the reader thread stays blocked
  forever. Measured at exactly one leaked thread per restart. `MAX_RESTARTS`
  now bounds it at 8 per process.
- **Why deferred:** the real fix is process-tree teardown — Windows job objects
  and Linux cgroups — which is phase 17's work. The cap turns an unbounded leak
  an attacker drives into a bounded one.

## Destroying a frame leaves its handle in every capability set

- **Found in:** phase 1, `crates/px-broker/src/lib.rs`
- **Belongs to:** the phase that adds `Request::DestroyFrame`
- **What:** `FrameTree::destroy` frees the slot but touches neither the
  owner's `ChannelCaps::hosts` nor any viewer's `ChannelCaps::visible`. Today
  that is unreachable — `destroy` has no caller outside tests and `dispatch`
  handles only `Ping`, `Echo` and `FrameHost` — but `destroy`'s own doc
  comment anticipates `Request::DestroyFrame` arriving, and the obvious
  wrapper for it inherits the problem.

  There is no capability confusion. `can_see` and `holds_frame` both consult
  `FrameTree::owner` first, so a destroyed frame fails closed however stale
  the sets are, and slot reuse bumps the generation. The defect is unbounded
  growth, and it has a second half that is easy to miss: `close_channel`
  builds its `live` set by unioning every channel's `hosts`, so stale `hosts`
  entries keep the matching stale `visible` entries alive through the very
  purge that was added to stop those sets growing without bound.

  Verified rather than reasoned about: a temporary in-crate test destroyed a
  granted frame, closed an unrelated channel, and asserted both halves —
  `hosts` retained the frame and the viewer's `visible` entry survived the
  purge. Both passed. The test was reverted; it belongs to the phase that
  makes the path reachable.
- **Why deferred:** phase discipline. It is not a phase 1 gate item, no wire
  message reaches it, and inventing `Broker::destroy_frame` now to fix a
  defect nothing can trigger is exactly the scope creep the backlog exists to
  absorb. Recorded so the wrapper is written with the capability sets in mind
  rather than discovered leaking later.

## No ASAN or TSAN build of px-sandbox in CI — CLOSED

- **Found in:** phase 2, `crates/px-sandbox/`
- **Closed by:** ADR 011 and `ci/gate-sanitizers.sh`, phase 2.
- **What it was:** the crate's CLAUDE.md stated as a local invariant that ASAN
  and TSAN builds run in CI, and none existed. Phase 2 had just given this
  crate the project's entire `unsafe` surface, which made the gap worse than
  the wording admitted.
- **How it closed:** ADR 011 amended ADR 006's nightly fence to admit exactly
  one further consumer — the same pinned nightly, named explicitly so the
  directory override and its CI assertion are untouched, and building only
  test binaries that never ship. ASAN runs on both platforms, TSAN on Linux
  only. The sanitizer is proved able to fail before a clean run is trusted.

## A content process exiting with code 259 reads as still running on Windows

- **Found in:** phase 2, `crates/px-sandbox/src/windows.rs`
- **Belongs to:** unassigned
- **What:** `GetExitCodeProcess` reports `STILL_ACTIVE` (259) for a running
  process, so `Child::try_wait` cannot distinguish that from a process that
  genuinely exited with code 259. `is_alive` would report a dead content
  process as live, and the supervisor would keep serving a channel whose peer
  is gone until the deadline reaps it.
- **Why deferred:** the ambiguity is in the Win32 API rather than in this code,
  and the fix is to wait on the process handle — `WaitForSingleObject` with a
  zero timeout — and use `GetExitCodeProcess` only to retrieve the code once
  the handle is known signalled. That is a small change, but it belongs with
  the Phase 17 work that revisits process teardown rather than being slipped in
  after the gate passed. The exposure today is bounded: `px-content` exits 0 or
  is killed, `next_request`'s deadline catches a silent peer regardless, and
  nothing chooses 259.

## The aarch64 seccomp syscall numbers have never been executed

- **Found in:** phase 2, `crates/px-sandbox/src/linux.rs`
- **Belongs to:** the phase that adds an aarch64 CI runner
- **What:** `DENIED_SYSCALLS` carries a second table for `aarch64`, and CI runs
  `x86_64` only. The x86_64 table is exercised on every Linux gate run; the
  aarch64 one is compiled at most. A wrong number there denies a syscall a
  renderer needs — a crash — or, worse, fails to deny one of the escape
  primitives while the code still reads as denying it.
- **Why deferred:** it needs an aarch64 runner, which is infrastructure rather
  than code. The structural tests (`sandbox_policy_*` in `linux.rs`) check the
  filter's *shape* on whichever architecture they run on, so a malformed
  program is caught; what they cannot check is whether 117 is really `ptrace`
  on this ABI. Recorded so the table is treated as unverified rather than as
  tested-by-association with the x86_64 one.

## The unsafe baseline does not count C or assembly

- **Found in:** phase 3, `ci/unsafe-audit.sh`
- **Belongs to:** unassigned, but it matters from now on
- **What:** the audit counts `unsafe` tokens in Rust sources. ADR 016 brought
  in `ring`, which is 120,164 lines of assembly and 5,413 lines of C. The
  audit reports it as 230 tokens. That is not a rounding error, it is the
  metric failing to see the majority of what was accepted — and it will be
  wrong in the same direction for every future dependency with a native core,
  which for a browser means the GPU stack, the font shaper and the image
  decoders.
- **Why deferred:** the fix is a decision rather than a line of code. Counting
  C and assembly lines alongside Rust `unsafe` tokens puts two
  non-comparable numbers in one file, and a combined total would be
  meaningless. The honest options are a second baseline for native code, or a
  per-crate note recording what the count omits. Both change the shape of
  `ci/unsafe-baseline.json` and what the supply-chain gate compares, so it
  wants doing deliberately rather than in the middle of a phase that needed a
  TLS stack. Recorded now because the number is already misleading, and the
  ADR that made it so says as much.

## px-net is a library, not a process, and making it one needs ADR 009 first

**Done 2026-12-23 (ADR 064):** the cut is below partitions, so the messages have no word for
one, and ADR 009 was not needed for it. What follows is how it was seen before.

- **Found in:** phase 3, `crates/px-net/`
- **Belongs to:** the phase that settles ADR 009, or Phase 4 — whichever comes
  first
- **What:** §9 Phase 3 asks for "`px-net` as its own process". It is a library.
  Everything else the phase names is built — rustls, HTTP/1.1, partitioned
  pools, the PSL — but the process boundary is not, and the gate does not
  check for it, so a passing gate does not mean the phase is complete.
- **Why deferred, specifically:** the broker→px-net vocabulary has to name a
  destination and a partition for each fetch, and `ci/gate-ipc.sh` forbids the
  field names `origin`, `partition`, `partition_key`, `channel` and friends
  anywhere under `crates/px-ipc/src/`. That rule is right for the
  content→broker direction it was written for — a content process must never
  describe its own authority — and the broker→px-net direction is a different
  relationship, because the broker *is* the authority and px-net is downstream
  of it.

  Renaming the fields to slip past the regex would be gaming a check this
  project put there deliberately, so the honest options are: a reasoned
  amendment to the gate that scopes the ban by direction; or a design where
  px-net learns the partition from *which channel* the request arrived on,
  which is invariant 9 in its strongest form but costs a channel per
  partition.

- **Phase 4 came and went without it, deliberately.** The "whichever comes
  first" above named Phase 4 as a possible owner, so this records that the
  answer was no rather than letting the clause expire unread. Both options are
  ADR 009 decisions — one weakens a check this project wrote on purpose, the
  other spends a channel per partition — and ADR 009 is marked PROPOSED with a
  note that it was not taken on the standing authorisation. Choosing between
  them unattended is exactly what that note exists to prevent.
- **It is now unowned.** No phase in §9 names it, and the two candidate phases
  have both passed. That is the state to fix, not the design.

  Both are protocol-shape decisions, and ADR 009 — the IPC protocol shape — is
  marked PROPOSED with an explicit note that it was **not** taken on the
  standing authorisation because it is a design with several defensible shapes
  and consequences reaching Phase 21. Deciding this would be deciding that,
  quietly, from underneath.

## The fuzz campaign uses one -max_len for targets with different boundaries — CLOSED

- **Found in:** phase 3, `ci/gate-fuzz-smoke.sh` and the campaign workflow
- **Closed by:** `ci/gate-fuzz-smoke.sh`'s `max_len_for`, phase 3, in the
  commit after the one that recorded the campaign.
- **What it was:** `-max_len` was 1,100,000 for every target. That number was chosen in
  Phase 1 to straddle `px-ipc`'s `MAX_MESSAGE_BYTES` of 1,048,576, and for the
  IPC targets it is exactly right. The HTTP targets have different limits —
  `MAX_BODY_BYTES` at 32 MiB and `MAX_CHUNK_BYTES` at 8 MiB — and the campaign
  never approached either, so those boundaries are unfuzzed while the gate item
  reads as passed.
- **How it closed:** a per-target value. The HTTP targets get 8,500,000,
  just past `MAX_CHUNK_BYTES`; everything else keeps 1,100,000. Deliberately
  not 32 MiB, for the reason below.
- **Why it was deferred one commit:** raising the global `-max_len` to 32 MiB would make every
  target spend its budget generating enormous inputs instead of exploring
  structure, which would make the *IPC* coverage worse to improve the HTTP
  coverage. The fix is a per-target `-max_len`, which means the campaign matrix
  and the smoke script both learn that targets differ — a small change to two
  files and a slightly less uniform gate. Recorded rather than done because the
  Phase 3 gate report already states plainly what was and was not covered, and
  changing the fuzzing harness while recording a campaign result would mean the
  recorded numbers came from a configuration that no longer exists.

## px-net is a library, not a process — carried out of Phase 3

**Done 2026-12-23 (ADR 064).**

- **Found in:** phase 3, `crates/px-net/`
- **Belongs to:** the phase that settles ADR 009
- **What:** §9 Phase 3's first words are "`px-net` as its own process". Phase 3
  merged without it. Everything else the phase names is built and gated;
  the process boundary is not, and the gate does not check for it — so a green
  Phase 3 does not mean a complete one, and this entry is the record of that.
- **Why it stopped:** a broker→px-net fetch request must name a destination and
  a partition, and `ci/gate-ipc.sh` forbids those field names anywhere under
  `crates/px-ipc/src/`. That rule is correct for the direction it was written
  for — a content process must never describe its own authority — and
  broker→px-net is a different relationship, because the broker *is* the
  authority. The ways out are a gate amendment scoping the ban by direction, or
  a design where px-net learns the partition from which channel a request
  arrived on. Both are protocol-shape decisions, and ADR 009 is marked PROPOSED
  with an explicit note that it was not taken on the standing authorisation.
  Renaming the fields to slip past the regex would be gaming a check this
  project put there deliberately.
- **What it costs meanwhile:** invariant 1 is not yet violated, because nothing
  routes a content process's fetch through the broker — `px-content` does not
  fetch at all. The debt becomes real the moment something does, which is
  Phase 4 onward. That is the deadline this entry has.

## The string interner is a cross-document channel until Phase 14

- **Found in:** phase 4, ADR 017
- **Belongs to:** phase 14 (out-of-process iframes)
- **Settled 2026-12-23** (ADR 065): documents of different origins or tabs never share a
  process. Those of one origin under one page still do, by design.
- **What:** `string_cache`, reached through `html5ever`, keeps a
  **process-global** dynamic atom set behind sharded locks. Interning a string
  that is already present is measurably cheaper than interning a new one, so
  interner occupancy is readable by timing. Where two documents from different
  sites share a process, that is a cross-document channel.
- **Why it is not a Phase 4 fix:** the mitigation is process separation, and
  build-spec §9 schedules that for Phase 14 — *"without this, 'one process per
  site' is a claim rather than a property."* Nothing px-dom can do in Phase 4
  closes it; writing our own interner would only move the same shared state.
- **What it costs meanwhile:** the same as every other thing Phase 14 exists to
  fix. This entry exists so that a cross-origin timing result during Phase 14
  is recognised as a known consequence of a Phase 4 decision rather than
  investigated from scratch.
- **Deadline:** Phase 14. The Phase 13 cross-site leak harness is the cheapest
  place to point a test at it first.

## `ci/unsafe-audit.sh` counts crates that are never compiled

- **Found in:** phase 4, ADR 017
- **Belongs to:** whenever the baseline stops being readable
- **What:** the audit runs `cargo vendor` and counts `unsafe` tokens in every
  vendored crate, across all targets. `redox_syscall` contributes 178 tokens
  for an operating system this project does not target. The number is a
  ceiling, which is the correct direction for a gate — it never under-counts —
  but it is drifting away from "unsafe that could run on a user's machine."
- **Why it is not done now:** the gate's job is to detect *movement*, and it
  does that correctly today. Filtering by target would make the absolute number
  more meaningful and the delta no more meaningful, at the cost of teaching the
  audit about target resolution.
- **What it costs meanwhile:** every ADR that quotes the baseline has to say
  which part of it ships. ADR 017 does; ADR 016 had to do the same thing for a
  different reason (`ring`'s C and assembly, which the audit cannot see at
  all). Two ADRs in a row needing a footnote on the same metric is the signal
  that this is worth fixing.

## px-dom's CLAUDE.md claimed Miri ran, and it never has — CLOSED

- **Found in:** phase 4, `crates/px-dom/CLAUDE.md`
- **Belongs to:** phase 4, once the html5ever integration lands
- **What:** the file has said "Miri runs this crate's unit tests in CI" since
  Phase 0. No Miri job exists. The line has been corrected in place rather
  than deleted, under a "Not true yet" heading, because a false assurance that
  is quietly removed leaves nobody knowing it was ever claimed.
- **Why it is worth making true:** px-dom is `#![forbid(unsafe_code)]`, so
  Miri finds nothing in this crate's own code and would be theatre today. It
  stops being theatre the moment the `TreeSink` integration means these tests
  drive `tendril`, `smallvec` and `string_cache` — about 800 unsafe tokens of
  dependency (ADR 017) that no other check in this project exercises at
  runtime. `ci/unsafe-audit.sh` counts them; nothing runs them.
- **What it costs meanwhile:** the dependency unsafe that html5ever brought in
  is accounted for and unexercised. That is the gap ADR 017 accepted and this
  is where it gets closed.
- **Closed in phase 4.** ADR 022 and `ci/gate-miri.sh`. Five suites, on the
  nightly ADR 006 pins, by the mechanism ADR 011 established. It found
  something on the first run: `tendril` does integer-to-pointer casts, so
  Miri's provenance tracking is weakened for the crate holding every string in
  the DOM — a green run says less about `tendril` than about the rest. The
  deep-nesting, generation-exhaustion and conformance suites remain out of
  reach and are named in the ADR rather than left implied.

## html5ever's tree builder is quadratic in nesting depth

- **Found in:** phase 4, measured in `crates/px-dom/src/sink.rs`
- **Belongs to:** nobody yet; mitigated, not fixed
- **What:** html5ever's stack of open elements grows with the input's nesting
  however shallow the tree we actually build, and the spec's "has an element in
  scope" tests scan it on every start tag. §4.4's depth limit bounds *our* tree
  and does nothing about that stack. Release measurements on nested `<div>`s:
  2,000 → 11 ms, 4,000 → 44 ms, 8,000 → 192 ms, 16,000 → 686 ms, against an
  arena cost that doubled rather than quadrupled. A five-megabyte file of
  nothing but `<div>` extrapolates to roughly three quarters of an hour.
- **Mitigated by:** `px_dom::parse` feeding the parser in 8 KB chunks and
  stopping once the tree has refused eight pieces of content, reported as
  `Dom::abandoned`. A million-deep document now costs about 65 ms. Tests cover
  both directions: the bomb is bounded, and neither a large shallow document
  nor legal 400-deep nesting is abandoned.
- **Why it is still here:** the mitigation bounds the damage, it does not make
  the tree builder linear. Anything that drives html5ever *without* going
  through `px_dom::parse` — a future incremental or streaming parse path, or
  anything that calls `.one()` — gets the quadratic behaviour back with no
  warning. The durable fix is upstream, or a bound inside the tree builder,
  neither of which is Phase 4 work.
- **Deadline:** revisit when Phase 13 adds streaming navigation, which is the
  first thing likely to want its own feed loop.

## Upstream whatwg/html#12118 to html5ever

- **Found in:** phase 4, ADR 019
- **Belongs to:** whenever html5ever is next upgraded
- **What:** `<?target data?>` became a `ProcessingInstruction` node in 2025
  (whatwg/html#12118). html5ever 0.39 predates it and produces the older bogus
  comment, which is 88 of the 105 conformance failures. Chromium is
  implementing the change too (issues.chromium.org/issues/481087638).
- **Why it is not fixed here:** the change is in html5ever's tokenizer, and
  ADR 019 rejected forking the one dependency whose value is being the widely
  tested version. Contributing it upstream is the version of this that is
  worth doing.
- **What to do when it lands:** delete the exclusion in
  `crates/px-dom/tests/html5lib.rs` rather than resizing
  `EXPECTED_PROCESSING_INSTRUCTION`, and raise the whole-corpus floor. The
  assertion message says so, because adjusting the number is the tempting
  move at that moment.

## Phase 11 inherits six conformance exclusions

- **Found in:** phase 4, ADR 019
- **Belongs to:** phase 11 (JavaScript)
- **What:** six `scripted_*` corpus tests run `<script>` that mutates the DOM
  mid-parse. They are excluded from the graded conformance figure because no
  Phase 4 work could pass them.
- **What to do:** when Boa lands, delete the `NeedsScripting` exclusion and
  the `EXPECTED_NEEDS_SCRIPTING` constant. They become real failures at that
  point, which is correct — they will be measuring something this project can
  then actually do.

## px-dom has a testing-only symbol and no release-artifact scan

- **Found in:** phase 4, `crates/px-dom/src/arena.rs`
- **Belongs to:** whenever px-content links px-dom
- **What:** `Arena::force_generation_to_last` is `#[cfg(feature = "testing")]`
  and §14.4 asks for a release-artifact scan for symbols like it. There is
  none.
- **Why not now:** no shipping binary links px-dom, so the scan would find
  nothing whether the feature was on or off. That is the same conclusion
  `ci/gate-network.sh` reached and recorded for `client_config_trusting`, and
  a check that cannot fail reads as assurance while providing none.
- **What to do:** add the scan to `ci/gate-dom.sh` when px-content takes the
  dependency, following the pattern `ci/gate-sandbox.sh` uses for
  `PX_TEST_FORCE_SANDBOX_UNAVAILABLE`.

## Phase 5 must match web_atoms 0.2.6, or the atoms are two different types

- **Found in:** phase 4, `docs/research/stylo-requirements.md` item 4
- **Belongs to:** phase 5, before stylo is added
- **What:** the note says to *"verify the `web_atoms` version agreement between
  your pinned `html5ever` and your pinned `stylo` before writing the tree
  builder."* Half of that is now checkable and checked: `px-dom` reaches
  `web_atoms 0.2.6` through `html5ever 0.39` / `markup5ever 0.39`, and
  `html5ever::LocalName` *is* `web_atoms::LocalName` — element names are
  already stored in the interner stylo's `SelectorImpl` names, not converted at
  a boundary.
- **What is not checkable yet:** the other half. Stylo is not a dependency, so
  nothing here can confirm which `web_atoms` it pins.
- **Why it matters:** `web_atoms` uses static atom sets generated at build
  time. Two versions in the tree are two unrelated types with the same name,
  and the failure is a type error at the `TElement` boundary at the worst
  possible moment — the first hour of the phase §9 already calls the riskiest.
- **What to do:** check `stylo`'s `web_atoms` requirement *before* adding it,
  and if it disagrees, resolve the version before writing a line of the trait
  impls. A `cargo tree -d web_atoms` showing two versions is the failure.

## The borrowed style view, deferred out of Phase 4

- **Found in:** phase 1, `docs/research/stylo-requirements.md` §4 item 2
- **Belongs to:** phase 5
- **What:** `StyleView<'_>` / `StyleNode<'dom>` — `Copy`, two words,
  `Send + Sync`, constructed only through a generation-checked lookup, unable
  to outlive the tree borrow. The type `px-css` implements `TNode`/`TElement`
  on. The note says to build it in Phase 4.
- **Why deferred:** ADR 021. The note gives one reason for the Phase 4 timing —
  *"its whole value is that it forces the arena and slot layout decisions
  early"* — and those decisions are made and recorded without it (ADRs 018 and
  020, plus §3.5's packing). Writing the type now means writing it against an
  inferred shape (§3.3 is marked `[I]`) of a trait the same note records as
  churning: 24 releases in 28 months, breaking changes in most, a supertrait
  added as recently as 2026-06-30.
- **What Phase 5 must check first:** whether the arena actually supports it. If
  slot layout, `NodeId`'s width, or the opaque packing has to change to write
  `StyleNode`, ADR 021 was wrong in its central claim and should say so rather
  than the difficulty being absorbed as ordinary Phase 5 friction.

## The Phase 4 campaign predates dom_parse and does not cover it — CLOSED

- **Found in:** phase 4
- **Belongs to:** phase 4, before it closes
- **What:** campaign run 34434827530 was launched at `a599761`, several commits
  before `dom_parse` existed. It fuzzes `dom_stale_handle` and `dom_mutation`
  and no parser at all.
- **Why it matters:** this is the project's recurring failure, arriving by a
  third route. Phase 1's campaign reported clean for 24 hours against a default
  `-max_len` that put the code out of reach; Phase 3's ran before the HTTP
  targets had a `-max_len` that straddled their own limits; this one would
  report clean against a matrix written before the target existed.
- **What to do:** re-run the campaign at a commit that includes `dom_parse`
  before calling Phase 4 done, and put both results in the gate report. The
  first run's numbers are still worth having — they cover the arena targets —
  but they do not satisfy the gate item on their own.
- **Done, and it turned up a second shortfall.** The first run completed clean
  (11 shards, 30.7bn executions). Reading its numbers showed `dom_mutation` had
  received eight CPU-hours against a gate item that says twenty-four — the
  campaign total was 44 hours, which is true of the campaign and not of the
  item. The matrix now gives that target six shards.
- **Closed by run 34483936230** — 19 shards, 28.2bn executions, clean, with
  three `dom_parse` shards and six for `dom_mutation`. Run 34453317232, named
  here earlier, was cancelled and replaced; it never produced numbers. Both
  results are in `docs/phase-04-gate-report.md`, and the `-max_len` check is
  written up there because it needed interpreting this time: `-len_control`
  ramps `lim:` up from the largest seed, so two targets end below their
  configured ceiling without the flag having been ignored.

## Miri still does not run on px-ipc or px-store

- **Found in:** phase 4, ADR 022
- **Belongs to:** unassigned; px-store has no implementation yet
- **What:** build-spec §4.5 names Miri on `px-dom`, `px-ipc` and `px-store`.
  ADR 022 covers `px-dom` only, and supersedes the earlier "Miri is not run on
  px-ipc" entry's stated blocker — the ADR 006 fence is no longer the obstacle,
  because ADR 022 shows the mechanism ADR 011 established works for a third
  consumer.
- **What is left:** `px-ipc` has no `unsafe` and no dependency with unsafe in
  its test paths, so Miri over it checks UB in `std` calls — real but thin, and
  that reasoning has not changed. `px-store` is still a skeleton.
- **What to do:** wire `px-ipc` when it gains a dependency whose unsafe its
  tests execute, and `px-store` when it exists. `ci/gate-miri.sh` is written to
  take more crates without restructuring.

## Open: can a live range's start come to follow its end? — ANSWERED, it was a defect

- **Found in:** phase 4, by the mutation fuzz harness once it was taught to
  create ranges
- **Belongs to:** unassigned — it is a question, not a defect
- **What:** a sequence of individually legal mutations ends with a range whose
  `compare_boundaries(start, end)` is `After`, with both boundary points still
  valid. Not a dangling range: a span that runs backwards.
- **What is not known:** whether that is a defect in `Arena`'s implementation
  of the DOM's mutation rules, or inherent to `(node, offset)` boundary points.
  Moving a container carries its boundary points with it and no rule re-checks
  ordering; but every inversion reachable by hand turns out to be corrected by
  the removal and insertion rules. The fuzzer's sequence is 33 operations and
  spends part of it with subtrees detached, where the comparison has no answer.
- **Recorded as** an `#[ignore]`d test with the reproducer,
  `crates/px-dom/tests/open_questions.rs`, per `/CLAUDE.md`: *"If a spec is
  ambiguous, encode the ambiguity as an #[ignore] test with a comment and
  raise it. Do not guess."* Deliberately outside `ci/gate-dom.sh`'s suite list,
  and named to avoid its filters — an open question should not be dressed as
  either a pass or a failure.
- **How to settle it:** reduce the sequence to something readable and check
  each step against the spec's remove and insert algorithms.
- **Settled that way, and the answer was "defect".** Delta-reducing the 34
  operations to 16 showed the range had been inverted *before* the mutation
  that appeared to invert it. Two bugs, both mine:
  `compare_boundary_points`'s last step was a bare `Some(Before)`, justified by
  an earlier step having mirrored the call — which only holds when `precedes`
  gives an answer. And `precedes` walked from `document()` alone, so every pair
  inside a detached subtree was incomparable, so the fall-through fired
  constantly. A range built in a fragment compared as correctly ordered while
  being inverted, and only told the truth once a mutation collapsed an endpoint
  into an ancestor relationship — at which point the inversion looked like
  something that mutation had caused.
- **Now:** `precedes` orders within whatever tree the nodes share, `None` only
  for genuinely different trees; `compare_boundary_points` returns `None`
  rather than guessing. Two regression tests in `tests/ranges.rs` — the minimal
  form and the reduced sequence — and the mutation fuzz harness asserts the
  invariant again.
- **And that was premature.** The next campaign failed all six `dom_mutation`
  shards in minutes on a 25-byte input. A **third** defect, in the constructor
  rather than the comparison: `new_range` refused a pair comparing as `After`,
  but a pair in different trees does not compare at all, and `None` is not
  `Some(After)`. The range is well-formed until the trees are joined, at which
  point it is inverted with nothing having moved either endpoint. `new_range`
  now requires the ordering to be establishable. Six crash inputs committed to
  `fuzz/corpus/dom_mutation/` per ADR 006.

## Public docs link to private items, and nothing checks

- **Found in:** phase 4, by running `cargo doc` for the first time
- **Belongs to:** unassigned — the two remaining are in `px-net`, which is
  merged, so fixing them here would be an out-of-phase change
- **What:** rustdoc warns when public documentation links to a private item.
  The link then renders as plain text, so a reader cannot follow it. Three
  existed; the `px-dom` one is fixed in phase, and two remain:
  `px-net/src/cookie.rs:62` links to `MAX_COOKIE_BYTES` and
  `px-net/src/dns.rs:18` links to `MAX_JUMPS`.
- **Why it matters more here than in most projects:** the working agreement
  requires the reasoning to live where the decision does, so the documentation
  *is* a deliverable. A link that does not resolve is reasoning the reader was
  pointed at and cannot reach — and both of these point at exactly the
  constants that make the surrounding paragraph mean something.
- **The fix in both cases is `pub`**, not deleting the reference: these are
  observable behaviour — a cookie header limit and a DNS pointer-loop bound —
  and a caller interpreting a refusal has a legitimate reason to know them.
  That is what was done for `px-dom`'s `MAX_RECORDED_ERRORS` and
  `MAX_REFUSALS_BEFORE_ABANDONING`.
- **And then gate it.** `cargo doc --workspace --no-deps` currently emits three
  warnings and nothing looks at them. Once the two above are fixed the
  workspace is clean, and a gate step that fails on rustdoc warnings would keep
  it that way. Not added now, because a gate that fails the moment it lands is
  a gate somebody disables.

## The HTTP fuzz targets have no committed corpus

- **Found in:** phase 4, while fixing `every_committed_corpus_seed_replays_clean`
- **Belongs to:** phase 3's targets; unassigned
- **What:** `http_response` and `http_chunked` have no seed files in the git
  index. `ci/gate-structure.sh` now names both in `corpus_empty`, so the gap is
  recorded rather than silent, and the gate fails if a third target joins them.
- **Why it matters:** every campaign starts those two targets from nothing.
  They still reach billions of executions because their inputs are bytes rather
  than structure, so this is much less costly than it would be for the DOM
  targets — but a `200 OK` with a sane header block is not something a fuzzer
  should have to rediscover from an empty corpus each time, and a well-formed
  chunked body even less so.
- **What to do:** commit a handful of hand-written seeds the way `dom_parse`
  has them — a minimal response, one with a header block worth mutating, a
  chunked body with a trailer, and a response at `MAX_CHUNK_BYTES`. Then remove
  both names from `corpus_empty`; the gate already fails if the list and the
  index disagree in that direction.
- **Not done here because** they are Phase 3 targets and this is Phase 4.

## build-python/requirements.txt pins versions, not hashes

- **Found in:** phase 5, ADR 023
- **Belongs to:** unassigned; before Phase 20 ships anything
- **What:** `Mako==1.4.1` and `MarkupSafe==3.0.3` are exact version pins. They
  are not hash pins, so `pip install` trusts whatever the index serves under
  those version numbers.
- **Why it matters:** ADR 023 made a Python interpreter and a Mako version into
  build inputs for the release binary. `Cargo.lock` records a checksum for every
  crate; this file records none for either package. A compromised or
  impersonated index is inside the trust boundary of the shipped artifact, which
  is the same class of exposure `cargo-vet` and `cargo-deny` exist to close on
  the Rust side.
- **What to do:** `pip install --require-hashes`, which needs every artifact
  enumerated per version — MarkupSafe ships compiled wheels, so that is a Linux
  wheel, a Windows wheel and an sdist, and a partial list breaks CI on whichever
  platform it missed. Generate with `pip download --no-deps` followed by
  `pip hash`, for both platforms, and have `ci/check_build_python_pin.py` assert
  the requirements file carries hashes at all so the pin cannot silently regress
  to version-only.
- **Not done in Phase 5 because** a half-enumerated hash list is worse than an
  honest version pin: it breaks one platform's CI and reads as stronger than it
  is. The gap is stated in the requirements file itself rather than implied.

## 76 cargo-vet exemptions arrived with stylo, and nobody read those crates

- **Found in:** phase 5, ADR 023
- **Belongs to:** unassigned; before Phase 20 ships anything
- **What:** adding `stylo` took `supply-chain/config.toml` from **1 exemption to
  77**. `cargo vet` reports "92 fully audited, 3 partially audited, 76
  exempted". An exemption records a crate trusted without anybody here having
  read it.
- **Why it matters:** the single pre-existing exemption carried a paragraph of
  justification, which is what an exemption should cost. Seventy-six
  undistinguished entries is the same policy in name only. `supply-chain/README.md`
  now states the number, because `cargo vet fmt` strips comments from the TOML.
- **What to do, in this order:**
  1. **Decide on importing the `zcash` audit set.** `cargo vet` suggests it and
     it would cut the remainder substantially. This needs an ADR — adding a
     trust root is the same class of decision as adding a dependency, and doing
     it inside Phase 5 to make a number smaller is the wrong reason.
  2. **Audit by unsafe weight, not alphabetically.** `zerovec` (253 unsafe
     lines), `crossbeam-epoch` (195), `thin-vec` (88) and `atomic_refcell` are
     where the risk is; a derive macro is not.
  3. Consider whether `safe-to-run` is the right criteria for the build-only
     crates (`syn`, the derive macros, `walkdir`), which would shrink the
     `safe-to-deploy` list to the ones actually linked into a product.
- **Not done in Phase 5 because** auditing 76 crates is a project, and the two
  real options are a trust-root ADR and a prioritised read — neither of which
  belongs inside the phase that happened to add the dependency.

## Three TElement methods answer "nothing" where a browser answers something

- **Found in:** phase 5, implementing `TElement`
- **Belongs to:** phase 5 for the first, later phases for the others
- **What:** three methods return an empty answer that is not the same as the
  right answer. Each is documented at its own definition in
  `crates/px-css/src/element.rs`; collected here because they are easy to miss
  one at a time.
  1. **`style_attribute` returns `None`** — inline `style="..."` does not
     participate in the cascade. Author stylesheets do. The return type is a
     borrow of a parsed, lock-wrapped `PropertyDeclarationBlock`, so producing
     one means parsing with a `ParserContext` and storing the result at a stable
     address: ADR 026's problem again with a parser attached.
  2. **`synthesize_presentational_hints_for_legacy_attributes` does nothing** —
     `<table border="1">`, `width="100"`, `bgcolor` and the rest map to nothing.
     Dozens of small mappings at the user-agent origin, mattering mostly to old
     markup.
  3. **`state()` is always empty** — `:hover`, `:focus`, `:active`, `:checked`
     never match, because there is no input before Phase 13. The computed style
     is the one a user sees before touching the page, which is right until there
     is a pointer.
- **Why it matters:** the first is a real cascade gap that the computed-style
  fixtures will notice, and it should close inside Phase 5. The other two are
  correct-for-now and would be wrong to leave undocumented at Phase 20.
- **What to do:** implement (1) before the phase closes; carry (2) and (3) to
  the phases that give them meaning.

## The selector bloom filter is disabled, and turning it on needs shared hashing

- **Found in:** phase 5, `selectors::Element::add_element_unique_hashes`
- **Belongs to:** unassigned; a performance item, not a correctness one
- **What:** the method returns `false`, so the selector engine's ancestor bloom
  filter is skipped for every element.
- **Why it matters:** the filter is how the engine rejects `.a .b` without
  walking ancestors, so every descendant selector costs a full walk. On a large
  document with a big stylesheet this is the difference the filter exists to
  make.
- **Why it is off:** the hashes inserted here must be computed exactly the way
  the engine hashes the corresponding selector components, and that hashing is
  not public API. Guessing it does not fail loudly — it produces **false
  negatives**, and a false negative in a negative cache is a rule that silently
  stops applying. That is the "passes your tests, fails real sites" failure
  `/CLAUDE.md` warns about, bought for a speed-up.
- **What to do:** find whether selectors exposes the component hashing (or can
  be asked to), and only then enable it. Measure before and after on a real
  page, because the cost being avoided is currently unmeasured too.

## §5.3's signal 4 was never measured: no stylo bump was attempted in Phase 5

- **Found in:** phase 5, ADR 025
- **Belongs to:** unassigned; before Phase 20
- **What:** `stylo-requirements.md` §5.3 named "a stylo minor bump breaking the
  impl more than once during Phase 5" as a signal that stylo is the wrong bet,
  and said *"Measure it; do not estimate it."* Phase 5 pinned 0.21.0 and never
  bumped, so the projection has no data behind it.
- **Why it matters:** it is the most load-bearing number ADR 025 does not have.
  The cadence is 24 published versions in ~28 months with breaking trait changes
  in most, and `style/dom.rs` gained a supertrait three months before Phase 5. If
  a single bump breaks the `TElement` impl badly, the permanent maintenance tax
  for a solo maintainer is the thing §5.3 was worried about, and ADR 025 was
  decided without testing for it.
- **What to do:** bump to the next published `stylo`, count what breaks, and
  record it. Cheap — the impl is one crate and the gate runs in minutes. Do it
  once deliberately rather than discovering it during a security update.
- **Not done in Phase 5 because** the phase's job was to find out whether the
  integration works at all, and a version bump measures a different thing. That
  is a reason for sequencing, not for skipping it.

## No computed-value fixture resolves a font-relative unit against real metrics

- **Found in:** phase 5
- **Belongs to:** phase 9, with px-text
- **What:** `InitialFontMetrics` answers `query_font_metrics` with all-`None` and
  `base_size_for_generic` with 16px for every family. So `ex`, `ch`, `ic` and
  `cap` compute against a stub, and `monospace` gets 16px where a real browser
  uses 13px.
- **Why it matters:** `em` and `rem` are unaffected — they resolve against
  `font-size`, which is a computed value this engine has — so the property set can
  be checked honestly today. But four length units currently compute to numbers
  nothing stands behind, and a fixture written against them now would bake the
  stub into the expected values.
- **What to do:** when `px-text` exists, replace the provider (one trait, two
  methods) and add fixtures for the four units. Until then, fixtures must use
  `em`, `rem`, percentages and absolute units, which
  `crates/px-css/tests/properties.rs` documents at its fixture table.

## ~~The network job still carries continue-on-error~~ — done in Phase 6

Deleted on the third encounter. Filed in Phase 5 while removing the same line from
the `style` job, rediscovered from scratch in Phase 6 while removing it from the
`layout` job, and fixed there rather than filed a third time.

Kept as a record of the failure mode, which is about process rather than CI: a
defect that belongs to a closed phase has nobody whose phase it is, and
"one line, whenever somebody is in that file anyway" did not happen twice running.
`ci/gate-network.sh` passes and the job is required now.

## sandbox_policy_repeated_spawns_do_not_leak_handles fails while reporting no leak

- **Found in:** phase 6 CI, on a branch that does not touch px-sandbox
- **Belongs to:** phase 2's test
- **What:** `sanitizers (windows-latest)` failed with

  ```
  handles grew from 115 to 135 across 40 spawns;
  the spawn path leaks roughly 0 per launch
  ```

  The message contradicts itself: it fails, and says the per-launch leak is zero.
  20 handles across 40 spawns is 0.5 each, and the integer division in the
  message renders that as 0.
- **Why it matters:** two separate problems. The **threshold** treats any growth
  as a failure while the message it prints computes a per-launch figure that
  rounds to nothing, so the test cannot state its own verdict — a reader cannot
  tell whether 20 handles is a leak or noise. And the **flakiness**: the same job
  passed on ubuntu, passed on `main`, and passes locally, so under ASAN on Windows
  the handle count moves for reasons the test does not model. A test that fails
  intermittently in a job nobody expects to be red is how a real leak gets
  dismissed.
- **What to do:** decide what the test actually asserts. If the claim is "no
  growth", say so and drop the per-launch arithmetic. If it is "growth below a
  rate", state the rate in the threshold rather than only in the message, and
  give it enough headroom for ASAN's own allocations. Either way the message and
  the condition have to agree.
- **Not done in Phase 6 because** it is Phase 2's test and phase discipline puts
  out-of-phase defects here. Worth doing before anybody trusts that job again.

## Sending no User-Agent is a privacy position that real sites refuse

- **Found in:** phase 6, the first time anything here was pointed at a live site
- **Belongs to:** phase 19 (privacy) to decide, phase 23 (daily driver) to pay for
- **What:** `px-net`'s `build_request` sends no `User-Agent`, no `Accept-Language`
  and no `Accept-Encoding`, deliberately and with the reason written down: *"Every
  header sent is a bit of entropy, and invariant 4's 'no identifiers' is easier to
  keep by not adding them in the first place."*
- **What that costs, measured twice.** First against three sites, then against
  sixteen major ones in Phase 6:

  | | |
  |---|---|
  | Sites fetched | 16 (NASA, NOAA, NIH, weather.gov, usa.gov, Apple, Microsoft, IBM, Intel, Mozilla, GitHub, Stack Overflow, Reuters, AP, BBC, Ars Technica) |
  | Returned 200 | 7 |
  | Returned 403 | 8 |
  | **Of those 403s, served 200 to the same request with a `User-Agent`** | **7 of 8** |

  The eighth is Reuters, which returns 401 either way and is gated on something
  else. `curl -H "User-Agent:"` against noaa.gov, weather.gov, nih.gov,
  microsoft.com, stackoverflow.com, apnews.com and arstechnica.com returns 403;
  the identical request carrying a Chrome UA string returns 200 from every one.

  So it is not Wikipedia and it is not a slice. **Roughly half of the major web
  refuses this client outright, and one header is the entire difference.**

- **Why it matters:** Phase 23's gate is "compat suite green on all forty sites;
  thirty consecutive days of self-hosted use with no fallback". A browser that
  403s on Wikipedia cannot pass that, so the privacy position and the daily-driver
  gate are in direct tension and one of them has to move.
- **What to do:** this is a decision, not a defect, and it wants an ADR. The
  options are a fixed generic User-Agent shared by every install (entropy of zero
  across the user base, which is the anti-fingerprinting answer rather than a
  concession), sending nothing and accepting the failures, or a per-site
  exception list, which is the worst of the three because it is a fingerprint that
  varies by browsing history.
- **Not decided here because** it is a product-level privacy decision, Phase 19
  owns it, and Phase 6 has no standing to settle it — but it should be settled
  well before Phase 23 discovers it.

## ~~Self-collapsing boxes~~ — done, later in Phase 6

Implemented in "Phase 6: self-collapsing boxes, and what min-height really does
to a margin". Kept here as a record of what the deferral cost: nothing, because
it was picked up three commits later once the reftest report pointed at the
five pairs it was blocking.

## `position: relative`'s offsets (CSS 2.1 §9.4.3): block half done in Phase 8

**Update (Phase 8):** offsets now apply to relatively positioned *block* boxes and
their whole subtrees (`apply_relative` in block.rs), and a relative *inline*
ancestor shifts the block-level boxes inside it (`inline_relative_shift`), which
keeps the `float-inside-inline-between-blocks-1` pair matching. Still open: inline
*content* (text lines, inline boxes) of a relative `<span>` that contains no block
is not shifted, because inline elements have no fragment. The original note
follows.


- **What works:** `position: relative` establishes a containing block for
  absolutely positioned descendants, which is §10.1 and is most of why anyone
  writes it. That half is in.
- **What does not:** the `left`/`top`/`right`/`bottom` *offsets*. A relatively
  positioned box should be laid out in normal flow and then shifted, leaving the
  space it occupied where it was.
- **Why it is not in the absolute-positioning commit:** for a **block** box it is
  two lines and it was written and then taken out. For an **inline** box it is not
  implementable at all yet — `partition_content` flattens an inline element into
  the run around it, so there is no box to shift, and the lines it contributes are
  not distinguishable from its siblings'. Shipping the block half alone is worse
  than shipping neither: `visuren/float-inside-inline-between-blocks-1.html` is a
  reftest whose test uses `<span style="position: relative; left: 100px">` and
  whose reference uses `<div>` with the same rule, and it went from matching to
  failing because one side moved and the other could not.
- **What to do:** land it with inline boxes, in the same phase that gives an
  inline element a fragment of its own. Until then it is one asymmetry rather than
  two.
- **Where:** `crates/px-layout/src/block.rs`, `is_positioned` — the doc comment
  there says the same thing in four lines.

## Absolute positioning's remaining gaps, found in Phase 6

- **`height: auto` with both `top` and `bottom` stated** should resolve the height
  from the equation the way the inline axis resolves the width from `left` and
  `right`. It does not: the height comes from content or from `height`, and
  `bottom` only positions. The containing block's block size is not known until
  after the absolutely positioned box has been laid out, so this needs the box's
  own size to be settled in `place_absolute` rather than during the traversal.
- **Auto margins** on an absolutely positioned box should absorb the slack in
  §10.3.7's equation and centre it. They are treated as zero.
- **The static position's inline axis** is the containing block's content start
  plus this box's start margin, which is right for a box that would have been at
  the start of its line and wrong for one that would not. The block axis is exact.

## px-net trusts only the roots Windows happens to have cached — **confirmed**

- **Found in:** Phase 6, pointing `px-fetch` at real sites. Two independent
  instances: `lite.cnn.com` and `www.intel.com`.
- **Belongs to:** Phase 3 / ADR 012 (trust anchors).
- **Status: reproduced deliberately.** Filed first as a hypothesis, then proven by
  the experiment the first version of this entry asked for.

  ```
  roots in Cert:\LocalMachine\Root        46
  px-fetch https://www.intel.com          UnknownIssuer
  curl     https://www.intel.com          301, ssl_verify_result=0
  roots in Cert:\LocalMachine\Root        47
  newly installed                         CN=Sectigo Public Server Authentication
                                          Root E46, O=Sectigo Limited, C=GB
  px-fetch https://www.intel.com          TLS handshake completes
  ```

  intel.com's chain is `*.intel.com` <- `Sectigo Public Server Authentication CA
  OV E36`. The root that arrived is that intermediate's. Nothing was rebuilt
  between the failing and succeeding runs.

- **The mechanism:** Windows populates `LocalMachine\Root` **lazily**. The
  Microsoft Trusted Root Program is not all on disk; the OS fetches a root the
  first time a chain needs one, and schannel triggers that. `px-sandbox`'s
  `platform_roots()` *enumerates* the store, so it sees a snapshot of whatever has
  been needed before and nothing else. `root_store()` reports `Platform` with 46
  anchors, all 46 accepted by rustls, none rejected — the store is not broken, it
  is incomplete, and nothing distinguishes those two from inside.
- **Why it matters:** a trust decision that depends on the machine's browsing
  history rather than on policy. A fresh install rejects sites a browser accepts,
  non-deterministically, and the failure presents as a site problem. It will also
  make Phase 23's forty-site compat run flaky in a way that looks like the sites.
- **Proposed fix: `docs/adr/030-windows-chain-verification.md`**, written in Phase 6
  and awaiting a decision. It weighs three options and recommends asking Windows to
  build the chain, with two non-negotiables: a negative test in CI proving a bad
  certificate is still rejected, and no unioning of the platform and bundled stores.
- **What to do — two options and a trade, not a patch:**
  1. Ask Windows to build and verify the chain (`CertGetCertificateChain`) instead
     of handing rustls a snapshot. Keeps ADR 012's property that an
     administrator's distrust decisions are honoured, and gets auto-update for
     free. Costs a `rustls::client::danger::ServerCertVerifier` implementation and
     therefore a careful review, because that trait is how verification gets
     switched off by accident.
  2. Use the bundled Mozilla floor as the source on Windows. Deterministic, and
     loses ADR 012's administrator override.

  Either way ADR 012 gets reopened rather than amended in passing.
- **Do not** union the platform store with the bundled one. `tls.rs` explains at
  length why those are never merged, and that reasoning is untouched by this.

## Table layout is in no phase at all, found in Phase 6

- **Status (branch `phase6/tables`): built.** `crates/px-layout/src/table.rs`
  implements CSS 2.1 §17 (anonymous boxes, auto and fixed layout, spans, spacing,
  both border models, captions, vertical-align, empty-cells), and px-css maps the
  HTML table attributes (`border`, `cellspacing`, `cellpadding`, `width`,
  `height`, `align`, `valign`, `bgcolor`, `nowrap`) and the table elements'
  `display` at the presentational-hint level (`crates/px-css/src/hints.rs`).
  Still open, found while building it: percentage `height` on tables and cells
  (needs the containing block's height threaded through `Enter`);
  `visibility: collapse` on rows and columns; `th`'s `-internal-center`
  `text-align` (a `th` inside a table with an explicit `text-align` should follow
  it); the `rules` and `frame` attributes; `display: contents` inside tables;
  tables as flex or grid items take their own width, not the one the flex or grid
  algorithm computes; table fragmentation (print, multicol); quirks-mode table
  rules. The css-tables corpus pairs that still fail mostly compare a table to a
  non-table reference, which the geometry comparison cannot equate.
- Original entry, kept for the record:

- **What:** `docs/build-spec.md` §9 has Phase 6 as "block and inline layout" and
  Phase 7 as "flex and grid". **Table formatting — CSS 2.1 §17 — is not named in
  any phase.** It is not deferred, disallowed or listed in §13's open decisions; it
  is missing.
- **What it costs, measured.** Pointing `px-fetch` at real sites in Phase 6:

  | site | elements | fragments | why |
  |---|---|---|---|
  | news.ycombinator.com | 814 | **122** | `<table>` layout; `<tr>`/`<td>` are not block-level, so their content flattens into one inline run |
  | fabiensanglard.net | 425 | **105** | the same |
  | danluu.com | 629 | **835** | semantic HTML, no tables — boxes *multiply* into line boxes |

  The last row is the control: the engine is not losing boxes in general, it is
  losing them to tables specifically.
- **Also:** four of the CSS2 reftest subset's remaining failures are table tests
  (`floats-in-table-caption-001`, `float-table-align-left-quirk`,
  `table-sizing-with-adjacent-floats`, `table-pseudo-in-part3-1`), so the
  conformance number is capped by a feature with no phase to build it in.
- **Why it is not started here:** table layout is its own formatting context and
  is larger than floats. Phase 6 built what §9 named. Starting an unnamed feature
  because it happens to be next in CSS 2.1's table of contents is how a phase plan
  stops meaning anything.
- **What to do:** decide where it goes. Candidates are a Phase 6 extension, a slot
  beside Phase 7's flex and grid, or an explicit "not before Phase N" with the
  compat cost written down. It wants a line in the build spec either way, because
  right now a reader cannot tell whether it was considered.
- **Note on scope:** `<table>` itself is in this tool's user-agent stylesheet as
  `display: block`, which is why HN produces 122 boxes rather than none. The
  missing part is the internal table model — rows, cells, column widths, the
  anonymous table boxes §17.2.1 generates.

## ADR 040 timer property 4 contradicts property 5

- **Found in:** phase 10 units 1 and 3, `px-script` clock and `px-content`
- **Belongs to:** phase 10 (user decision on the ADR wording)
- **What (1):** ADR 040 says reads "within one quantum" return identical values
  and that 10 ms of reads give 100 distinct values. Both cannot hold: if a whole
  quantum returned one value, consecutive quanta that round to the same grid
  point would duplicate it and the distinct count would fall to about 75. The
  implemented rule is the ADR's own formula, `up = hash(seed, q) % Q < frac`,
  which gives 100 +- 1 and changes at most once inside a quantum (down to up, at
  an instant fixed by the seed). Re-reading one raw instant is always stable.
  The tests assert that, and say why. The user should confirm the formula over
  the wording, or change the formula to a per-quantum bit and give up property 5.
- **Also:** Boa 0.22 defines `SharedArrayBuffer` and has no feature to remove
  it, so the host deletes the global; `import()` through Boa's default module
  loader reads the working directory, so the host installs the idle loader.

## Broker script session: what is not yet covered

- **Found in:** phase 10, `px_broker::ScriptSession` (`crates/px-broker/src/script.rs`)
- **Belongs to:** phase 11 (the first real consumer) and phase 17 (the allow-list)
- **What:** (1) The seccomp filter is still the Phase 2 deny-list, so Boa, its reader
  and watchdog threads and the clock all run under it unchanged; nothing was added to
  the policy. When Phase 17 writes the allow-list it must include what this
  process really uses. `strace -f -c` over the unsandboxed content binary plus its test harness
  (so a superset: it includes the harness's fork/exec/wait4/pipe2/dup2) saw: access, arch_prctl,
  brk, clock_nanosleep, clone3, close, execve, fcntl, fstat, futex, getpid, getrandom, gettid,
  ioctl, kill, madvise, mmap, mprotect, munmap, openat, pipe2, poll, prctl, pread64, prlimit64,
  read, restart_syscall, rseq, rt_sigaction, rt_sigprocmask, sched_getaffinity, set_robust_list,
  set_tid_address, sigaltstack, statx, tgkill, wait4, write. The content half needs the
  allocator, futex and clone3 for the two helper threads, clock_nanosleep, tgkill for `abort`,
  sigaltstack/rt_sigaction for the stack guard, read/write on the two pipes. Re-measure under
  the `script_broker_sandbox_` suite when writing the list. (2) Only Linux was run;
  the Windows restricted-token path has the same test but it has not been executed
  here. (3) The hostile-peer tests (`script_broker_hostile_`) use in-memory pipes in
  place of a fake content binary, because a second binary would have to ship or hide
  behind a feature the workspace test listing cannot see. They exercise the real
  reader, queues and decode path; a real fake process (silent grandchild holding the
  pipe, SIGSTOP) is not tested here. (4) `ScriptSession` serves exactly one script at a
  time per session and has no relay for `setTimeout` results after a `RunScript` answer
  (unsolicited `Terminated` only); page-driven output is Phase 11. (5) `fresh_seed` is
  best-effort entropy from `RandomState`, clock, pid and a counter, not a CSPRNG.
- **Why deferred:** each needs a decision (an allow-list, an ADR for a randomness
  source) or a consumer that does not exist yet.

## Reconsider css-grid/grid-lanes after Phase 7

- **Found in:** phase 7, ADR 031
- **Belongs to:** unassigned (after phase 7)
- **What:** `css/css-grid/grid-lanes/` is a separate, newer module and a large share
  of the css-grid directory. ADR 031 excludes it from the Phase 7 subset so the
  threshold is not set by an unrelated feature. It is excluded, not rejected.
- **Why deferred:** nothing implements it, and counting it would shrink the graded
  fraction for no signal.

## Inline layout: what is left after inline elements got boxes; `hyphens` is not a property

- **Update 2 (Phase 9, `phase9/inline-gaps`):** closed: `text-decoration` (`underline`,
  `overline`, `line-through`; propagated from in-flow block ancestors and inline boxes,
  not into atomics, floats or abspos; painted in `text-decoration-color`; **solid only**,
  `-style`, `-thickness` and `text-underline-offset` are not read), `letter-spacing`,
  `word-spacing`, `text-transform` (`uppercase`, `lowercase`, `capitalize`; `full-width` and
  `full-size-kana` are not), `text-indent` (length or percentage, first line; `hanging` and
  `each-line` not read, and it does not widen intrinsic sizes), exact `text-align: justify`
  (slack spread in whole app units), `vertical-align: middle | text-top | text-bottom` for
  inline boxes and atomics, `top | bottom` for text boxes (whole subtree against the finished
  line), an atomic inside a raised span carries the raise. `white-space` pre, nowrap,
  pre-wrap, pre-line and tabs were already right and are now pinned by tests. **Still open
  from the list below:** a span's own `white-space` for *breaking*; `unicode-bidi` embeds on
  spans; the float band height; the items about abspos static position, relative text, flex
  baselines and inline-block shrink-to-fit.
- **Update (Phase 9, `phase9/inline-elements`):** the flattening below is gone. A run keeps
  its inline elements (`crate::inline`): each element's text is shaped with its own font and
  size and painted in its own `color`/`visibility`, line boxes follow CSS 2.1 10.8.1 (strut,
  every inline box, atomics), a bordered or backgrounded inline box has one fragment per line
  (`FragmentKind::Inline`), `<br>` is a forced break, and `inline-block`, `inline-flex` and
  `inline-grid` are atomic inlines. **Still open:** `text-decoration`; `letter-spacing`,
  `word-spacing`, `text-transform`; `vertical-align: middle | text-top | text-bottom` (read as
  `baseline`) and top/bottom alignment of *text* boxes (atomics only); `unicode-bidi: embed |
  override` and `dir` on a span; a span's own `white-space` for breaking (its text collapses
  by it, the breaks use the block's); percentage margin/border/padding on an inline box
  (resolved against zero); the float band for a line is asked for with the strut's height;
  the box of a span inside mixed-direction text is one fragment over its extent, and its edges
  follow the run's direction rather than the box's; an absolutely positioned child inside a
  line has its static position at the block's start, not after the text before it
  (`positioning/abspos-negative-margin-001`); `position: relative` shifts an inline box's
  *fragment* but not its text (text has no fragment of its own); a flex container's baseline
  is its last line's, not its first item's; an inline-block's intrinsic width in a
  shrink-to-fit container counts as a block (the widest), not summed along the line. The
  geometry oracle (ADR 029) cannot see that a line box around an atomic inline is the box
  plus the strut's descent: pairs comparing an `inline-flex`/`inline-grid` with a block lose
  on that, and the floor comments say which.
- **Found in:** phase 9 unit 3 (real text in layout)
- **Belongs to:** unassigned (before any gate that compares real pages)
- **What (before the update above):** text is shaped and broken per block container, not per inline element. A
  `<span>` with its own font, size, `color`, padding or `vertical-align` contributes its
  text with the *block's* style, and inline-blocks do not sit on a line. The style engine this
  build links has no `hyphens` longhand, so `hyphens: none` cannot turn soft hyphens off
  (`manual` is assumed). `letter-spacing`, `word-spacing`, `text-transform`, `text-indent`,
  `tab-size` (a tab is eight spaces) and font features are not applied.
- **Why deferred:** each needs inline boxes (the box tree has none) or a style-engine change;
  neither fits a unit that replaces the text metric.

## A script memory bomb: contained on Linux (Phase 17), NOT on Windows

- **Status, Phase 17 unit 2 (Linux closed, Windows open):** `px_sandbox::spawn` now
  applies `RLIMIT_AS` (1 GiB, the specification's figure) between fork and exec and the
  parent confirms it from `/proc/<pid>/limits` (ADR 043). Proven against the real content
  binary by `sandbox_memory_cap_*` (crates/px-content/tests/sandbox_memory.rs, in the
  `sandbox` gate's suites): the doubling string and `repeat(2**30)` (a 24 GiB request that
  was unrunnable on a shared runner) end by allocation failure, the process dies by
  SIGABRT with its address space never past the cap, and the broker, a broker-held frame
  and a second content process are untouched. **What is contained:** a content process
  cannot map more than 1 GiB on Linux. **What is not:**
  - **Windows: written, never run (ADR 048).** The job's `JOB_OBJECT_LIMIT_PROCESS_MEMORY`
    commit cap, kill-on-close, one-process limit and UI restrictions are applied before the
    process exists and read back by the parent; `memory_limit()` is `Some` only after that.
    It cross-compiles and has Windows tests, but has not been executed, and the runaway-tab
    test (`sandbox_memory_*`) is Linux-only. See `docs/research/phase-17-windows-unverified.md`.
    Phase 17's gate is not met on Windows until CI shows it.
  - **The cap is address space, not resident memory.** A tab that maps 1 GiB and touches
    little of it is within policy; a host short of RAM can still OOM before the cap. The
    cgroup `memory.max` the spec also names is not done (unprivileged cgroup delegation is
    not generally available; ADR 043).
  - **Arrays grow slowly enough that the watchdog ends them first** on an unoptimised build
    (about 6 MiB/s measured; `sandbox_memory_cap_array_growth_never_passes_the_cap` asserts
    the ceiling, not that the cap was the killer). A faster build reaches the cap.
  - A tab dying at the cap is a crash to the broker; no user-facing "this tab ran out of
    memory" page exists yet.

(Original entry, phase 10 unit 4, ADR 040 layer 3, kept for the history:)

- **What:** nothing caps a content process's heap. Measured on Boa 0.22.0, unoptimised:
  `var s = 'x'; for (;;) s += s;` reached about 1.1 GiB resident in 1.5 s and keeps
  doubling until the 10 s watchdog (or the allocator, or the kernel's OOM killer) ends it.
  `'x'.repeat(2**30)` asks the allocator for 24 GiB in one call and aborts the process only
  if that allocation fails; on a host with the memory it is a bomb. What IS refused:
  `ArrayBuffer` / typed-array sizes over 256 MiB (the host's `max_buffer_size`, an ordinary
  `RangeError`). The watchdog bounds time, not memory, so a faster machine reaches further
  in the same ten seconds. The tests `script_limits_memory_*` record this and do not claim
  containment.
- **An address-space limit now is not possible:** `setrlimit(RLIMIT_AS)` is a libc call and
  `std` has no safe wrapper; every crate but `px-sandbox` is `forbid(unsafe_code)`, and no
  dependency may be added without an ADR. ADR 040 decision 5 left pulling it forward to the
  user. If wanted, it belongs in `px-sandbox` (the one crate allowed to write the `unsafe`
  block, with a `// SAFETY:` comment) applied before exec, not in `px-content`.
- **Also found:** `docs/research/phase-10-boa.md` and ADR 040 say Boa's loop-limit error is
  catchable by script. In 0.22.0 it is an `EngineError::RuntimeLimit`, which the VM treats as
  uncatchable (`JsError::is_catchable`); `script_limits_engine_*` pins this. The host
  terminates on it anyway and does not depend on that. The per-frame loop count remains the
  real hole (a loop of calls to looping functions is not bounded by it): only the watchdog
  ends that shape.

## Filesystem symbol audit for px-store

- **Found in:** phase 13 (px-store)
- **Belongs to:** unassigned (before the Phase 13 gate is called closed)
- **What:** px-store is the first crate that writes files, but no gate audits the
  filesystem symbols a crate links (rename, unlink, ftruncate, fsync, symlink,
  directory iteration) the way the network symbol audit covers sockets. Nothing
  mechanical stops another crate from adding file writes, or px-store from gaining a
  symlink-following call. Today this rests on review and the migration tests (symlink
  refusal, fail-at-every-step).
- **Why deferred:** it needs a symbol-listing step over built artifacts and an allowlist
  per crate; that is gate work, not store work.

## display: none is not reachable from px-css for the accessibility tree

- **Found in:** phase 16 (px-a11y)
- **Belongs to:** the unit that wires px-a11y to px-css and px-layout (with the UIA / AT-SPI bridges)
- **What:** `px_css::paint::PaintStyle` carries `visible` (visibility) but not `display`, so a
  style sheet's `display: none` cannot be passed to px-a11y as `StyleHints::display_none`.
  `tests/layout.rs` in px-a11y has the reference adapter and shows the gap. The `hidden`
  attribute, `aria-hidden` and the user-agent never-rendered elements already exclude nodes.
- **Why deferred:** exposing `display` is a px-css change, outside the accessibility phase's crate.

## Duplicated inflate and PNG decoder: px-paint and px-image

- **Found in:** phase 15 (px-image, ADR 042)
- **Belongs to:** unassigned (after px-image lands; before px-paint grows more PNG code)
- **What:** `px-image`'s PNG decoder and its inflate (now `crates/px-compress`) began as a
  copy of the decoder half of `crates/px-paint/src/png.rs`, rewritten to satisfy the panic
  lints and extended (all bit depths, Adam7, APNG). px-paint now has an older, narrower
  decoder (8-bit, non-interlaced) beside the better one. px-paint also keeps the PNG
  *encoder*, which px-image does not have.
- **Why deferred:** px-paint depends on the style engine; making it depend on px-image is a
  one-line manifest change but changes the golden-baseline tooling's decode path, which
  deserves its own reviewed commit. px-image must never depend on px-paint.
- **Do:** make px-paint call `px_image::png::decode` (keep its encoder), delete its inflate,
  and re-run the baseline tests.

## Phase 17 sandbox hardening: what the content profile still lets through

- **Found in:** phase 17 (escape-attempt suite, ADR 043)
- **Belongs to:** Phase 17 (open: the gate is not met on Windows, and the Linux profile is
  still a deny list)
- **What the suite proves on Linux:** the real content binary, created through
  `px_sandbox::spawn` and confined by stage two on startup (kernel-verified by
  `verify_stage_two`), is refused with `EPERM` for: opening a file, `/dev/null`,
  `/dev` enumeration and a render node, creating a file or directory, unlink, rename,
  `socket(AF_INET/AF_UNIX)`, `connect` (inet, and the X11 display socket path), `bind`,
  `execve`, fork+exec through `std::process`, `/proc/<peer>/mem`, `process_vm_readv`,
  `ptrace`, `mount`, `unshare`, `setns`, `chroot`, `io_uring_setup`, `perf_event_open`,
  `bpf`, `pidfd_open` on the broker. `sandbox_escape_*` in
  `crates/px-content/tests/sandbox_escape.rs`. Before stage two was applied to the content
  process, open, socket, exec, fork+exec, `/proc/<peer>/mem` and `pidfd_open` all SUCCEEDED
  (stage one is a deny list of escalation primitives only); that is the failing run the
  suite was written against.
- **Permitted today, on purpose and listed in the test (`PERMITTED`):**
  - `stat` and friends: they share a syscall with `fstat`, which the allocator and `std`
    use, and a number-only deny list cannot split them. Leaks existence and mode of a path,
    not content. Needs the allow list.
  - Signalling the broker (`kill(peer, 0)`): refused with `EPERM` only where Landlock has a
    signal scope (ABI 6, Linux 6.12; the test machine is ABI 7). On an older kernel a content
    process can signal same-user processes, including the broker, because `tgkill` is how it
    aborts itself and cannot be denied by number. The user-namespace rung (separate PID
    namespace) would close it and is not applied. The suite prints `KNOWN GAP` there.
- **Not done:**
  - **Windows.** Creation-time profile written, unrun (ADR 048: job limits, low integrity,
    mitigation policies; no AppContainer, so file reads and network are NOT blocked). There is
    no stage two and no escape suite on Windows; the
    Phase 17 gate ("fails every attempt on both OSes") is NOT met. `enter_content_profile`
    refuses there, so the content binary does not call it on Windows.
  - **An allow list.** The gate wants one; the profile is still two deny lists
    (`docs/research/phase-17-syscall-audit.md` says how far it is and what the measured set
    suggests).
  - **The broker does not yet call `verify_stage_two` on spawn** (`ContentProcess` now
    exposes it); wiring waits for the broker to drive `RunScript`. Until it does, nothing
    refuses a content process whose stage two failed except that the process exits.
  - **Landlock is best effort for the content process** (no Landlock on the kernel: stage two
    is seccomp alone, still verified by the filter count). The ladder floor is unchanged.
  - The user-namespace rung (mount/PID/network isolation) and cgroup membership are still
    not applied by `spawn`; the grandchild-orphan case in `SandboxedChild::kill` stays open.
  - Clipboard: Linux has none without a display; a display-server connection is the
    `socket_unix` / `connect_unix_display` attempts. Windows clipboard attempts do not exist.

## Phase 10 fixture table: findings and what it cannot see

- **Found in:** phase 10 unit 6 (`crates/px-script/tests/fixtures/table.rs`)
- **Fixed in the same commit (small, inside px-script):** `setTimeout(f, 2**31)` and
  `setTimeout(f, Infinity)` were clamped to the 32-bit ceiling (about 24 days). The delay is a
  WebIDL `long` with no `[Clamp]`, so it converts with `ToInt32`: `2**31` wraps to a negative
  number, which the timer steps turn into zero, and `Infinity` becomes zero. Browsers agree.
  `delay_ms` in `runtime.rs` now does `ToInt32`; the row `delay_two_to_the_31_wraps_to_zero`
  pins it. (Found because the row's expectation was written from the spec before it was run.)
- **Not reported anywhere: unhandled promise rejections.** `Promise.reject(x)` with no handler,
  and an async function that throws with nobody awaiting it, are silent: the host has no
  `promise_rejection_tracker` and no console. HTML would fire `unhandledrejection` on the
  global and then report to the console. With no `EventTarget` and no console in Phase 10 the
  difference is not script-visible, and the row
  `unhandled_rejection_does_not_stop_the_loop_and_is_not_an_uncaught_error` pins what IS
  required now (the page survives; it is not counted as an uncaught exception). **Belongs to
  Phase 11** (events) and the devtools/console work: add the tracker when `unhandledrejection`
  and `rejectionhandled` exist.
- **Not covered by the table (Phase 11):** DOM event dispatch order, `<script>` parse-blocking
  and `async`/`defer` order, `requestAnimationFrame` against rendering, `MutationObserver`
  timing, `postMessage` and `MessageChannel` tasks, `fetch` task sources. Loop-level ordering
  only.
- **Process rows run on the real clock:** only rows whose gaps are large against scheduling
  noise run through the content binary. The close-spaced timing rows (a 3 ms timer against a
  5 ms one, the 4 ms nested clamp) run on the manual clock only, so the real-clock path has
  not been shown to honour them under load.

## Phase 9: no CJK face is bundled (needs a user decision)

- **State:** the bundled set is Ahem plus whole Noto Sans, Hebrew, Arabic and Devanagari
  Regular (`tests/fonts/PROVENANCE`). **No CJK face is bundled**, so the sixth gate script
  has no baseline. Noto Sans CJK is CFF-based (`OTTO`), which px-text's own reader
  rejects (`Unsupported`), and a whole face is tens of MB. Subsetting needs a tool that is
  not installed here, and this session may not install or run third-party code.
- **Decision needed from the user, one of:**
  1. Authorize installing `fonttools` in a throwaway virtualenv (outside the repo) to
     subset a CJK face to the fixtures' glyphs (the subsetter would not be committed;
     ADR 036 (g) and ADR 032 only need the recipe recorded in `PROVENANCE`). The output
     is CFF-flavoured unless converted to `glyf`, so also decide whether to add CFF
     outline support to px-text (the shaper, harfrust/skrifa, already reads CFF; only
     `glyf.rs` and the rasterizer source do not) or to convert to quadratic `glyf` (a
     fonttools step, `cu2qu`).
  2. Write a Rust subsetter and CFF reader in this repo (several hundred lines; keeps
     the project 100% Rust and removes the external step; the larger option).
  3. Defer CJK: Phase 9's gate stays at five of six scripts and says so.
- **Code is CJK-ready:** `FontRegistry::fallback_for` and layout's `split_by_font` take
  any registered face; appending a CJK face to `BUNDLED_FAMILIES` and `FALLBACK_ORDER`
  (last, so ids do not move) is the whole change, plus a `text-script-cjk` fixture.
  `unmapped_characters_have_no_fallback_yet` in `crates/px-text/tests/bundled.rs` pins
  today's `None` for U+65E5 and must flip then.
- **System fonts:** symlinks are skipped, never followed, so a font directory made of
  symlinks (some distributions) finds nothing; resolving a link and checking the target
  is inside the root needs a `canonicalize` in the broker reader. The scan reads whole
  files to reach the `name` table, bounded (1 GiB total); a range-reading `DirReader`
  would make a large CJK-heavy font directory cheaper. The Windows roots are unit-tested
  with a fake environment only; they have not run on Windows.

## Unify the two Origin types in px-websec; finish Phase 12 wiring outside the fetch path

- **Found in:** phase 12 fetch integration (`crates/px-net/src/secure.rs`)
- **Belongs to:** phase 12 (types), phase 13 (document / navigation / worker wiring)
- **What:**
  - `origin::Origin`/`origin::Url` and `csp::url::Origin`/`CspUrl` are separate
    types. `secure.rs` crosses between them by serialising a URL and parsing it
    again, and denies when the CSP engine cannot express it. CSP also drops the
    query on re-parse, so the CSP engine's `upgrade_insecure_url` result is used
    only as a yes/no and the upgrade is done on the websec URL. Unifying them
    removes the round trip and a class of "parsed differently by two parsers"
    bugs. Not done here: it touches every CSP test.
  - `RequestOptions::integrity` (CSP hash-source allowing an external script by
    its `integrity`) is passed empty.
  - Not reachable from a fetch, left to the content process: `<meta>` CSP,
    policy inheritance for `about:`/`blob:`/`data:`, `coop::group_switch`,
    `referrer::parse_attribute`, CSP inline/eval/`form-action`/`base-uri`,
    COEP report-only reporting, CSP report delivery.
  - The fetch path does not use the connection pool and opens one connection
    per request.
  - WPT thresholds for `cors/`, `fetch/`, `mixed-content/`, `referrer-policy/`,
    `content-security-policy/` (the Phase 12 gate) are unmeasured.
- **Why deferred:** each needs a consumer (a document, a worker, a navigation)
  that does not exist yet, or is a refactor wider than this integration.
  `docs/phase-12-integration.md` lists what is and is not wired.

## Built-in pages: what the engine cannot yet draw

- **Found in:** phase 18, `crates/px-pages` (render fixtures `ui-page-*`)
- **Belongs to:** phase 8 (paint), phase 9 (text), phase 18 (chrome)
- **What:** the pages are authored for the final look and degrade in our
  renderer; nothing was faked to hide it.
  - ~~`border-radius` is not painted~~ Done in phase 8 (rounded-rect items,
    `corner-shape`); the pages' baselines were re-blessed with squircle corners.
  - Inline `<svg>` is not drawn, so the mark is built from CSS boxes (a
    simplified small-size mark, not `packaging/logo/pelorus.svg`; the guide
    asks for a small-size mark anyway). Replace with the real logo once images
    or SVG paint.
  - Only Noto Sans Regular is bundled: no bold or italic, so hierarchy is size
    and colour. `monospace` falls back to Ahem; avoided.
  - List markers, `letter-spacing` and `text-transform` do not paint; the pages
    avoid them.
  - `prefers-color-scheme` is pinned to light in `StyleEngine::new` on purpose
    (fingerprinting). `new_with_color_scheme` exists for the corpus and a future
    setting; nothing in the product path passes `true` yet.
  - The pages show placeholders (`data-field`) for version, address, reason and
    sandbox state until the browser process can fill them.

## Phase 18: squircle windows (px-display)

- **Aliased window edge without a compositor (X11).** With no compositing
  manager (`_NET_WM_CM_S0` unowned) the squircle is cut with the SHAPE
  extension, a 1-bit region: the corners are squircle-shaped but have jagged,
  not anti-aliased, edges. Closing it needs a compositor on the user's side or
  a fake-translucency scheme (root-pixmap capture) that is its own ADR.
  `X11Window::shape_mode()` reports `ShapeExt`; `ShapeMode::is_antialiased()` is
  false.
- **Rectangular window with no SHAPE extension and no compositor (X11).**
  `ShapeMode::Software`: the window stays a rectangle; corner input is still
  discarded in software and a warning is printed to stderr (never silent). In
  practice every X server has SHAPE; Xvfb, Xorg and XWayland do.
- **Win32 anti-aliasing is by `UpdateLayeredWindow`, unverified.** Pixels with
  alpha 1..127 are not click-through natively (only alpha 0 is); our
  `WM_NCHITTEST` answers `HTTRANSPARENT`, which the system honours for windows
  of the same thread only.
- **Resize grips and drag regions are invisible.** No hard-edged affordance is
  drawn. Without a window manager that knows `_NET_WM_MOVERESIZE` (X11) the window is
  moved only by what that one has of its own.
- **While an edge is dragged on Windows** the last frame is stretched to the window: the
  system runs its own loop until the button is let go of, and the page is laid out then.
- **Window shadows** are not drawn on either OS (a compositor may add its own;
  an ARGB shadow margin is a layout change).

## Soft corners: what the engine still cannot draw (phase 8 follow-up)

- **Found in:** phase 8, `border-radius` / `corner-shape` paint
- **Belongs to:** phase 8 (paint), phase 18 (chrome), later form-control work
- **What:** the user directive is that nothing in the app is a hard-edged box.
  Done: backgrounds, borders and `overflow` clips follow `border-radius` and
  `corner-shape` (integer 8x8-sample coverage); the built-in pages use
  `corner-shape: squircle`; the product UA sheet in `px-fetch` gives `input`,
  `button`, `select`, `textarea`, `meter` and `progress` a 10px squircle that
  authored CSS overrides. Not possible yet, because the thing itself does not
  exist in the engine:
  - ~~`outline` is not painted at all.~~ Done 2026-12-22, following the border
    shape; every `outline-style` is drawn solid.
  - ~~Form controls have no native rendering.~~ Done 2026-12-22; see Forms below.
  - ~~Scrollbars and thumbs do not exist.~~ Done 2026-12-22: a squircle thumb and no
    track.
  - ~~Text selection highlight rects do not exist.~~ Done 2026-12-22: a squircle
    for each stretch of a line, see-through.
  - `layout.unimplemented` is switched on to get `corner-shape` out of stylo;
    it also enables `zoom` (applies correctly, pinned by a test), `contain`,
    counters, `user-select`, `mask-*` parse. None other changes a used value
    today.
  - Radii of an inline box piece are resolved against the piece, not the whole
    inline box, and a corner shared across line fragments is square on the cut
    edge (`box-decoration-break: slice` only).

## Page effects (2026-12-22): what is approximated

- **Gradient colour spaces.** `in oklab`, `in oklch` and the rest interpolate in sRGB. A
  midpoint hint is two straight pieces, not the specified power curve.
- **Opacity of an inline box** multiplies the colours it paints with instead of
  grouping, and does not reach an inline-block inside it (`px_paint::build`).
- **`-webkit-gradient()`** (the 2008 syntax) is not parsed by stylo here.
- **Filters and the like (`px_paint::effects`).** `filter: url()` on a box of the page (what is
  in a drawing has it), `clip-path: path()`,
  `shape()` and `url()`, `mask-border` and `mask-clip: no-clip` are not read. A filter is
  worked out in sRGB, and a blur is three box blurs. What `clip-path` or `mask` hides can
  still be pressed. An inline box takes none of them, nor does a page in a page, which
  only fades. A stacking context does not keep a blend from what is under its group unless
  the group is drawn apart for another reason.
- **GPU wire.** Gradients, shadows, effects and opacity groups cross it as nothing, like
  images. The software rasterizer, which the shell uses, draws them all.
- **Shadows are blurred again on every frame.** Cheap for square boxes; a page of large
  rounded shadows would want a cache.

## Phase 12 / 18 integration: live web in the shell (px-shell + px-net `browse`)

`px-shell https://...` now loads real pages through `SecureFetcher` (see
`docs/phase-12-integration.md`, "Live web in the shell"). What the first real
sites showed, none of it fixed here:

- **Layout still blocks.** Pages load on their own threads now, but a page is parsed,
  styled and laid out on the window's thread, twice when it has pictures. Belongs with the
  Phase 19 split.
- **A name is resolved by the system resolver**, on the load's thread, and Stop cannot
  interrupt it. `px_net::resolver` (DoH) has no caller.
- **Cookies are kept or not, all of them (ADR 054).** Off in Settings forgets everything;
  forgetting one site, or keeping only some, has no control yet. The file is not
  encrypted, which the switch says (Phase 19 has that ADR; change the words with it).
  A second window has no profile while the first is open: one process should own all the
  windows.
- **A cookie with an unreadable `Path`, `Max-Age` or `SameSite` is refused**, where RFC
  6265bis ignores the attribute. Deliberate (`px_net::cookie`); look here first when a
  site will not sign in.
- Cookies come back in the store's order, not the order they were set in, which decides
  the order of equal paths in a `Cookie` header.
- HTTP/2 (ADR 088): a page's priorities (`fetchpriority`) are not passed on, a server that
  asks for HTTP/1.1 after all is not heeded, and there is no `WebSocket` over it. No HTTP/3.
  A packed body is decoded whole after it arrives, not as it does.
- An imported stylesheet is requested with the document's referrer, not the importing
  sheet's address, which is what Fetch asks for (`Loader::stylesheet` has no client but
  the document). Page CSS reaches inline `<svg>` without the sheets it imports.
- **Stylesheet MIME sniffing.** A no-cors cross-origin stylesheet is opaque, so its
  `Content-Type` is not visible; the shell only drops a body that starts with `<`.
- **Inline `style=""` attributes are not checked against CSP** (`style-src-attr`
  and `'unsafe-inline'`): only `<style>` elements are. Same for `<meta>` CSP.
- **COEP** from the navigation response is not carried into stylesheet requests
  (`DocumentFacts::embedder_policy` vs `FetchContext::embedder_policy` differ in
  type); CSP and Referrer-Policy are.
- **Address bar** shows the whole host emphasised; the registrable-domain split
  needs the PSL in the UI path. IDN hosts are shown as the parser gives them.
- **Font fallback.** `px_layout::text::set_web_fallback(true)` (the shell turns it
  on) sends unknown/generic families to Noto Sans; the conformance default (Ahem)
  is unchanged. There is no serif/monospace face, no system fonts, no web fonts:
  icon fonts draw as missing-glyph boxes.
- **`<noscript>`** is parsed as raw text (scripting-enabled parser) and hidden by the
  shell's UA stylesheet.
- Engine gaps seen on real pages (images, flex/grid page layout, `<pre>` and
  `<code>` whitespace, form controls, positioned headers, media queries, `calc`)
  are listed per site in `docs/brand/ui-live-web-*.png` review notes in the branch
  report.

## Phase 15 images (branch phase15/images)

- **GPU wire carries no images.** `px_gpu::wire::item_to_wire` turns an
  `Item::Image` into a transparent fill: the image table of a `DisplayList` is not
  part of the frame message. Only the in-process software rasterizer (what
  `px-shell` and the render corpus use) draws pictures. Needs an image table in
  the wire format and a size cap there before the GPU path can show them.
- **Formats.** AVIF is not decoded: `<picture><source type=image/avif>` is skipped as a
  browser without it would, a bare `<img>` of one shows its `alt`. WebP is, since 2026-12-23
  (ADR 063). SVG is refused by `Loader::image` and by the
  `<source type>` rule. An animated GIF or APNG shows its first frame (no frame
  clock yet). ICC profiles are ignored (ADR 042), and so is which way up a WebP or a PNG says it is.
- ~~**`data:` URLs** in `src`, `srcset` and `url()` are not fetched or decoded.~~ Done
  2026-12-22 (`px_net::data_url`): pictures, fonts and `text/css` sheets, under the
  document's CSP, at most 256 inline pictures a page.
- **`srcset`/`sizes`** are evaluated at a device pixel ratio of 1; `sizes` knows
  `px`, `vw`, `em` and `(min|max)-width` conditions, not `calc()`. A page resized
  after load falls back on what was fetched for the plan width (1024 px).
  `loading=lazy`, `decoding`, `crossorigin`, `referrerpolicy` and `image-set()` are
  not honoured; `<img>` with `usemap` and `<input type=image>` are not images.
- There is no image cache across loads.
- **Background images.** `content-box` does not know a padding that is a percentage; a
  layer that expands to more than 20,000 tiles paints nothing; `background-attachment:
  fixed` scrolls like `scroll` but for the canvas; a layer with a `background-blend-mode`
  blends with whatever is under the box where the box has nothing there; the canvas background image is placed against the
  whole canvas, not the root element's box.
- **Replaced sizing** is the simplified min/max form of CSS 2.1 10.4 (see
  `px_layout::replaced`); `aspect-ratio`, percentage heights against a definite
  containing height, flex stretch of an image item and `<img>` as a grid item are
  not specialised. A broken image with `width`/`height` attributes and `alt`
  shows only the alt text, not a sized box.
- **WPT image tests.** `grid-abspos-staticpos-align-self-img-001` passes only
  because the render corpus renders vendored WPT pages without pictures: with its
  `colors-8x16.png` loaded the test and reference differ, because `align-self` for
  an absolutely positioned grid child is not implemented. Revisit when that lands,
  then let WPT pages load pictures (`px-paint/examples/render_pages.rs`, `own`).
- **`px-paint` still has its own PNG decoder** next to `px-image` (ADR 042).

## Layout of real pages (phase7/layout-real-sites)

Fixed on this branch: `box-sizing: border-box` on blocks (flex/grid already had it),
`margin: 0 auto` + `max-width` centring, percentage `height`/`min-height`/`max-height`
against a definite parent (root basis = viewport height via `layout_document_in`),
`position: absolute` with `top`+`bottom` (stretch), percentage insets and `auto` margins,
`width: min-content | max-content | fit-content | stretch`, `aspect-ratio` on blocks,
translate-only `transform`, `z-index` on flex/grid items. Still open:

- ~~**`::before` / `::after` generated content.**~~ Done (phase6/generated-content).
  `StyleEngine::style_document(&mut Arena)` replaces `style_root_for` + `resolve`: it
  resolves style (stylo already cascades the eager pseudos), then materialises
  `<px-before>`, `<px-after>` and `<px-marker>` elements in the arena with the pseudo's
  computed style, so layout and paint see ordinary boxes (`crates/px-css/src/generated.rs`).
  Implemented: `content` strings, `attr()`, `counter()`/`counters()` with
  `counter-reset`/`counter-increment` scopes, `open-quote`/`close-quote` and `quotes`,
  `content: ""` boxes with any display/position/float/size/background, list markers
  (`list-style-type` disc/circle/square drawn as shapes, decimal, decimal-leading-zero,
  lower/upper-alpha/latin, lower/upper-roman, lower-greek, strings, none; `outside` hangs
  left of the first line, `inside` is inline), `<ol start reversed>`, `<li value>`, the
  `type` attribute, default list styles by nesting depth, `li::marker` `content` and
  `color`. Callers that do not use `style_document` (px-fetch, the px-pages and px-a11y
  tests) simply see no generated content. Still open:
  - `counter-set` (gecko-only in stylo's property list), `counter-reset: reversed()`,
    `alt` text after `/`, gradients as `content`, and
    `quotes: auto` is always English curly quotes (no `lang` lookup).
  - `::marker` styling beyond `content` and `color` (font, size and `::marker` as a box),
    another marker in the place of a `list-style-image` that does not come, the CJK/Armenian/Georgian/Hebrew counter styles (they fall back to
    decimal), `symbols()`/`@counter-style`.
  - `::first-line`, `::first-letter`, `::selection` and `::placeholder` are not generated.
  - The generated elements are in the arena (`px-` local names) until the next
    `style_document`; script and a11y consumers that walk the DOM after styling will see
    them and should skip `px_css::generated::is_generated`.
  - The vendored WPT corpus has no generated-content, css-pseudo or css-lists directory
    (the sandbox could not reach GitHub to vendor one), so the instrument is
    `crates/px-layout/tests/generated.rs` (test/reference pairs, ADR 029's comparison)
    and the `gen-*` / `site-generated` render fixtures.
  - A shrink-to-fit inline-block no longer counts its own margin in its width (found by
    the marker's margin; grid floor 67 to 70).
- **Non-translate transforms** (`scale`, `rotate`, `skew`, `matrix`) are ignored.
- **Percentage heights through flex items** still compute to `auto` (a stretched flex item
  is not a basis), and so does one inside an absolute box whose own height is a percentage
  of a containing block that is as tall as its content: the box gets its height after its
  content was laid out.
  `top`/`bottom` percentages on `position: relative` resolve against nothing.
- **WPT reftest oracle.** Most remaining css2/flexbox/grid failures are the geometry
  oracle's blind spot (float/flex/abspos reference spelled with different box
  counts), not layout defects; reading them rectangle by rectangle found none of the
  real-site bugs fixed here. The fixtures `tests/render/pages/site-*.html` are the
  better instrument for real-page layout.
- Flex/grid items' `order` does not affect paint order; grid `z-index` ordering of
  overlapped items is by DOM order only.

## SVG (ADR 049, 051)

- Done 2026-11-06 (ADR 051): SVG is rendered again at the used size at paint time
  (sharp when enlarged, `preserveAspectRatio` re-run in a box of another shape), an
  SVG with a `viewBox` and no size fills its container width, and page CSS
  (`.icon path { fill: red }`, type/class/id with descendant and child combinators)
  reaches inline `<svg>`.
- An SVG in a `background-image` or a mask is drawn at the size of its first tile; where tiles
  are not whole pixels apart, others are up to a pixel larger or smaller than it.
- What is drawn of a page's SVGs is kept from one display list to the next
  (`px_paint::Kept`), but for those with words in them: their letters may have come since.
- A ratio-only `<svg>`/`<img>` fills the containing block width minus its own border
  and padding; a horizontal margin is not subtracted, so it overflows by the margin.
  Its min-content contribution is the intrinsic size.
- A `<style>` in an SVG that is a picture is the small subset only: no `@media`,
  pseudo-classes, attribute or sibling selectors, `!important`, `inherit`.
- Words are drawn (ADR 082) but not selected, found with Ctrl+F or underlined, and
  `textPath`, `rotate`, `textLength` and `baseline-shift` do nothing.
- Not drawn: an `image` that the document doesn't hold itself (`data:`), one that is an SVG,
  `foreignObject`, animation, `context-stroke` in a `marker`. What goes over the edge
  of a nested `svg`, a `symbol` or a `marker` isn't cut off.
- A filter with `feImage`, `feDiffuseLighting`, `feSpecularLighting` or `feConvolveMatrix` is
  left out as a whole, and `stitchTiles` does nothing. A step's own part of the region is a box
  of whole pixels, also where the drawing is turned.
- An address in a `url()` or after an `<img>`'s `#` that names a part of a file of icons (ADR 098
  has it for `<use>`).
- On a screen that draws larger, photos and canvases are those meant for one to one (ADR 071).
  On Linux the scale is read as the window opens, and Wayland's own is not asked for.

## Navigation (px-shell)

- **A `<meta http-equiv=Content-Security-Policy>` is applied by the page's process only**
  (ADR 059), before it asks for anything. The network does not know of it, so a process
  that a site has taken over is held by the header's policy alone. One that a script adds
  is not applied.
- A redirect whose `Location` has its own `#fragment` loses it (`Loader::navigate`
  serializes without one); the fragment asked for is kept, as Fetch says when the redirect
  has none.
- `:target` does not match: the style engine is not told the fragment.
- Text that is no address gets a page saying so. Searching from the address bar needs a
  search service, which is the owner's choice and not made yet.

## Scrolling (px-layout `scroll`, px-paint `scene`, px-shell)

- A right-to-left scroller starts at its left, and what overflows to its left cannot be
  reached. A page wider than the window starts at its left likewise.
- `position: sticky` on an inline box does nothing, and an inline box is no containing
  block for an absolute one.
- `overflow-y: hidden` on the root or `<body>` keeps the wheel from scrolling the page, as behind
  an open cart, and takes its bar away. The keys scroll it all the same: a page uses it too to
  keep the reader from what is behind a demand (ADR 055). Nothing says so to who has only a
  mouse.
- `scrollbar-gutter` does nothing. Bars take no room, which is what `auto` means for overlay
  bars.
- What the reader scrolls (the wheel, keys, find in page) moves at once and not smoothly.
- `scroll-snap-*` counts for what scripts scroll and not for the wheel, whose steps are
  shorter than a card: it would never get to the next one. `scroll-snap-stop` is not read.
- `background-attachment: fixed` scrolls with its box.
- Every frame copies the page's whole display list and rasterizes it again. A very long
  page scrolls slowly before it scrolls wrongly; keep the raster of what did not move when
  it matters.
- A box's own bar is painted under positioned boxes that scroll in it.
- Pressing beside a thumb does nothing; it should go a page that way. Middle-click
  scrolling does not exist.

## Borders and `text-overflow` (px-paint, px-layout)

- Collapsed table borders are still filled rectangles, one per edge, whatever their style:
  `border-collapse: collapse` with `dashed` draws a solid line, and so does `column-rule`.
- `border-image`: an SVG is drawn in its own size and then enlarged.
- `text-underline-position` is not read. A line under text stops for the letters it meets
  (px-paint `build/ink`), but for those as wide as they are high, as Chinese and Japanese ones
  are: `text-decoration-skip-ink: all` is `auto`.
- `text-overflow` marks only the end edge of left-to-right lines. An overflowing
  right-to-left line is clipped without a mark, and a first value (`ellipsis clip`) is
  ignored. The background of an inline box that is cut still reaches as far as it did.

## Forms (px-dom `form`, px-layout and px-paint `control`, px-shell `forms`)

- `type=date`, `month`, `week` and `datetime-local` are fields of text with a calendar
  under them, `time` and `color` fields of text alone. The calendar speaks English, begins
  its weeks on a Sunday, and does not mark today: a page's process isn't told where the
  reader's clock stands (ADR 066).
- A `<progress>` that does not say how far it is stands still.
- `<legend>` is a line inside its box and not in the border.
- A form is sent in UTF-8 whatever the page's encoding and `accept-charset` say.
- `:hover` and `:active` lay the whole page out again when a rule may ask about what the
  pointer came to or left (`StyleEngine::minds`), however little changes. The pointer on a
  label is not on its control, and what is pressed with a key is not `:active`. `:target`
  never matches. A page's own pointers (`cursor: url(...)`) are not drawn and `cursor: none`
  is an arrow, so that the reader always sees where they press (ADR 055); `grab` and
  `zoom-in` are the hand.
- What moves (`px_css::motion`) is styled and laid out as a whole page for every picture of
  it, even an `opacity` alone; a page that takes long to lay out has fewer pictures and
  never waits for them. Scroll-driven animations and `@starting-style` are not there. A hidden page's clock goes on. The reader's wish for
  less movement (`prefers-reduced-motion`) is not asked of the system yet: every site is
  told that there is none (`px_css::media`), as the wish would tell readers apart.
- The caret moves by character and not by what the reader sees as one (an accent on its
  own, most emoji sequences). `px-text` has no grapheme segmentation yet.
- A tab in a field is always eight spaces wide.
- What was typed is kept for the last five pages of a tab, whole pages at a time. Going
  back further than that asks the site again and the form is empty.
- Nothing marks a password field on an `http` page by itself (its address is marked, ADR 104). A
  form that goes to an `https` address which sends it on, body and all, to an `http` one (307 and
  308) is not asked about, and neither is what a script sends in a page of its own.
- Percentages in the padding of a control are resolved against zero when its text is
  placed.
- A password cannot be shown, generated or remembered.

## Reading a page (px-layout `prose`, px-shell `marks` and `shell/reading`)

- `user-select: all` selects as `text` does, and `contain` as well. What `::marker` and
  `list-style` draw cannot be selected.
- Text in form fields is not found by the find bar, and an image's `alt` is not copied.
- Only plain text is copied. The primary selection of X11 (select, then press the middle
  button) is not set or pasted.
- Shift with the arrow keys does not extend a selection, and there is no caret browsing.
- Selected text cannot be dragged elsewhere, nor a link or a picture (ADR 091).
- No key opens the menu of the second button (ADR 086). A picture that is a background is not offered,
  nor is a file that a page holds itself (`data:`, `blob:`).
- The size chosen for a site is forgotten with the window, and the gap for a menu's arrow
  and the scrollbars stay as they are at every size.
- Finding does not see through accents (`e` does not find `é`), and what is in a box that
  scrolls sideways or is cut off is found and may still be out of sight.

## Bold and italic (px-layout `fontset`)

- A font with axes in the CFF2 format is refused. What `MVAR` says of the height of its
  lines is not read, and `font-synthesis-style` counts as `font-synthesis-weight`.
- Letters that are thickened keep their width, as in the other browsers, so they stand a
  little closer.

## What pages take for granted (px-shell `ua`, px-dom `fold`, px-layout `fontset`)

- **Emoji** have their colours (px-text `colour`, px-paint `coloured`), with these limits.
  Words in an SVG picture and on a `<canvas>` are outlines, so an emoji of a font of pictures
  is not there. The shadow of an emoji has its colours instead of the shadow's. A layer that
  is to make what is under it lighter or darker lies over it. `font-palette` and
  `font-variant-emoji` do nothing.
- Chinese, Japanese and Korean share characters that each draws its own way. The font is
  chosen by what is installed and not by the page's `lang`.
- The other fonts of the machine are opened one at a time by the thread that lays out, so
  the first page in a new script waits for its font to be read.
- Text in the window's own frame (tab titles, the address) finds characters in other fonts
  and is not shaped: Arabic there is not joined, and nothing runs right to left.
- A word that is in a closed `<details>` is not found by the find bar.
- `::first-letter` does nothing: it is not in stylo's Servo half.
- `<pre>` and `<code>` are 16px where other browsers make a font that is only
  `monospace` 13px.
- `<body vlink alink>`, `<table background>` and the size of `<video>` say nothing.

## Said before it is so (ADR 055)

- `crates/px-pages/pages/privacy.html` says that pages run in a sandbox and that the
  browser does not start without one, and that updates are checked weekly. Neither is so
  yet, and nothing opens the page. It is not to be reachable before both are, or before it
  says what is not.

## Saving files

What an address answers with is saved when the engine cannot show it or its site says so
(`px_net::save`, `px_shell::saving`, `px_store::downloads`; Ctrl+J). Not done:

- **The broker does not write them.** The build spec has it do so; `px-store` writes from
  the window's process, where the network is too until it has its own. `Part` is what moves.
- **On Linux a saved file carries no mark.** The spec asks for the xattr equivalent of
  Windows' mark. `user.xdg.origin.url` holds the address, which is what the reader was
  doing and not only where the file is from, and setting any takes a system call that no
  crate allowed to touch files may make. A new file is not executable. Needs a decision.
- A file cannot be opened, or its folder shown, from the panel: that starts a program.
- The list is of this window and is forgotten with it. One that is cut off cannot be
  taken up again (`Range`). Closing the window gives up on what is still arriving, without
  asking.
- What is saved from the menu gets no name of the reader's, and a page can be saved as a PDF
  file only (ADR 094). A file that a page makes is held
  whole until it is written, 60 MiB at most (ADR 081).
- A body with a `Content-Encoding` is held whole to be decoded, so one over 32 MiB is
  refused; `px-compress` has no streaming form.
- What has no `Content-Type` is taken for a page (MIME Sniffing would look at it).

## Bookmarks and history

Two lists and one panel (`px_store::places`, `px_shell::places`, `px_ui::places`; Ctrl+D,
Ctrl+Shift+O, Ctrl+H; ADR 056). Not done:

- Bookmarks have no folders, no order but the newest first, and cannot be renamed. There
  is no import or export, though the file is text.
- The panel cannot be searched; typing in the address bar does that.
- History has no days in it, and the only ways to forget are one address or all of them.
- The two files are not encrypted, like the cookie store (see ADR 054). The words in the
  panel and in Settings change when they are.
- The address bar offers nothing before something is typed, and never searches. Which
  search service, if any, is the owner's to say.

## Pages in processes of their own (ADR 057)

`px_broker::page`, `px_shell::remote`, `px_content::page`, `px_page`. Not done:

- ~~**The network process.**~~ Done 2026-12-23 (ADR 064): TLS, HTTP and the codings are read
  in a process that has no network. The cookies and the profile stay with the window.
- **One reader for all sites.** A server that took the reading process over could see what
  others send until it is found out. One for each site would end that; the cut allows it.
- `px-net` reads on one thread, so a large body that is being unpacked keeps others waiting.
- **Pixels go through the pipe.** A page that changes everywhere sends about 2.5 MB for
  each frame of a 1000 by 640 window, copied four times. Measure on a real display before
  choosing shared memory.
- **Windows has no second stage** (ADR 048), so the check before the first page is Linux
  only.
- **The seccomp list was written for script.** Drawing pages passes under it as it is; it
  has not been made narrower for what pages do not need.
- **A page that is slow holds its own frame.** Scrolling is drawn by the process, so a
  page that is being laid out again does not scroll until that is done.
- The number of processes is limited and not weighed: a hidden tab keeps its process
  until the tab goes. Memory pressure is not looked at.
- `px-page` is not in the fuzz targets as a whole; the parsers it calls are. A target that
  speaks `ToPage` to a `Host` would find what falls between them.

## Frames (ADR 065)

`px_page::frames`, `px_shell::shell::frames`, `px_script::dom::framed`. Not done, the ones
that sites miss most first:

- **A window that a script opened** (ADR 087, px-shell `shell/windows`) is a tab, and all it
  has for the page that opened it is messages, `location`, `closed` and `close()`. One of the
  same site has no `document` for it, so what a script writes into an empty one is lost.
  `focus()` does nothing. What is posted before the page is there is lost, as elsewhere.
- **The `User-Agent` names no browser** (ADR 053), and programs that look for one refuse
  this one. Seen with a text editor that many sites use: it works when its check is passed.
  What ADR 053 says would reopen this is a count of sites; that is the first.
- **Pages of one origin in each other** (ADR 093). What one keeps in `localStorage` the other
  has only when the window has passed it on. A script with an address that is written into a
  page runs when it comes, and what is written after it does not wait. A range or a selection
  has its ends in one page only. What is written into a frame whose page is still on its way
  is gone when that comes, where the standard stops it from coming. A page whose policy lets no
  script run, or that is a picture or plain text, cannot be looked into. An element that another page's scripts still hold when its own
  page is gone answers with a `TypeError`.
- A `MessagePort` cannot be sent to a page in another process.
- Going back does not go back in a frame, and `history.back()` there does nothing.
- A file saved from a link in a frame is not saved. It could be when the reader pressed it.
- The find bar looks in the page at the top only.
- Round corners of a frame, or around it, do not cut off what is in it.
- `transform` and filters of a frame's own do not reach what is in it.
- `<frameset>`, `<object>` and `<embed>` have no page in them, and `srcdoc` and frames do
  nothing in a page that is a file. `data:` and `javascript:` addresses leave a frame empty.
- `loading=lazy` looks at how far a frame is from the page area only when a picture is made.
- Everything of a frame is drawn, also what is not in sight, up to 16 384 pixels high.
- `length` of the window of a page of another origin is always 0, and its frames cannot be
  reached.
- `frame-ancestors` and `X-Frame-Options` show our page in the frame, and `load` is told,
  so a script cannot tell which it was; neither can the reader open the page beside.

## Trackers (ADR 058)

- A tracker under the site's own name is not seen: the resolver gives `px_block::cname` no
  names. Nor is one on an address of the site's own that passes things on.
- The list is short and only as new as the browser. See the ADR for the larger ones.
- `px_block::stats` and `isolation` are used by nothing. Blocked requests are counted for
  one page and forgotten with it.
- Bounce tracking (a link that goes by way of a tracker) is followed like any redirect.
  The tracker has its cookies only for itself, but it does see the visit.

## What stylo's Servo half lacks (px-css `lacking`, `container`)

- `@container` is rewritten into rules for elements with a state of ours, so
  `CSSContainerRule` is a `CSSMediaRule` to script, and one nested in a style rule that has
  rules of its own goes by the element of the outer rule, not by theirs. `style()` and
  `scroll-state()` queries are never so.
- `:dir()` goes by the nearest `dir=rtl` around, whatever says `ltr` in between.
  `::first-line`, `:paused` and the like match nothing (`selectors`), and `selectorText`
  shows what they were rewritten to.
- `scrollbar-width` says `thin` is `auto`, and that the page itself has no scrollbar is not
  heeded: the reader would not know that there is more.
- Anchors are not read, and `text-wrap: pretty` is `wrap`.
- `subgrid` (px-layout `grid/sub`): one in another one gets its lines, but counts as a whole
  for the size of the tracks two further out. A gutter that is a share of the height is
  nothing. Nothing in a grid goes by its baseline, here or elsewhere.
- Columns (px-layout `multicol`): a box with a border, a background or room around what is in
  it is never cut, `column-fill` and `orphans`/`widows` are not
  read, and `column-span: all` only counts for a child of the box with the columns.

## Turned boxes (px-layout `turn`, px-paint `turned`)

- Everything is flat: `perspective` does nothing, and `preserve-3d` only says whose back is
  seen, not what is before what.
- A control in a turned box is drawn there and pressed where it was. A frame in one is put
  where its box goes and is not turned itself. So is the bar of a box that scrolls.
- What a turned box covers past the page's end cannot be scrolled to.
- More than four boxes in each other that are turned otherwise than by a size are not drawn.

## What scripts play (px-script `dom::play`, px-css `scripted`)

- `getAnimations()` has the animations of scripts, not those of the style, so a page that
  waits for a transition by it does not wait. `pseudoElement` is kept and plays nothing.
- `accumulate` is `add`. There is one timeline: `scroll()` and `view()` are not read, and
  `animation.timeline` cannot be changed.
- What an element has without what is played on it is what it had when that began.

## Over the page (px-dom `top`, px-script `dom::over`)

- What is under a modal dialog is not `inert`: the pointer and Tab do not get to it, but a
  script that puts the focus there does. What has the keyboard when it becomes `inert` keeps
  it, and those who hear the page are read what is.
- `::backdrop` is a color over the whole window: no picture, filter or transition.
- A page whose policy forbids scripts has dialogs and popovers that never open.
- `getSelection()` is what the page selected. What the reader selects is not told to it, and
  what it selects is not shown.

## Scripts (ADR 059)

`px_script::dom`, `px_page::{live,run,load,acts}`, `px_shell::shell::going`. Not done, the
ones that sites miss most first:

- **`<canvas>`**: done (ADR 069), without `filter`, `transferControlToOffscreen`,
  `bitmaprenderer` and WebGL. A picture asked for with `crossorigin` still counts as another site's when it is
  drawn. `ctx.fillStyle` gives a new object for a gradient each time it is read.
- Stylesheet objects (`px_script::dom::sheets`): the sheet behind an `@import` cannot be had
  (`CSSImportRule.styleSheet`), `@page`, `@counter-style`, `@property` and the rest are plain
  `CSSRule`s with a text, and fonts are only read. A property put into an array of adopted
  sheets with `defineProperty` is not seen. A sheet that a script made stays for as long as
  the page. A sheet of a file is never readable, as nobody says whose it is.
- Custom elements (`px_script::dom::custom`): none that extend a built-in one (`is`), and
  `adoptedCallback`, `formAssociatedCallback` and `formStateRestoreCallback` are never called.
- What `attachInternals` gives (`px_script::dom::internals`): what is set of `ARIAMixin` is a
  property of the object and tells nobody anything, `states` cannot be gone through, a file
  as the value for a form sends nothing, values go after those of the form's own controls
  and not in the order of the page, and a click on a label does not reach the element.
- Shadow trees (`px_dom::shadow`): slots are filled by name only (no `slotAssignment`), a
  tree is not copied with its host (`shadowrootclonable`), and there is no
  `setHTMLUnsafe` or `getHTML`. A click in one with `delegatesFocus` gives the
  keyboard to nothing. `:host` rules
  go for the host, but `:host-context()` is not known. Every tree with sheets of its own
  has its own rules; pages with thousands of different ones will be slow.
- Observers (`px_script::dom::sight`): an `SVGElement` has no size of its own, a sheet
  that is `vertical` is measured as if it were not, and a clip by `clip-path` or a corner
  that is round is not one. A page nobody sees is told nothing until somebody does.
- `requestIdleCallback` runs once what waits now has run, whether or not more comes.
- A `MessagePort` stays for as long as its page, also when nobody can reach it any more.
- **What sites keep by script is gone when the window closes** (ADR 062), also where the
  reader has cookies kept. For the owner: should the one switch cover both? Its wording
  speaks of cookies only.
- A `BroadcastChannel` reaches the open pages that share what the site keeps; one that is
  put aside does not hear it later.
- The Cache API is not there. A lone surrogate in a name or a value
  of `localStorage` becomes U+FFFD.
- **`indexedDB` in two tabs at once** (ADR 084): transactions of one page do not wait for
  those of another, so of two changes to one record at the same moment one is lost. It would
  take the window to say who is next. Workers have none, `databases()` is not there, stores
  and indexes cannot be given another name, and `Error`s that are kept lose what is beside
  their message.
- **`Intl` is in English only** (ADR 066), has no `Segmenter` and no `DurationFormat`, and
  a page's clock is UTC. For the owner: a switch for the time zone, and more languages.
- Form validity (`px_script::dom::validity`): a control that is not in the page is only asked
  whether it is empty, and `pattern` is not looked at for each address of a `multiple` field.
- `performance` says nothing of what was fetched, nor when anything was drawn. A
  `FontFace` that script makes says it has loaded before it is here.
- **Answers that go on** (ADR 073) are those that say so by their type or by `no-store`,
  and only for `fetch` and `EventSource`: an `XMLHttpRequest` is told of its progress once,
  and a packed answer is read whole. A `WebSocket` (ADR 074) has no compression. An
  address from `URL.createObjectURL` cannot be opened in a tab or a frame when it is of a
  page; `keepalive`, and what `sendBeacon` says, ends with its page.
- A paste is told to the page with its text (`DataTransfer`); a copy and a cut are not, so
  what the reader copies is what is selected.
- **A page cannot put text on the clipboard** (`navigator.clipboard`, `execCommand('copy')`),
  so a "copy the code" button says that it failed. A press could allow it once, as Ctrl+C
  does (`Grants::copy`), but a page may then swap what the reader meant to copy: it needs a
  word in the window that says so.
- A site cannot be let into the reader's own network (ADR 061); a switch for one site
  belongs with those for trackers and scripts.
- What is kept from one request to the next is little (ADR 067), so `cache` only
  matters where it asks for what is in one.
- What a page sends is at most 2 MiB, like a form.
- A document read from XML says `application/xml` whatever it was asked to be, its
  `innerHTML` is written as HTML, and its CDATA is plain text.
- A computed margin in `%` of an item of a grid is taken of the grid, not of the item's area.
- Pages in other encodings than UTF-8, UTF-16 and windows-1252 are read as UTF-8
  (`px_dom::encoding`), and `TextDecoder` knows no others.
- An `XMLHttpRequest` that has its answer, and 256 others after it, is told nothing any
  more unless it is used again: what listens to it would keep it for as long as the page.
- Modules (`px_script::dom::modules`): `import()` in a script with a nonce does not carry
  that nonce, so a policy with a nonce and without `strict-dynamic` refuses it. There are
  no modules of CSS, and `<link rel=modulepreload>` asks for nothing.
- XPath (`px_dom::xpath`): the namespace axis has nothing on it.
- What is worked out from a page after a change still grows with the page, not with the change
  (ADR 072): the document is compared, the tree copied, and offsets, transforms and scrolling
  are done to all of it. A page with `:has()` in its rules, with shadow trees or with container
  queries is styled from nothing. The scene is always made from nothing.
- **There is no switch for scripts,** for one site or for all.
- `setTimeout` with text does nothing.
- While a page waits for the reader (`alert`, ADR 083) its other tabs of the same process wait
  too, as the standard has it.
- `MutationObserver` has no transient observers, and hears of what the parser adds at the next script, not node by node.
- A cookie that another tab, or the answer to another request, sets is seen by a page's
  scripts only once something of the page's own is answered.
- After Stop a page gets nothing more from the network, whatever its scripts ask.
- `document.write` once a page has loaded begins a new page in the same place, with a new
  global object.
- A `style` attribute is not checked against the page's policy (`style-src-attr`).
- `<link rel=preload>` and the style sheets for print are said to have loaded and are not
  fetched.
- Nodes that scripts take out and forget are not freed until the page goes.
- A form control that the parser ties to a form elsewhere (`<table><form>`) is tied by
  where it is. `labels` gives a new list each time.
- The engine drops an error now and then: `'' + o`, where turning `o` into text never ends,
  is `0`.
- The window looks for what a page has to say ten times a second while anything goes on in
  it, and more often while it changes. Waking the window from outside would cost nothing
  while nothing is said; `px-display` has no way to.
- Windows tells of a key that is let go; neither side tells of modifier keys alone.
- Streams (`px_script::dom::streams`): an answer whose length is not said is handed over as it
  comes, but not one that is packed (`px-compress` has no streaming form) or that is kept for
  the next time. Nothing is sent piece by piece. There is no reading into the caller's own buffer
  (`getReader({mode: 'byob'})`), and a stream cannot be given to another window.
- `console` has no place to be read in the window. The last 100 lines are kept for tests.
- Of a slider's thumb and track (`::-webkit-slider-thumb`, `::slider-track`) the size, the
  color, one border, one corner and `margin-top` are drawn: no pictures and no shadows. Of
  two sliders on top of each other only the upper one can be moved, also where
  `pointer-events` lets the thumb of the lower one through.

## Workers (ADR 075)

- `importScripts` for something new fails once the worker's script has run. Some tools ask for
  the larger part of themselves with the first message.
- No `SharedWorker`, no service worker, and no `MessagePort` can go to a worker. Its errors
  come without a line and a column.
- A worker whose process ends because it took too long says nothing to its page.
- `credentials` of `new Worker` says nothing: the script comes from the page's own origin.

## Attributes of drawings as values (SVG 2)

- `viewBox.baseVal` and the points of a list are copies: what is written to one does not go
  into the attribute.
- No interface for `<animate>`, which is not drawn, and none for the filters. No
  `preserveAspectRatio`, `getSubStringLength`, `isPointInFill`.

## A text that a script makes longer bit by bit is copied each time

- **What:** `s += "a"` copies `s`. A million of them take 21 s, and other engines take
  milliseconds: they remember the two parts and put them together when somebody reads it.
- **Where:** `boa_string`, which is not one of the crates we have a copy of (ADR 070). Doing
  it there needs new `unsafe`, and ADR 070 allows none.
- **Until then:** programs that put a page's markup together do a few hundred, of short
  texts, and do not notice.
- **When:** when its makers have it, or when a page is found that is slow for it.

## What waits for a page that is busy (ADR 076)

- The keyboard and dragging a scrollbar scroll only once the page answers. The wheel does not
  wait.
- A page with a frame in sight, or in a frame itself, is not scrolled ahead.
- An `onwheel` attribute that was in the markup is not seen as a listener that may want the
  wheel, so such a page is scrolled ahead, and goes back if it answered for it.

## What picking files does not do yet (ADR 077)

- Pasting a picture.
- `webkitdirectory`: a whole folder. The field takes files as any other.
- Small pictures of the photos in the list, and sorting it by date.
- `capture`: no camera is asked, the reader picks a file.

## `using` gives nothing back

- **Found in:** the script engine (`third_party/boa_engine`), while running test262
- **Belongs to:** phase 15 (what scripts need)
- **What:** `using x = …` and `await using x = …` name a value the way `let` does, but
  `Symbol.dispose` is never called when the block is left. In a function they ended the
  engine with a panic, which is repaired.
- **Why deferred:** no page seen so far ships it without taking it apart first, and it would
  be a feature in the copies of Boa, which ADR 070 leaves to Boa's makers.

## What programs that use the browser cannot do yet (ADR 078)

- What is in the frames of a page is not read. It is in pictures, and can be pressed by its
  place.
- No list of who is connected and of what they may do, with a way to take back one of them.
  Turning the switch off takes back everything.
- Picking files, dialogs and the clipboard are not to be had, by design. Back and forward are not
  there because nobody has missed them: a program can go to an address.
- The other direction: the browser as a client of servers that others run (build-spec §7.2).
- `programs.log` has no page of its own. It is a text file in the profile.

## Patterns with the `v` flag refuse two different signs next to each other in a set

- **Found in:** the pattern crate the script engine uses (`regress` 0.12.0), while reading
  about 90,000 published script files and comparing with another engine
- **Belongs to:** unassigned
- **What:** in a set of a pattern with the `v` flag, only a doubled sign (`::`, `;;`) is
  kept back. `regress` refuses any two such signs in a row, so `/[:;]/v` is a syntax error
  and the whole file does not run. Three of the 90,000 files have one.
- **Why deferred:** `regress` is not one of the crates that ADR 070 keeps a copy of, and
  0.12.0 is the newest that Boa 0.22.0 takes.

## A page that builds itself again in the browser keeps its process busy for long

- **Found in:** the script engine (`third_party/boa_engine`), with the category page of a
  complete shop: 25 products, 2,700 elements, about 350 million instructions
- **Belongs to:** phase 15 (what scripts need)
- **What:** the page is there and can be scrolled, and its programs then work for about
  17 seconds on a 2 GHz server in a release build. The time is the programs' own: they build
  each product nine times, and nothing in the engine stands out. Calls are about a quarter,
  the collector and asking for memory about a third, reading properties about a tenth.
- **What would help:** functions that have no `prototype` object until somebody asks for it,
  bindings of small environments without a list of their own, frames that borrow what they
  copy now, and in the end code that is made for the machine, which is another engine.
- **Why deferred:** each of the first three is a few percent.

## What texts edited in place do not do yet

- **Found in:** `px_script::dom::write` and `px_page::write` (ADR 089)
- **Belongs to:** phase 9b (what is typed) and daily driver, step 15
- **What:**
  - What an input method is composing is not shown in the text. It arrives when it is done, and
    the page hears no composition events.
  - Copying takes plain text and pasting puts in plain text. Formatting is lost both ways.
  - `execCommand` says no to lists, links, colors, sizes and alignment, and `designMode` does
    nothing.
  - What the reader chooses outside a text that is edited is not told to the page
    (`selectionchange`, `getSelection`).
  - `Range.getClientRects` goes by whole elements and not by the letters in it.
- **Why deferred:** the first needs input methods on Linux, which have a decision of their own
  to come (ADR 044). The editors that were tried do the rest themselves.

## What dragging does not do yet

- **Found in:** `px_page::carry`, `px_display` (ADR 091)
- **Belongs to:** daily driver, step 15
- **What:**
  - Selected text, links and pictures cannot be dragged, and nothing leaves its page.
  - A page or a box does not scroll when something is held at its edge.
  - On Windows a page hears of files when they are let go of, and not while they are over it.
    That takes an `IDropTarget`.
- **Why deferred:** boards, lists and boxes for files work without it.

## What text that runs down the page does not do yet (px-layout `sideways`)

- **Found in:** phase 19, `crates/px-layout/src/sideways.rs`
- **Belongs to:** phase 19
- **What:** an element with `writing-mode: vertical-rl` or `vertical-lr` is laid out as if it
  were read across and turned by a quarter, with all that is in it. One with Chinese,
  Japanese or Korean in it, or with an element that has a `width` or a `height`, stays as it is
  read across, since a turn would make more wrong than right: those letters stand upright
  (`text-orientation` is not read), and such a length is along the page. In one that is turned
  pictures lie on their side, and the margins, padding and borders of an element inside are
  along the wrong axis. `writing-mode` on `<html>` or `<body>` is not read.
- **Why deferred:** labels on the side of a page, which is what shops use it for, are text.
  The rest needs every reader of a physical property in layout to ask which way is along.

## Of `::first-line` nothing is drawn

- **Found in:** phase 19, `crates/px-css/src/generated.rs`
- **Belongs to:** phase 19
- **What:** `::first-letter` is an element that layout takes the letter for, but which text is
  on the first line is not known before it is laid out, so `::first-line` changes nothing. A
  first letter whose text begins with a `::before` is not styled either, and small capitals
  are always capitals of a smaller size, never those that a font has.
- **Why deferred:** hardly any page says something of it that would be missed.

## A legend in a `<fieldset>` that is a flex or a grid container

- **Found in:** phase 19, `crates/px-layout/src/block.rs`
- **Belongs to:** phase 19
- **What:** it is laid out as one of the items, not on the border.
- **Why deferred:** the container's algorithm would have to leave one child out.

## What a page on paper does not have yet (ADR 094)

- Nothing is sent to a printer. On Windows that would be GDI in `px-display`, from the same
  sheets; on Linux it waits for a decision about D-Bus or CUPS.
- What frames show is not on it, and neither are pictures that wait until they are scrolled to
  and were not.
- Pictures that are kept small because they are far away (ADR 096) are on it as they are kept.
- What is `fixed` is on the first sheet only, and the head of a table is not said again on the
  next. Lines may stay alone at the end of a sheet (`orphans`, `widows`).
- `@page :first`, pages with names and boxes in the margins are left out.
- Effects on what is behind something (`backdrop-filter`, blends with the page) are not drawn.
- The paper is Letter unless the page says otherwise; there is no choice for it.
- A script that listens to `matchMedia('print')` hears nothing; `beforeprint` is said.

## A long text that is put together a letter at a time takes too long

- **Found in:** daily driver, step 13, by a table of small loops in the script engine
- **Belongs to:** daily driver, step 13
- **What:** `text += letter` copies all of the text each time. 100,000 letters take a quarter of
  a second, and a million 23 seconds. Other engines keep the parts and put them together when
  the text is read, or leave room at its end.
- **Why deferred:** texts are made in `boa_string`, which is not among the four crates that we
  have a copy of (ADR 070), and what would mend it is `unsafe` there. Few pages make a text
  that long in this way.

## What a screen reader is not told yet (ADR 100, ADR 101)

- On Windows there is no text pattern, so nothing is read by the letter, the word or the line,
  and the caret in a field is not told of, though the window knows it now. Lists have no
  selection pattern.
- Tables are rows and cells, with no grid, on both. What is in a frame comes after the page and
  not at the frame.
- On Linux it is not told where each letter of a text is, no program can move the caret, and
  `Cache` answers that there is nothing, so that everything is asked for by itself.
- Orca has not been tried. The library that it goes by reads and uses a page.
- The options of a `<select>` are told of and can be taken, and have no place, also while the menu
  is open.
- A slider that a page made itself (`role=slider`) can be read and not set.
- Narrator, NVDA and voice access themselves were not tried. A test uses the window by UI
  Automation as they do.

## What the keyboard does not do yet

- **Found in:** daily driver, step 18, with a German and a Russian keyboard in the window on Linux.
- IBus and Fcitx have not been tried, only one that a test makes. An input method is not told what
  is around the caret, and a page hears nothing of a key that one has taken (`Process` elsewhere).
- On Linux the Compose key does nothing without an input method, and of three layouts or more only the first two are known:
  the table that a server gives to programs without XKB has no more.
- A page hears nothing of Shift, Control, Alt or the Windows key by themselves, nor of an accent
  that waits for its letter (`key` is `Dead` elsewhere), nor of Insert, Pause and the menu key.
  `getModifierState` knows only the four that are said with each key.
- `key` is what a key types, and `code` where it is, on both systems. For what a program types by
  the MCP switch there is only the first.

## What floats do not do yet

- `shape-outside`: lines keep away from the box of a float, and not from the shape in it.
- Boxes that contain their own floats, one in another and each beside a float whose width is a
  percentage, are laid out again for each of the others, because how much room is left cannot be
  foreseen. After `beside::entries` boxes nothing is laid out again for that, so below a dozen or
  so of such levels a box may keep the width it would have without the float.
- A box that contains its floats and is wider than the room beside one, by a stated width, goes
  below it as it should. One with `min-width` alone does so only by what it comes to.
