# 030 — Trust anchors on Windows: ask the platform, do not enumerate it

*Status: **accepted**, 2026-12-25, in the shape of "What was built" below, which is
none of A, B and C.*

*Amends ADR 012's implementation, not its decision.*

## Context

ADR 012 decided that **the platform store is the source of trust** and the
bundled Mozilla store is a floor for when it cannot be read. That decision is
right and this ADR does not reopen it. The implementation does not achieve it.

`crates/px-sandbox/src/roots.rs` reads the Windows `ROOT` store with
`CertOpenSystemStoreW` and `CertEnumCertificatesInStore`, and hands the DER blobs
to rustls as its anchor set. **Enumerating the store is not the same as asking the
platform**, because Windows populates that store *lazily*. The Microsoft Trusted
Root Program is not all present on disk; the OS fetches a root the first time a
chain needs one, and schannel is what triggers the fetch. Enumeration sees a
snapshot of whatever this machine has needed before.

## The reproduction

Found in Phase 6 by pointing `px-fetch` at sixteen major sites. Two independent
instances, `lite.cnn.com` and `www.intel.com`. The second was reproduced
deliberately:

```
roots in Cert:\LocalMachine\Root      46
px-fetch https://www.intel.com        UnknownIssuer
curl     https://www.intel.com        301, ssl_verify_result=0
roots in Cert:\LocalMachine\Root      47
newly installed                       CN=Sectigo Public Server Authentication
                                      Root E46, O=Sectigo Limited, C=GB
px-fetch https://www.intel.com        TLS handshake completes
```

intel.com's chain is `*.intel.com` ← `Sectigo Public Server Authentication CA OV
E36`. The root that arrived is that intermediate's. Nothing was rebuilt between
the failing and the succeeding run, and `curl` — which goes through schannel — is
what installed it.

`root_store()` reported `Platform` with 46 anchors, all 46 accepted by rustls,
none rejected. **The store was not broken; it was incomplete, and nothing
distinguishes those two from inside.** `ImplausiblyFew` will not catch this: 46 is
above the threshold and a machine can be one root short of any site.

## What this costs

A trust decision that depends on the machine's browsing history rather than on
policy. A fresh install rejects sites a browser accepts, the set varies per
machine, and the failure presents as a site problem rather than a client one.

Phase 23's gate is "compat suite green on all forty sites; thirty consecutive days
of self-hosted use with no fallback". This makes that suite flaky in a way that
looks like the sites, on a schedule nobody controls.

## The options

### A. Ask Windows to build and verify the chain

Implement `rustls::client::danger::ServerCertVerifier` delegating to
`CertGetCertificateChain` and `CertVerifyCertificateChainPolicy`
(`CERT_CHAIN_POLICY_SSL`), with the intermediates the server sent supplied as an
extra store and the server name in `SSL_EXTRA_CERT_CHAIN_POLICY_PARA`.

- **Achieves ADR 012 exactly**: the platform decides, an administrator's distrust
  decisions are honoured, and root auto-update comes for free. Revocation checking
  becomes available later as a flag rather than a rewrite.
- **Lives where ADR 008 put it.** `roots.rs`'s own module doc says it exists
  "precisely so that `CertOpenSystemStoreW` does not become a second crate with an
  `unsafe` exception", and this is the same API family in the same crate.
- **Costs** roughly 250 lines of `unsafe` Win32 with a `// SAFETY:` comment per
  block, plus a verifier impl in `px-net`. Linux keeps reading `/etc/ssl/certs`,
  which has no lazy-population problem, so this is a Windows-only path and the two
  platforms stop sharing an implementation.
- **The risk is the point.** `rustls::client::danger` is named that because the
  trait is how verification gets switched off by accident. A wrong
  `verify_tls12_signature` or a `TrustStatus` check that looks at the wrong bit is
  a silent TLS bypass, which is the worst defect this project could ship. It wants
  the adversarial review the sandbox got, and a test that proves a bad certificate
  is still rejected — not only that a good one is accepted.

### B. Take a dependency on `rustls-platform-verifier`

The crate that exists for exactly this, maintained alongside rustls, doing A on
every platform.

- **Costs** an ADR of its own under the no-new-dependency rule, plus crates and
  `cargo-vet` exemptions against a budget Phase 5 already moved from 1 to 77.
- **Buys** code reviewed by more people than will ever read ours, and Linux and
  macOS handled at the same time.
- Worth weighing honestly against A rather than dismissed: the argument for writing
  it ourselves is weaker here than anywhere else in this project, because the
  failure mode is silent and the crate's whole purpose is this bug.

