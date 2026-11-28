# Sparsh v1: final stability report (2026-10-12)

**Verdict: ready for manual acceptance testing (the supervised 2-3 day trial). Not declared stable.** Every critical and high-priority item in [SPARSH_V1_FINAL_BLOCKERS.md](SPARSH_V1_FINAL_BLOCKERS.md) is fixed and tested, with the limits listed in section 14. Nothing is pushed. WebAssembly was not touched.

## 1. Issues reproduced

Reproduced on the installed `sparsh.v1rc` before any change, then pinned by tests that failed first.

| # | Reproduction | Result before |
|---|--------------|---------------|
| A1 | `reload; echo after-reload`, `source v.spar; echo x`, `theme list; echo x`, `exec nosuch; echo x`, `exec nosuch \|\| echo fallback` | `x` / `fallback` never ran |
| A2 | `echo a; exit 3`, `echo a; exec /bin/echo b` | `a` never printed |
| A3 | `echo a; reload; echo b` with a broken source | `a` lost with the error |
| A4 | `false; echo $?`, `export X=1; echo $X`, `cd /usr && echo $PWD` (found while testing A) | `0`, empty, the old directory |
| B | config with `while true { }` in `configuration()` | shell never started; Ctrl-C, next start bypassed |
| C | `config status` after a rollback | said nothing about the pin or the edited source |
| D | `\|step\| { counter = counter + step; ... }` | compiled and ran; the change vanished |
| E | `sparsh -c 'prompt profile list'` | ``command not found: `prompt` `` |
| F | rebuilt binary with an identical Spar runtime, or a different one with equal size and mtime | the first lost every generation; the second would have been trusted |
| G | `printf '%s\n'` through `spar fmt` | `printf %sn` |

## 2. Root causes

* **A.** `SparshExecutor::should_stop()` ended the plan at any session-level request and the remaining steps were thrown away; builtin output buffered in `last_result` was replaced by the `Exit`/`Exec` result. Separately, a command line was expanded into one `ShellPlan` before its first command ran.
* **B.** Compiling runs user code in the shell's own thread; nothing could interrupt a stuck thread.
* **C.** The information existed (generations, inputs) but `config status` did not compare it.
* **D.** The resolver let a closure body assign to names from the enclosing function's scope; the closure only owns a copy.
* **E.** `prompt` was handled only inside the interactive editor loop.
* **F.** Validity used the executable's length and mtime as a stand-in for "same runtime".
* **G.** The formatter printed a quoted literal containing `\` as a bare word.

## 3. Changes

| Area | Change | Commit |
|------|--------|--------|
| Command lists | `execute_plan_resumable` returns the steps after a request; `run_plan_list` applies it and resumes with its status; output flushed before exit/exec; failed finishes set `$?` | sparsh `1f94a33`, `d0f995e` |
| Expansion in lists | `split_command_list` + `run_command_segments`: a list containing `$` is split at top-level `;` `&&` `\|\|` and planned segment by segment. Backticks, here-documents, `\|>`, unbalanced quotes fall back to the old single plan | `d0f995e` |
| Hang containment | `config_worker.rs`, `watchdog.rs`, failed-load markers in `recovery.rs` | `d8379e3`, `777268c` |
| Compatibility | `build.rs` content hash -> `RUNTIME_ID` in every envelope; executable no longer an input | `6207052` |
| Status | pin, source drift, usability, needs-repair rows; doctor row for recorded failures | `6207052` |
| Prompt | `run_noninteractive` for `-c` and `--remote-command` | `c5a640d` |
| Closures | `reject_captured_assignments` in the resolver | spar `81be899` |
| Formatter | `\` forces quoting | spar `3fc8c8f` |
| Tests retired | 11 typechecker cases `#[ignore]`d with the reason, loader test rewritten | spar `5a756d9` |

spar still has 96 older uncommitted files; only the hunks above were committed there (index-only commits). `tests/formatter_semantics.rs` in `3fc8c8f` also carries rustfmt-only line wraps that were uncommitted in that file.

## 4. Configuration worker and timeout architecture

```
sparsh start
  load_user_config
    safe / disabled / crashed-start bypass        (no user code)
    arm watchdog  (2 x T + 5 s, T = SPARSH_CONFIG_TIMEOUT_SECS, default 20)
    failed-load marker for these inputs?  -> skip, use retained generation / defaults
    restore active generation  (cache hit: ~6 ms, no user code)
    miss / reload:
      spawn `sparsh --config-worker [--explicit]`  (own process group)
        worker compiles, validates, publishes under the store lock, prints one status line
      wait <= T ; on timeout SIGKILL the group, reap, report
      published -> restore it (same path as a cache hit)
      exit 10 / 11 -> compile here once to show the normal error (the worker proved it terminates)
    watchdog expiry -> record marker, exec a fresh sparsh (same argv[0] and args), at most twice, then skip config
```

