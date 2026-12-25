# Phase 17, Windows: what is verified and what is not

ADR 048 describes the profile. It was written on Linux. What was and was not
checked:

## Checked (Linux container)

- `cargo check` and `cargo clippy -D warnings --all-targets` for
  `x86_64-pc-windows-gnu`: the code, including the Windows-only tests,
  type-checks against `windows-sys` 0.61.2. Nothing was linked or run.
- The Linux build, tests and gates are unchanged.

## Not checked: must be seen green or red in Windows CI

Run `cargo test -p px-sandbox` with `PX_REQUIRE_SANDBOX=1` on Windows. The
tests that check the profile (`sandbox_policy_windows_*`,
`sandbox_memory_cap_windows_*`) panic rather than skip if the profile cannot be
applied. Each item below is a guess to confirm; the first failure will almost
certainly be one of them.

1. **`CreateRestrictedToken` result has `TOKEN_ADJUST_DEFAULT`.** The Low label
   is set on the restricted token with `SetTokenInformation`. The source token is
   opened with `TOKEN_ADJUST_DEFAULT` added, but the documentation does not say
   the derived handle inherits that right. If `lower_integrity` fails with
   access denied, duplicate with `DuplicateTokenEx` and an explicit mask.
2. **`DISABLE_MAX_PRIVILEGE` removes rather than disables.** The test
   `..._holds_at_most_one_privilege` reads the child's privilege count. If the
   token lists them disabled, a process can re-enable them; the fix is
   `PrivilegesToDelete`. The spawn path does not itself verify this.
3. **A Low-integrity, restricted-token child can start.** It must read its
   executable and the loader's DLLs and use the inherited pipes. Low integrity
   restricts writes, not reads, so this is expected; `cmd.exe` is the stand-in.
4. **`PROC_THREAD_ATTRIBUTE_JOB_LIST` with `ACTIVE_PROCESS` = 1.** The child is
   the job's one process. Expected fine; a job that already counts a second
   process (a runner that nests jobs) is not.
5. **Every mitigation bit is honoured on the CI image**, notably
   `WIN32K_SYSTEM_CALL_DISABLE`, fonts disabled and `IMAGE_LOAD_NO_LOW_LABEL`.
   The constants are typed by hand from `winbase.h` (a unit test pins the bit
   positions, not their meaning). An unknown bit fails `CreateProcess`, so a
   wrong constant shows as a spawn failure, not as silence. A child that starts
   and then dies in the loader because of Win32k lockdown would show as the
   readback tests failing (`OpenProcessToken` on an exited process) or as
   `px-content` failing to answer.
6. **Child-process policy attribute** needs Windows 10 1709+; older fails closed.
7. **Mitigation policies are not read back** (cannot be from outside), so no
   test proves they are in force. A process-internal probe calling
   `GetProcessMitigationPolicy` would, under the same "the child's report is
   not evidence" caveat as the Linux `verify_stage_two`.
8. **The commit limit's figure.** 1 GiB commit was not measured on Windows for
   the content or GPU process.
9. **`JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION`** is untested against the
   crash tests; a crash should still be a crash to the broker.

## Not built

- A profile for the AppContainer. Reading and the network are taken away by a token with a
  restricting SID in a container without one, and a second stage, since ADR 122 (2026-12-25),
  which run in CI with an escape suite.
- The runaway-tab test (`sandbox_memory_*`) is Linux-only.
- Prohibit-dynamic-code and control-flow-guard mitigations.
- GPU profile (`verify_gpu_profile` still refuses on Windows).

## Found by CI (2026-11-06)

First real Windows run of this profile, bisected on a hosted runner:

- **The content process died at load with `0xC0000142`**
  (`STATUS_DLL_INIT_FAILED`) under the full profile, so every test that talks to
  a sandboxed `px-content` on Windows failed with `Closed` / `PeerClosed` and
  nothing the profile's readback tests asserted noticed (they inspect a dead
  child exactly as they inspect a live one). Cause: `CREATE_NO_WINDOW` gives the
  child a hidden console, served by a console-host *child process*, which
  `PROCESS_CREATION_CHILD_PROCESS_RESTRICTED` refuses. The attribute alone
  reproduced it for `px-content` and a trivial Rust binary; the job limits, the
  empty environment, the maximum-privilege strip, low integrity and the mitigation
  word each started fine on their own. Fix: `DETACHED_PROCESS`. New test:
  `sandbox_policy_windows_the_child_survives_its_own_start`.
- Item 3 above is therefore partly answered: a Low-integrity restricted-token child
  does start, with mitigations, once it has no console.
- The Windows `FLOOR` includes `LowIntegrity` (ADR 048); `ladder_edges.rs` had not
  been told and failed only on Windows.
- The gate's `escape-attempts` item has a Windows equivalent
  (`sandbox_escape_windows*`); it is weaker than Linux's and says so.
