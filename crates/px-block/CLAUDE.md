# px-block

Content blocking and tracker mitigations. Implemented in phase 19.

Full specification: `docs/build-spec.md`. Root working agreement:
`/CLAUDE.md` — it applies here too; this file only adds what is local.

## Local invariants

- Declarative rules only. No remote rule fetch without consent (invariant 4).
- `lists/known.txt` is ours: every rule is `$third-party`, no line is copied from another
  list, and an address that also carries what a reader came for does not go on it (ADR
  058). `px_net::secure` asks `known::Known` about every request.
- `lists/disguised.txt` has trackers under a site's own name, known by the form of what they
  ask. `standin.rs` has what a page gets in place of a tracker's script that it waits for: it
  sends nothing and keeps nothing.
- CNAME-cloaking detection, query-parameter stripping on navigation, and
  bounce-tracking mitigation live here.
