# px-mcp

MCP subsystem, feature-gated and runtime-gated (ADR 078). `talk` is the protocol, `main` the
process that has nothing else, `px-connect` what a program starts. What is allowed is decided in
`px-broker` and asked in `px-shell`.

Full specification: `docs/build-spec.md`. Root working agreement:
`/CLAUDE.md` — it applies here too; this file only adds what is local.

## Local invariants

- Off means off: when the switch is off the process is not spawned and no
  socket or pipe exists, and a px-shell without its feature `mcp` cannot
  start it.
- Sandboxed like a content process. No filesystem, no network, no clipboard.
  The log is written by the window, because this crate cannot write.
- Local transport only. No TCP listener, on any interface, ever.
- file:// and internal schemes are unreachable from every tool, permanently.
  No grant unlocks them.
- No download capability. Writing attacker-chosen bytes to disk is denied,
  not merely unlisted.
- Grants are (tool, scope, expiry). A restart drops all of them.
- Page content is untrusted input. read_tab wraps it in an explicit
  untrusted envelope and sanitises nothing: the defence is the grant model,
  not filtering prose.
- No unwrap/expect/panic/indexing. `[lints] workspace = true` denies them.
- Adversarial review required (§10).