### C. Use the bundled Mozilla floor as the source on Windows

- **Three lines**, deterministic, and no `unsafe`.
- **Gives up ADR 012's central property**: an administrator who removes a root, or
  an enterprise that adds an MDM one, is ignored. That is the thing ADR 012 chose
  the platform store *for*.
- Listed because it is the honest cheap option, not because it is recommended.

## Recommendation

**A, with B as the serious alternative**, and C only if neither is affordable.

A keeps every property ADR 012 argued for and adds nothing to the dependency
budget. B is the same behaviour with the review burden moved to people who have
already done it. The case against A is not that it is hard but that it is the one
piece of code in this project where being clever and being wrong look identical
from the outside.

Whichever is chosen, two things are not negotiable:

1. **A negative test.** An expired certificate, a name mismatch and an untrusted
   root must each be *rejected*, asserted in CI on Windows. Verification code that
   has only ever been seen to accept has not been tested.
2. **Do not union the platform store with the bundled one.** `tls.rs` explains at
   length why those are never merged and this finding does not touch that
   reasoning.

## What was built

**D. Ask Windows to build the chain, throw away what it says, and read the store again.**

A was going to replace the verifier. What is wrong is not the verifier but the list it goes
by, so the list is what is repaired:

1. rustls verifies with the roots that the store has, as before. Its verifier is wrapped
   (`px_net::tls::Shows`), and the wrapper changes one answer: "unknown issuer" carries the
   certificates that the server showed. It cannot say yes to anything.
2. The process that reads TLS (ADR 064) passes those on (`net::Why::Unknown`). The window
   gives them to `px_sandbox::roots::ask`, which has `CertGetCertificateChain` build a chain.
   When that needs a root of Microsoft's list that is not on this computer, Windows gets it,
   checks it against the list that Microsoft signed and puts it into the store. The answer of
   the call is not looked at.
3. The store is read again. If it is not what was last said to the other process, it is said
   whole once more, and the connection is made once more, verified by rustls from the start.

So nothing that a server showed is ever trusted because it showed it, there is no second
verifier to get wrong, and a mistake in the new code can only refuse a site. The platform still
decides, as ADR 012 wants: a root that an administrator took out is not brought back unless
Windows itself would do so.

**What Windows is allowed to do for it.** `CERT_CHAIN_DISABLE_AIA`: the addresses that a
certificate names are not fetched, since that would tell its issuer which site is visited.
Nothing is asked about revocation, for the same reason. What is left is the root itself, from
Microsoft, once per root and computer. Microsoft learns that some program needed that root, as
from every program on Windows, and not for which site. Whoever has switched the update of
roots off by policy has switched it off here.

**What else is read of the store.** Windows has roots in it that it does not trust for sites:
for programs, for the time, or not for certificates made after a day. That is said beside
the certificate and not in it, and `platform_roots` did not look. It does now
(`roots/usage.rs`), and at the store `Disallowed` too. A root that is not to vouch for *new*
certificates is kept until 398 days after that day, when none of the older ones can be good
any more; until then this browser is laxer than Windows, which looks at the day of each.

**On Linux** the same way is used for something smaller: when the bundle of the distribution
was renewed while the browser runs, it is read again.

**What it costs.** The window process gives bytes that a server chose to `crypt32`, which
parses them: ten certificates of 16 KiB at most, each chain once. Every program on Windows that
uses the system's TLS does. The process that reads TLS is shut in and could not have Windows
write to the store.

**Verified** by `sandbox_reader_a_computer_that_trusts_more_than_it_showed_is_asked` (the way
there and back, that a computer that knows no better changes nothing and is asked once), by
the tests in `tls.rs` that a wrong name and an unknown authority are refused, and on Windows by
the workflow `window`, which takes a root out of the store of the machine and sees it come
back. The machines it runs on forbid Windows to ask for roots, by the policy
`DisableRootAutoUpdate`. With that in place nothing came back, as said above, so the workflow
takes it off first.

## Not decided here

Whether Linux should move to the same shape. `/etc/ssl/certs` is a directory read
with no lazy population, so it has no version of this bug, and keeping one
platform on a simple file read is worth something.

## Verification

Wrong if the reproduction does not hold on a second machine — the experiment above
is one machine, and "Windows populates roots lazily" is documented behaviour but
the count going 46 → 47 with exactly the needed root is the only direct evidence
here.

Wrong if there is a way for `Shows` to answer `Ok` where the verifier in it does not.
