# Sparsh v1: final blockers

Every critical and high-priority problem from the release-candidate report, with where it was fixed and how it is checked. Evidence for each row is in [SPARSH_V1_FINAL_STABILITY_REPORT.md](SPARSH_V1_FINAL_STABILITY_REPORT.md).

| ID | Severity | Problem | State | Fix | Regression check |
|----|----------|---------|-------|-----|------------------|
| A | Critical | Commands after `reload`, `source`, `theme` or a failed `exec` in one list were dropped; `echo a; exit` and `echo a; exec ...` lost the output of `a` | **Fixed** | `execute_plan_resumable` stops at the request and hands back the rest of the list; `ShellSession::run_plan_list` applies the request and resumes with its status. Earlier builtin output is flushed before `exit`/`exec` | `tests/command_lists.rs` (12) |
| B | Critical | A configuration that hangs or crashes while loading blocked the shell, with no deadline | **Fixed** (compile and start-up); startup hook and native code in a running shell stay out of scope, see limits | `--config-worker` process with deadline and group kill; start-up watchdog that re-execs `sparsh` (max 2); failed-load markers keyed by input fingerprint | `tests/config_watchdog.rs` (8), `config_worker` unit tests (4), `watchdog` unit tests (2), `ssh_recovery.py` |
| C | High | Rollback semantics across restarts not visible; no report of source drift or pin | **Fixed** | Pin is the active generation (starts do not recompile); `config status` reports pinned, source drift, usability, needs-repair; `config doctor` reports recorded load failures | `tests/rollback.rs` (8), `ssh_recovery.py` |
| D | High | Assigning to a captured local inside a closure silently changed a private copy | **Fixed** | Resolver rejects it (`cannot assign to 'x' inside a closure`); module-level `var mut` is documented shared state | spar `tests/closure_capture.rs` (8), `tests/callable_params.rs` (9) |
| E | High | `prompt ...` worked only at a terminal | **Fixed** for queries and diagnostics; terminal-only operations fail explicitly | `run_noninteractive` in `prompt_cmd.rs`, wired into `-c` and `--remote-command` | `tests/prompt_noninteractive.rs` (7), `tests/tty/prompt_noninteractive.py` (11), `ssh_recovery.py` |
| F | High | Compiled-cache validity depended on the executable's length and mtime | **Fixed** | `build.rs` content hash of the Spar family becomes `RUNTIME_ID` in every artifact envelope; the executable is no longer an input | `tests/rollback.rs`, `compiled_config` unit tests |
| G | High | Baseline failures accepted without classification | **Classified; release-relevant ones fixed** | See the table below | spar full suite, `formatter_semantics`, `smoke.py` |
| H | High | Login and SSH recovery had to be re-verified after the above | **Verified** | extended `tests/tty/ssh_recovery.py` | ssh suite |

## Baseline failure classification (G)

| Failure | Count | Root cause | Introduced | Subsystem | Deterministic | Affects v1 | Verdict |
|---------|-------|-----------|------------|-----------|---------------|------------|---------|
| `spar fmt` rewrote `printf '%s\n'` to `printf %sn` (`formatter_semantics` 4 tests, `formatter::tests::mixed_shell_pipeline_formatting_preserves_explicit_bridges`) | 5 | The formatter printed a quoted literal containing a backslash bare, and the next read treated the backslash as an escape. Genuine data-corrupting bug (`spar fmt`, spar-ls format-on-save) | shell word printing, before this work | spar formatter | yes | yes: reformatting a config changed commands | **Fixed** (spar `3fc8c8f`), regression test added |
| `loader::tests::expand_imports_selective_transitively_pulls_spread_target` | 1 | Test expected a "not exported" error from the removed section-spread syntax; transitive private dependencies are now spliced in (verified end to end with `spar emit`) | struct unification rehab | spar loader | yes | no | **Test rewritten to assert the current behaviour** (spar `5a756d9`) |
| 11 `typechecker_tests::spread_*` / `bound_type_*` | 11 | Written for removed struct type bindings (`struct A: B { .. }`), which the parser now rejects | struct unification rehab | spar typechecker tests | yes | no | **Ignored with the reason in the attribute**, not deleted; to be rewritten for constructor syntax |
| `smoke.py`: 6 theme-reload checks | 6 | Test rewrote the legacy `.sparsh/src/.generated/theme.generated.spar`; the live file is `.sparsh/.compiled/theme.generated.spar` and the legacy one is migrated once | theme store move | tests/tty | yes | no (product behaviour is as designed) | **Test now targets the live file** |
| `smoke.py`: `esc closes the menu and keeps the buffer` | 1 | Esc in the completion menu accepts the selected candidate; Ctrl-C cancels cleanly | before Phase 6 (same on `sparsh.pre-v1rc`) | sparsh-ui menu | yes | minor UX | **Open, deferred, on the manual checklist**: reedline's own Esc handler only deactivates the menu, so the cause is not in Sparsh's code that I could find. Suspected artifact of the PTY harness (a cursor-position reply arriving right behind the lone ESC byte and being read as one key); unconfirmed, so check Esc in a real terminal during the trial |
| `smoke.py`: `valid rewrite recovers`, `bad rewrite keeps last valid theme` | 2 | Same stale path as the theme-reload checks | | | | | fixed with them |
| spar-docs `npm test`: 5 | 5 | missing builtin pages (completions, ll, ls, srepl, stealth, theme, z, completion), raw `<str, str>` in a table cell, stale hard-coded totals, 100 unclaimed Spar standard-library surfaces | docs corpus drift | spar-docs | yes | docs only | Pages written, raw token fixed, `__shell` excluded from the audit per CLAUDE.md. **Four tests remain red** because 100 Spar stdlib/Rust-API surfaces are undocumented and the hard-coded 978 totals are stale; not Sparsh-specific, deferred |
| `engine::tests::native_redirections_support_generic_fds_order_and_both_streams` | 1 (flaky) | Passed 9 of 10 full-suite runs; failed once when the machine was loaded (in-process fd redirection racing other tests) | | spar engine tests | no | no | Recorded; not fixed |

## Honest limits (kept, not hidden)

* Native ABI code is not sandboxed. Compiling is contained by the worker; restoring a stored generation, prompt callbacks and anything a package does after load run in the shell process.
* The startup hook has no deadline (it runs the user's own commands); Ctrl-C plus the boot guard recovers.
* When the watchdog restarts the shell, processes the stuck configuration started in the shell's own process group are not killed.
* `prompt` under `-c` must be the whole command line; shell pipes and redirection of `prompt` output are refused explicitly.
* `f(a)(b)` call chaining is still not in the Spar grammar; untyped `Record` fields still need `.asStr()` / `.asInt()` / `.asBool()`.
* No real `chsh`, no real full-disk test (write failures are injected).
