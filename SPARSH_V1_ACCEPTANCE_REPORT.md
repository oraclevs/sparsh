> Superseded in part by [SPARSH_V1_FINAL_STABILITY_REPORT.md](SPARSH_V1_FINAL_STABILITY_REPORT.md), which fixes limitations 1-5 listed below.

# Sparsh v1 release candidate: acceptance report (2026-10-12)

**Status: release candidate for a supervised 2-3 day daily-driver trial. Not declared stable.** Everything below was run; where something was not, it says so. The new binaries are installed (`sparsh`, `spar`, `spar-ls` in `~/.cargo/bin`, previous versions kept as `*.pre-v1rc`). Nothing was pushed. The system login shell and sshd were not touched.

## What changed

| Area | Result |
| --- | --- |
| Recovery | `--safe`, `config disable`, crash bypass, last-known-good, three-generation store, `config` command. Design: `SPARSH_V1_RECOVERY_DESIGN.md`. |
| Output | Builtins return tables/records/scalars; one renderer; `|>` pipelines from builtins in every mode; typed diagnostics; 46-row contract with an enforcing test. |
| Abbreviations | Tab expansion, SDK builders, PTY coverage of Space/Enter/Tab/history/Stow/precedence. |
| SPA | Callbacks bind by position: `|person| person.age > 18` works under any parameter name. |
| Performance | **Startup with a compiled config: 140 ms -> 6 ms.** The shell was hashing its own 28 MB binary on every start (no SHA-NI on this CPU). It now compares length and mtime. |

## Measurements (release builds, disposable HOME, N=30, median / p95; `base` = installed binary before this work)

```text
scenario                                                          base                     new
start, minimal config (cache hit)                 140.6 /     144.3 ms       6.1 /       7.8 ms 
start, no config                                    8.1 /      10.5 ms       8.3 /      11.4 ms 
start, real ~/.sparsh config (cache hit)          153.9 /     162.8 ms      18.4 /      22.4 ms 
start, safe mode                                                   n/a      3.5 /       5.0 ms 
builtin text output: alias                        138.6 /     143.8 ms       5.1 /       5.6 ms 
builtin text output: type ls                      139.2 /     145.2 ms       5.1 /       7.2 ms 
builtin value pipeline: abbr |> take                               n/a     12.9 /      15.8 ms 
help page as text                                 139.7 /     144.4 ms       5.1 /       7.7 ms 
help page as record + to json                                      n/a      5.0 /       5.6 ms 
config generations (3 retained)                                    n/a      6.0 /       7.6 ms 
```

Interactive start to first prompt with a copy of the real `~/.sparsh` (warm cache, PTY, N=10): **350 ms -> 211 ms** median (p95 354 -> 214). The remaining 200 ms is imported-module initialization and first-prompt detectors, the known Phase 5 limit. Closure invocation (release spar): 1,000,000 closure calls plus a 100,000-element where/map pipeline in about 370 ms including process start. Table rendering and history recording are unchanged code paths and were not re-measured separately.

## Verification results

| Suite | Result |
| --- | --- |
| `cargo test --workspace` (sparsh) | 827 passed, 0 failed, 3 ignored (core 479, ui 234, cli 69, recovery 15, output 4, others) |
| `spar-ls` | 302 passed |
| spar `cargo test --no-fail-fast` | same 17 failures before and after, compared by test name (13 in `--lib`: 11 `typechecker_tests::spread_*`/`bound_type`, `formatter::mixed_shell_pipeline...`, `loader::expand_imports_selective...`; 4 in `formatter_semantics`). No new failure. New `callable_params`: 10 passed. |
| SPA SDK self-tests (`spar exec`) | sparsh `default_config`, `completion_types`, new `abbreviations`; `sparsh-prompts/tests/all`: pass. |
| PTY `recovery_pty` / `abbr_pty` / `output_pty` / `ssh_recovery` (installed binary) | 9/9, 19/19, 7/7, 8/8 |
| PTY `completion_pty` (installed binary) | 57/57 |
| PTY `native_prompt`, `isolated_prompt` | pass (assertions updated for table/record output of `prompt timings|modules|inspect|doctor|status`) |
| PTY `smoke.py` | 31 ok, 8 FAIL; the **same 8** fail with the pre-change binary (esc closes the menu; theme prompt/syntax/hint/menu/table reload; bad rewrite; valid rewrite). Pre-existing, not investigated here. |
| spar-docs | same 5 failing tests and the same unclaimed-surface baseline as before; new pages pass link validation. |

### Destructive failure matrix (disposable HOME/XDG throughout)

