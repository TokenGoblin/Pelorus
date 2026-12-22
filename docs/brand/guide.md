# Brand guide

*Draft 1. The name is provisional (ADR 000); everything here is written so a
rename changes strings and not meaning. Nothing in this guide is for public use
before Phase 20 (invariant 10).*

## The idea

**Safety you can check, not safety you are asked to believe.**

Most security products ask for trust and answer with adjectives. This one is
built so the claims are structural: the network is used for pages and patches
and nothing else, state is partitioned by construction, and a control that
cannot be applied stops the browser instead of being skipped. The brand's job is
to say that plainly and then get out of the way.

The name carries the same argument. A pelorus is a sighting compass with no
magnet: it reads bearings relative to your own vessel, not to an outside
reference. Your browser should work the same way. It takes its bearings from
you.

The logo is that object: a bearing ring, a sight line, a vessel heading arrow,
and deliberately no needle (`packaging/logo/pelorus.svg`).

## What it should feel like

Calm, steady, unhurried. The feeling of a well-kept instrument, not of an alarm.
Safety is conveyed by what the product leaves out (no feed, no promos, no
nags: invariant 5) more than by shields and padlocks.

## Voice

- **Plain.** Short sentences, concrete nouns. "No telemetry is compiled in", not
  "industry-leading privacy".
- **Specific.** Name the mechanism. "Each site gets its own cookies, cache and
  connections" beats "advanced tracking protection".
- **Honest about limits.** The spec lists who it is *not* defending against
  (local admin, physical access, a state actor with a full zero-day chain).
  The brand says so too. Candour is the trust signal.
- **Straight.** "We want nothing that tricks a user into anything. Privacy is number 1"
  (the owner; invariant 11). A choice says what it costs beside what it gives, and no
  answer is dressed up.
- **Quiet.** No exclamation marks, no fear, no "hackers are after you".

### Words we do not use

"Unhackable", "100% secure", "military-grade", "bulletproof", "impenetrable",
"guaranteed safe", "completely anonymous". Each is false or unfalsifiable, and
an unfalsifiable security claim is the thing this project exists to avoid.

## Claims we may make, and what backs each one

A claim may appear in public copy only if its backing exists and its gate is
green. If the gate is red or the phase is not done, the claim is not made.

| Claim | Backed by |
|---|---|
| Pages run in a sandbox, and the browser will not start unsandboxed | Invariants 1, 8; Phase 2 gate |
| Sites cannot follow you from one site to another through cookies, cache or connections | Invariant 2; `px-net` partitioning tests |
| Nothing a site leaves is on your disk unless you turn that on | ADR 054; `px-store` and `px-shell` cookie tests |
| No telemetry, crash reporting or call-home | Invariant 4; no such endpoint is compiled in |
| The only non-page network call is a signed update check with no identifiers | Invariant 4 |
| No JIT in the script engine | Invariant 6 |
| Memory-safe application code over a small, audited unsafe core | `forbid(unsafe_code)` policy, `ci/unsafe-baseline.json` |
| Reproducible builds | Invariant 7, **with its stated caveat** (a pinned Python is a build input, ADR 023). Say "reproducible given the pinned build tools", not the unqualified form |
| Silent by default | Invariant 5 |

Never: any claim about blocking ads or malware generally, "safe browsing", or
anything that implies the product protects against a threat outside
`docs/adr/001-threat-model.md`.

## Taglines (candidates, none chosen)

1. **Your bearings, not theirs.** (leans on the name)
2. **A browser that stays in its lane.** (sandbox, partitioning)
3. **Quiet by design.** (invariant 5)
4. **Checkable safety.** (the central idea, most literal)

Recommendation: lead with 1 for the name and use 4 as the explanatory line.

## Colour

Navy for steadiness, teal for clarity and the secure state, amber used
sparingly because it means "look here", red only for refused or blocked.

The source of truth is `crates/px-brand/src/palette.rs`; a test there fails if a
change drops any pairing below WCAG 2.1 AA (4.5:1). Two sets, because one cannot
serve both backgrounds (the dark-mode teal is under 2:1 on white).

**On navy `#0B1226`**

| Role | Hex | Contrast |
|---|---|---|
| Text | `#E2E8F0` | 15.1 |
| Muted text | `#9FB0C8` | 8.4 |
| Teal: secure, fine | `#5EEAD4` | 12.6 |
| Blue: links | `#60A5FA` | 7.3 |
| Amber: look here, warning | `#FBBF24` | 11.1 |
| Red: refused, blocked | `#F87171` | 6.7 |

**On white `#FFFFFF` or surface `#F4F7FB`**

| Role | Hex | Contrast (white / surface) |
|---|---|---|
| Ink | `#0B1226` | 18.6 / 17.3 |
| Muted text | `#475569` | 7.6 / 7.1 |
| Teal | `#0F766E` | 5.5 / 5.1 |
| Blue | `#1D4ED8` | 6.7 / 6.2 |
| Amber | `#B45309` | 5.0 / 4.7 |
| Red | `#B91C1C` | 6.5 / 6.0 |

Rules:

- **Never use red for a secure state, or green or teal for a warning.** Teal
  means fine, amber means look, red means refused. Never use colour alone to
  carry that meaning: pair it with an icon or a word.
- The logo's gradients (`#14264A` to `#070D1F` face, `#5EEAD4` to `#2563EB`
  ring) are artwork, not UI tokens. They sit around the navy above and are not
  held to the text-contrast rule.
- Invariant 3 applies: browser chrome does not change for brand reasons. This
  palette governs the logo, installer, site and documents; any change to the
  shipped UI needs the ADR invariant 3 requires.

## Logo use

- Use `packaging/logo/pelorus.svg` as is. Do not rotate the sight line, add a
  needle, add a shield or padlock, or put text inside the ring.
- Clear space: at least one quarter of the diameter on every side.
- Minimum size: 24 px. Below that the ticks are noise; use the plain ring and
  arrow (to be drawn when a favicon is needed).
- On light backgrounds the navy face is the contrast; do not remove it.

## Where the brand string may appear

Only in `px-brand`, `docs/`, `packaging/`, the README and the workspace
`Cargo.toml` (invariant: `tests/brand/gate-brand-leak.sh`). The logo contains no
text for this reason. A wordmark, when one exists, is a `packaging/` asset.

## Open decisions

- **The name is not cleared** (no trademark search, domain or organisation yet;
  ADR 000). Do no public brand work, and register nothing, until it is.
- **Wordmark and typeface** are not chosen. Prefer a free, self-hosted face so
  the installer and site fetch nothing from third parties (invariant 4's spirit).
- **A small-size mark** for favicons and the taskbar.
- **Whether to name the threat model publicly**, as a trust signal, and what to
  say in it. Recommended: yes, near-verbatim from ADR 001.