Deadlines are two numbers because they are different operations: a warm restore is milliseconds and has no deadline of its own beyond the watchdog; a cold compile of the real SDK config is 0.2 s in release builds, so 20 s is two orders of magnitude of headroom for a slow disk. `SPARSH_CONFIG_TIMEOUT_SECS` overrides it. A notice appears at 3 s. The startup hook is deliberately **not** under a deadline (it runs the user's commands); it is covered by Ctrl-C and the boot guard.

A child process cannot change its parent, so the worker never applies configuration to the shell. It only publishes a generation, which the shell then restores like any cache hit. `startup()` runs once, in the shell process, after loading, exactly as before; the worker never runs it, so `nitch` and friends cannot run twice. Worker count: one at a time, never retried.

Not claimed: this contains hangs and crashes during compilation, not malicious code, and not memory corruption in native code running in the shell process.

## 5. Command-list execution tests

`tests/command_lists.rs` (15) and `dispatch::list_tests` (5). Covered: successful and failed reload followed by commands, source of `.spar` and `.sh` files followed by builtin and external commands, failed source with `;` / `&&` / `||`, theme change and failed theme, failed exec with `||` and `;`, successful exec replacing the process (`before` printed, `never` not), `exit` stopping the list, several requests in one list, pipelines around a reload, rollback followed by a command, output kept before a failing reload, and `$?` / `$VAR` / `$PWD` seen by later commands. A failed `exec` continues with status 127 (documented); an editor-mode change must be last and says so.

## 6. Persistent rollback

`tests/rollback.rs` (8), `ssh_recovery.py`. A rollback is simply the active generation, and starts never recompile edited sources, so it persists across processes and reconnects, including while the newer source is broken. States are distinct and reported by `config status`: active and usable, pinned (a newer generation exists), source drift, needs repair (current inputs failed to load), disabled, safe. A pin ends only with a successful `reload`; a failed `reload` keeps it. Unavailable or damaged selected generations fall back to a retained generation or defaults.

Atomicity (existing, re-verified): six simultaneous cold starts leave one active, valid generation; concurrent reloads leave at most the retained set, all valid; publication failures injected after 0-5 writes keep the old manifest active. Artifacts are read whole into memory at start, so a running shell never needs a file that a later prune removes.

## 7. Closure capture semantics

Closures capture the enclosing function's variables by value when created. Assigning to a captured local, parameter or field inside the closure is a compile error (`cannot assign to 'counter' inside a closure ...`, with a hint). Variables declared inside the closure are ordinary locals and may shadow outer names. Module-level `var mut` is shared state, so a closure may assign to it. Positional parameter binding, arity and type checks, returned and nested closures are unchanged. Pinned in spar by `tests/closure_capture.rs` (8) and `tests/callable_params.rs` (9). Documented in `spar-docs` (callables and closures page). Not done: `f(a)(b)` chaining.

## 8. Non-interactive prompt

`sparsh -c 'prompt profile list|theme list|module list|status|doctor|module inspect ID'` and the same over ssh give JSON lines on stdout without escape codes, diagnostics on stderr, status 0 or the diagnostic's status, and accept `|> stages`. Refused explicitly with status 2: `preview`, `use`, `enable`, `disable` (they need a running shell), and `prompt` inside a list, with `|` or redirection. `config status` and `help prompt` already worked. Tests: `tests/prompt_noninteractive.rs` (7), `tests/tty/prompt_noninteractive.py` (11, against a copy of the real SDK config), `ssh_recovery.py`.

## 9. Compiled-cache compatibility

`RUNTIME_ID` = SHA-256 of the sources of `spar`, `scoc`, `spar-command`, `spar-process` and the native ABI crates plus `rustc -vV`, computed in `crates/sparsh-core/build.rs` and combined with the Bitcode version and a manual `COMPAT_EPOCH` into the compatibility field of every artifact. The executable is no longer an input and is never hashed: start-up reads a constant. Tested: same runtime in a copy of the binary at another path with another mtime keeps all three generations; a flipped compatibility field is reported as `written by a different Spar runtime build, so it is not decoded` and rollback to it is refused; corrupt, missing and damaged manifests and artifacts recompile or fall back; six concurrent cold starts converge. Consequence on this upgrade: the old generations were incompatible, so the first start compiled once (0.3 s) and the old generations were pruned.

## 10. Known test failures and impact

Classified individually in the blockers file. Summary after this work:

| Suite | Before | After |
|-------|--------|-------|
| spar | 17 failing | **0 failing**, 12 ignored (11 for the removed struct bindings, 1 pre-existing). One unrelated test, `engine::...native_redirections...`, failed once in about ten full runs under load and passed alone |
| `smoke.py` | 8 failing | **1**: Esc in the completion menu accepts the candidate (also on `sparsh.pre-v1rc`; suspected harness artifact; on the manual checklist) |
| spar-docs `npm test` | 5 failing | **4**: undocumented Spar standard-library and Rust-API surfaces (100) and stale hard-coded totals. Not Sparsh. 8 builtin pages written, `__shell` excluded from the audit |

## 11. Tests run, installed binaries

| Suite | Result |
|-------|--------|
| Sparsh workspace (`cargo test --workspace`) | **878 passed**, 0 failed, 3 ignored (was 827) |
| spar (`cargo test --no-fail-fast`) | **2072 passed**, 0 failed, 12 ignored |
| spar-ls | **302 passed** |
| SDK package tests (`SparLibs/sparsh/tests/*.spar`, `spar exec`) | 5 of 5 exit 0 |
| PTY against the **installed** binary | recovery 9/9, abbreviations 19/19, output 7/7, prompt non-interactive 11/11, completion 57/57, native prompt pass, isolated prompt pass, `smoke.py` 38/39 |
| SSH (private loopback sshd, unprivileged, disposable HOMEs) | **18/18**: broken, hanging and corrupt configs; remote `-c`; exit statuses; stdin script; interactive safe mode; `-sparsh` login shell with broken and with hanging config; nested start; `reload` lists; `prompt status` without a tty; rollback and `config disable` across reconnects; absolute-path execution and `/bin/sh` with `PATH=/nonexistent` |
| spar-docs | 20 of 24 |

Not run: real `chsh`, a real full disk (write failures are injected), the system sshd. The SSH tests never touched accounts or `sshd_config`.

## 12. Performance (release builds, disposable HOME, N=30, median / p95 ms)

| Scenario | pre-v1rc | v1rc | **final** |
|----------|---------:|-----:|----------:|
| start, minimal config, cache hit | 145.5 / 152.7 | 6.0 / 6.8 | **6.6 / 10.2** |
| start, real `~/.sparsh` config, cache hit | 156.3 / 160.7 | 19.1 / 24.6 | **19.9 / 23.7** |
| start, safe mode | n/a | n/a | **3.6 / 4.6** |
| start, no config (new user; scaffold has no `configuration()`, so nothing is cached) | 8.0 / 10.1 | 8.1 / 9.3 | 21.1 / 23.8 |
| `reload; true` | 294.4 / 303.6 | 19.3 / 24.2 | 30.7 / 36.6 |
| first start, real config, no generation (after an upgrade) | 353.1 / 363.7 | 212.6 / 221.8 | 239.3 / 242.0 |
| builtin text output (`alias`, `type`, `help`) | ~143 | ~4.9 | ~5.5 |
| `abbr \|> take`, `help abbr \|> to json` (value pipelines) | n/a | n/a | 14.2 / 5.5 |
| `config generations` / rollback and back | n/a | n/a | 6.2 / 7.0 |
| `prompt status` / `prompt profile list` (real config) under `-c` | n/a | n/a | 5.4 / 22.5 |
| start, hanging source already recorded (fallback, no wait) | n/a | n/a | 4.0 / 6.0 |
| interactive start to first prompt, real config (PTY, N=15) | n/a | 224.1 / 230.3 | **226.1 / 239.2** |
| SPA closures: 1M calls + 100k where/map pipeline (`spar exec`) | n/a | 294 / 300 | 291 / 300 |

Warm-start gains are preserved. The two costs of the worker are visible and expected: about +11 ms on an explicit `reload` and +13 ms on every start for a configuration that defines no `configuration()` function (it is recompiled each time, now through a worker). The cold start after an upgrade is +27 ms for the extra process; it happens once per Spar runtime change. Shell time is separated from cold compilation and worker start-up in the rows above; user startup commands and external programs are not in any row. The first-prompt figure is machine-dependent (211 ms was measured earlier the same day).

## 13. Installed binaries

| File | sha256 | Version |
|------|--------|---------|
| `~/.cargo/bin/sparsh` | `dec43a939ff0e1c747eeecc4927ae6015db061a41c4ad3925e5b9f4d30011a69` | sparsh 0.1.0, runtime id `cd09cea6d6d7` |
| `~/.cargo/bin/spar` | `e3a2d16c0b12892c3b7ac36335d6642acd1261f4439bcdc84c7a19764165b3a2` | spar 0.6.4 |
| `~/.cargo/bin/spar-ls` | `505bc2c67c20fa92efb5a67684e4c361435c958cca4d9d81209d6b6318e02105` | built against the same spar |

Each equals the tested `target/release` build (checked). Installed with copy-then-rename, so running shells keep their old inode and were not touched. Backups: `sparsh.v1rc` (`4ac91ed5e8600153d812563e68514f1ad3405ac7340d8a93873c7999f91469c0`), `spar.v1rc`, `spar-ls.v1rc`, and the earlier `*.pre-v1rc`. Restore with `mv ~/.cargo/bin/sparsh.v1rc ~/.cargo/bin/sparsh`. Config source, packages and the login shell setting were not changed; the real `~/.sparsh` was compiled once into generation 4.

## 14. Remaining limitations

1. Native ABI code is not sandboxed. A crash in a package while a stored generation is restored, or while a prompt callback runs, ends the shell (the next start skips configuration once).
2. The startup hook has no deadline.
3. When the watchdog restarts the shell, programs the stuck configuration had started in the shell's process group keep running.
4. After a Spar runtime change all older generations are unusable by design; a broken source plus an upgrade gives defaults (use `--safe` or fix the source).
5. `split_command_list` is a new scanner. Anything it does not model falls back to the previous single-plan behaviour (which still expands `$` before the list runs), so exotic lines keep the old `$?` semantics.
6. `prompt` under `-c` must be the whole line; no pipes or redirection of its output.
7. `f(a)(b)`, untyped `Record` field access without `.asStr()` etc., configurable startup-failure policy, abbreviation cursor markers and regex rules, first-prompt latency (~225 ms), wasm playground rebuild: not done.
8. Esc in the completion menu inserts the selected candidate in the PTY test; not confirmed in a real terminal.
9. Four spar-docs tests stay red (Spar standard-library surfaces).

## 15. Starting the supervised trial

1. Keep an independent way in (a second console or a root login that does not use Sparsh). Do not change the login shell yet.
2. From another terminal: `ssh -t host sparsh --safe` and `ssh host 'sparsh -c "echo ok; config status"'`. Both must work.
3. Use Sparsh as a normal (non-login) shell for a day: `sparsh` from your current shell.
4. Exercise on purpose, in a throwaway copy of the config if you like: break `config.spar` and `reload` (the old config stays); `config rollback` and open a new shell (it stays pinned; `config status` says so); `config disable` / `config enable`; Ctrl-C a slow `startup()`.
5. Check by hand: Esc in the Tab menu; `false; echo $?` and `cd /tmp && echo $PWD`; `sparsh -c 'prompt profile list'`.
6. Then `chsh` to Sparsh only if 2-5 are clean, with the independent way in still open. `config doctor` summarises state; `SPARSH_CONFIG_TIMEOUT_SECS` tunes the deadline.
7. Report: anything printed as `sparsh: ...` at start-up, any list where a command did not run, and any time a start took more than a second.

## 16. Release gate

| Gate | Status |
|------|--------|
| reload, source, theme keep the rest of the list | Pass |
| successful exec replaces the process; failed exec has a status and the list continues | Pass |
| config-load hang has a tested, enforceable recovery boundary | Pass (compile: worker; start-up: watchdog) |
| safe mode independent of config | Pass |
| rollback persists across restarts | Pass |
| source/config divergence reported | Pass |
| compatible generations recoverable; incompatible fail safely | Pass |
| closure capture documented and enforced; no silent pretend mutation | Pass |
| prompt queries and diagnostics non-interactive | Pass |
| structured builtin output intact | Pass (output PTY 7/7, `tests/output.rs`) |
| cache compatibility on reliable metadata | Pass |
| warm start performance | Pass (6.6 ms / 19.9 ms, 3.6 ms safe) |
| failures classified by identity and impact | Pass |
| release-critical pre-existing failures fixed | Pass (formatter corruption; commands/`$?` in lists) |
| SSH recovery paths | Pass (18/18) |
| no new unexplained regressions | Pass; one flaky spar test and the Esc check are recorded |
| installed binaries equal tested builds | Pass (hashes) |
| user documentation matches behaviour | Pass for Sparsh (README, recovery design, spar-docs pages); Spar stdlib docs gap deferred |

### Critical and high-priority status

| ID | Severity | Status |
|----|----------|--------|
| A command loss in lists | Critical | Fixed, verified |
| B config load hang | Critical | Fixed, verified; limits 1-3 |
| C rollback semantics | High | Fixed, verified |
| D closure capture | High | Fixed, verified |
| E non-interactive prompt | High | Fixed, verified |
| F cache compatibility | High | Fixed, verified |
| G baseline failures | High | Classified; 2 genuine bugs fixed; Esc and spar-docs deferred with reasons |
| H login and SSH | High | Verified |