| # | Case | Evidence | Outcome |
| --- | --- | --- | --- |
| 1 | missing config | `recovery.rs` | shell works |
| 2 | invalid syntax | `recovery.rs`, PTY, SSH | error on stderr, defaults, stdout clean |
| 3 | missing package | `recovery.rs` | error on stderr, defaults, `config` still works |
| 4 | invalid export | `recovery.rs` | same |
| 5 | throwing `startup()` | `recovery_pty.py` | error printed, prompt appears; skipped in safe mode |
| 6 | hanging optional callback | `isolated_prompt.py` (deadline kill) | module fails, shell continues |
| 7 | crashing callback worker | `isolated_prompt.py` (SIGKILL, reaped, restarted) | recovers |
| 8 | corrupt active generation | `recovery.rs` | recompile, or retained generation |
| 9 | corrupt previous generation | unit + `recovery.rs` | listed invalid, never activated, pruned |
| 10 | all generations unusable | `recovery.rs`, PTY, SSH | defaults + notice naming `--safe` |
| 11 | interrupted reload | unit (write failure after 0-5 writes), leftover tmp/truncated file test | previous generation active |
| 12 | concurrent reload | `recovery.rs` (6 racing processes), flock | one active, all valid, at most 4 files |
| 13 | low disk / failed cache write | unit injection, lock-squat test | "compiled config not saved", shell and old generation intact |
| 14 | incompatible runtime version | `recovery.rs` (envelope digest flipped) | rebuilt from source, or defaults; never loaded |
| 15 | broken theme package | `native_prompt.py` failure fallback | built-in prompt |
| 16 | broken prompt package | `native_prompt.py`, `isolated_prompt.py` | per-module isolation |
| 17 | PATH missing system dirs | `recovery.rs`, `config doctor` | works by absolute path; doctor reports it |
| 18 | absolute external executable | `recovery.rs` with empty PATH | works |
| 19 | SSH-style PTY startup | `ssh_recovery.py` (real private sshd, `-tt`) | works |
| 20 | noninteractive, broken config | `ssh_recovery.py`, `recovery.rs` | stdout only the command's, its exit status |
| 21 | abbreviation + history under Stow | `abbr_pty.py` | expands, records nothing |
| 22 | structured output to SPA filters | `output.rs`, session test, `output_pty.py` | typed rows |
| 23 | structured output to external commands | `output.rs` (`abbr | cat`) | plain text, no borders or colors |

## Bugs found and fixed on the way

* Every start hashed the 28 MB binary (140 ms); replaced by length+mtime.
* Reload could not report "compiled config not saved" (notices were only printed at startup).
* `config rollback` without a store showed a raw OS error; now a typed diagnostic.
* Narrow terminals: help titles and usage lines overflowed 40 columns.
* The Spar type checker rejected closures whose parameter names differed from the library's.
* Excess retained generations lingered for 60 s after a burst of reloads.

## Remaining limitations (read before trusting it with SSH)

1. **Native ABI code is not sandboxed.** A package crash ends the process; the boot guard only makes the next start skip configuration. A separate worker would contain failures but is not a security boundary.
2. **No watchdog on a hanging configuration load.** Ctrl-C ends it; the next start is bypassed.
3. **After an upgrade, retained generations are invalid** (they were built by another binary) by design. With a broken source and a new binary you get defaults, not an old generation. `--safe` is the route.
4. Commands after `reload`, `source`, `theme` or `exec` in one command list are dropped (executor design, pre-existing; `reload` alone is fine).
5. `prompt ...` works only at a terminal. Older builtins still report errors as `name: message`.
6. A previously started older `sparsh` and the new one rewrite the same compiled format back and forth (a one-time "compiled config unavailable" notice); both keep working.
7. Closures capture snapshots; assigning to a captured variable inside a closure is local to the call and is not an error.
8. First prompt with the real config is still ~210 ms; abbreviation cursor markers/regex rules and undo-after-expansion were not addressed.
9. Not done: configurable startup-failure policy, wasm playground rebuild, editor extensions, real full-disk and real `chsh` tests.
10. spar has 97 pre-existing uncommitted files; only the typechecker change and its tests were committed there.

## Safe daily-driver trial

1. Keep a way in that does not use Sparsh (console, another account, `ssh -t host /bin/bash`). Do not run `chsh` yet; start with `sparsh` from your current shell for a day, then as a terminal's shell, and only then consider login use.
2. Know the exits: `sparsh --safe`, `config doctor`, `config rollback`, `config disable`. Old binaries are `~/.cargo/bin/*.pre-v1rc` (`mv sparsh.pre-v1rc sparsh` restores the previous shell).
3. Over SSH, test first: `ssh -t host sparsh --safe` and `ssh host 'sparsh -c true'`.
4. Note anything odd with `config status`, `config generations`, `completions doctor`; `config rollback` after a bad `reload`.
5. Expect a one-time recompile on first start with the new binary (about 0.3 s).
