# px-script

Boa host, event loop, task and microtask queues. Implemented in phase 10.

Full specification: `docs/build-spec.md`. Root working agreement:
`/CLAUDE.md` — it applies here too; this file only adds what is local.

## Local invariants

- Interpreter only. No JIT, ever, without reopening invariant 6 by ADR.
- Timers are coarsened to 100us with jitter (Spectre mitigation).
- `src/dom/{host,boa}.rs` are generated from `crates/px-bindings/idl/`. Never edit them:
  change the IDL or the generator (`docs/phase-11-bindings.md`).
- The host knows no layout, no window and no network: those are `Outside` and `Ask`.
- boa_gc is a tracing GC and contains real unsafe. Safety ends there (§4).
