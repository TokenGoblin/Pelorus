# px-block

Content blocking and tracker mitigations. Implemented in phase 19.

Full specification: `docs/build-spec.md`. Root working agreement:
`/CLAUDE.md` — it applies here too; this file only adds what is local.

## Local invariants

- Declarative rules only. No remote rule fetch without consent (invariant 4).
- `lists/known.txt` is ours: every rule is `$third-party`, no line is copied from another
  list, and an address that also carries what a reader came for does not go on it (ADR
  058). `px_net::secure` asks `known::Known` about every request.
- CNAME-cloaking detection, query-parameter stripping on navigation, and
  bounce-tracking mitigation live here.
