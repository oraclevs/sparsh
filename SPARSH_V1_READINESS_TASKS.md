# Sparsh v1 release-candidate hardening: tasks

Branch: `work/unified-structs-atlas` (sparsh), `feat/native-abi` (spar), nothing pushed. Date: 2026-10-12.
Legend: [x] done and verified, [~] done with a stated limit, [ ] not done.

## A. Builtin output as data

- [x] One data model: builtins produce `spar::Value` (table, record, scalar); `output.rs` has `table`, `record`, `Report` and the `BUILTIN_OUTPUT` contract; the renderer in `sparsh-ui` is the only place that draws.
- [x] Shared presentation: `data_view`/`structured`/`help_view`/`diagnostic` with theme roles, terminal width, Unicode width, NO_COLOR, JSON lines for scripts.
- [x] Builtin values feed `|>` pipelines in every mode (terminal, `-c`, stdin): `alias abbr config completions dirs export hash help history jobs ls ll path pwd theme type which`; `prompt ...` in the terminal.
- [x] Typed `Diagnostic` (code, message, command, context, suggestion, span, cause, status) rendered by the UI; used by `config` and `prompt`.
- [x] `completions doctor|debug` are `Report`s (text for pipes, record for terminals).
- [x] Audit: matrix below, enforced by `every_builtin_has_one_output_contract_and_each_probe_feeds_a_pipeline`.
- [x] Help: `HelpPage` for every builtin (test enforces details and examples), `to_value()` record, completion derived from the same usage lines (hard-coded `abbr`/`completions` arms removed), widths 40/60/100 and colors tested.
- [x] `prompt` queries and diagnostics run under `-c` and ssh remote commands (`tests/prompt_noninteractive.rs`, `tests/tty/prompt_noninteractive.py`); preview/use/enable/disable are refused explicitly without a terminal.
- [~] `BuiltinError` text errors (older builtins) are still `name: message` lines; only new/migrated commands use `Diagnostic`.
- [~] Streaming: external commands stream bytes; builtins buffer their (small) output.

### Coverage matrix

| builtin | output shape | `\|>` source | errors | script / `-c` output | help page | covered by |
| --- | --- | --- | --- | --- | --- | --- |
| `cd` | empty | - | text | nothing | written | builtin unit tests |
| `z` | table | - | text | text (`z --list` is a table at a terminal) | written | zdir tests |
| `repl` | control | - | text | terminal only | written | builtin unit tests |
| `pwd` | scalar | `pwd` | text | the path | written | contract probe test |
| `pushd` | text | - | text | the stack | written | builtin unit tests |
| `popd` | text | - | text | the stack | written | builtin unit tests |
| `dirs` | table | `dirs` | text | text lines | written | contract probe test |
| `alias` | table | `alias` | text | text lines | written | contract probe test |
| `unalias` | empty | - | text | nothing | written | builtin unit tests |
| `export` | table | `export` | text | text lines | written | contract probe test |
| `unset` | empty | - | text | nothing | written | builtin unit tests |
| `path` | table | `path` | text | text lines | written | contract probe test |
| `hash` | table | `hash` | text | text lines | written | contract probe test |
| `type` | record | `type ls` | text | text lines | written | contract probe test |
| `which` | record | `which sh` | text | the path | written | contract probe test |
| `command` | stream | - | text | the program's bytes | written | builtin unit tests |
| `builtin` | stream | - | text | the builtin's output | written | builtin unit tests |
| `jobs` | table | `jobs` | text | text lines | written | session tests, contract probe |
| `fg` | control | - | text | the job's bytes | written | builtin unit tests |
| `bg` | empty | - | text | nothing | written | builtin unit tests |
| `wait` | empty | - | text | nothing | written | builtin unit tests |
| `disown` | empty | - | text | nothing | written | builtin unit tests |
| `kill` | empty | - | text | nothing | written | builtin unit tests |
| `history` | table | `history` | text | text lines | written | session tests, tty/abbr_pty.py |
| `stealth` | scalar | - | text | the mode | written | builtin unit tests |
| `echo` | stream | - | text | bytes as given | written | builtin unit tests |
| `ls` | table | `ls` | text | the external ls (bytes) | written | contract probe test |
| `ll` | table | `ll` | text | the external ls (bytes) | written | contract probe test |
| `printf` | stream | - | text | bytes as given | written | builtin unit tests |
| `read` | control | - | text | nothing | written | builtin unit tests |
| `umask` | scalar | - | text | the mask | written | builtin unit tests |
| `ulimit` | text | - | text | text lines | written | builtin unit tests |
| `help` | table | `help` | text | a table (no name) or a page | written | help_view tests, tests/output.rs |
| `source` | control | - | text | the sourced file's output | written | builtin unit tests |
| `exec` | control | - | text | the program replaces the shell | written | builtin unit tests |
| `logout` | control | - | text | nothing | written | builtin unit tests |
| `deactivate` | empty | - | text | nothing | written | builtin unit tests |
| `srepl` | control | - | text | terminal only | written | builtin unit tests |
| `pkg` | text | - | text | text lines | written | builtin unit tests |
| `completions` | record | `completions doctor` | text | a record as JSON | written | completion_callbacks.rs, tty/completion_pty.py |
| `completion` | record | `completion doctor` | text | a record as JSON | written | same as completions |
| `abbr` | table | `abbr` | text | text lines | written | tests/tty/abbr_pty.py, session tests |
| `theme` | table | `theme` | text | text lines | written | theme_*.rs tests |
| `config` | table | `config status` | diagnostic | a table as JSON lines | written | tests/recovery.rs, tests/output.rs, tty/output_pty.py |
| `reload` | empty | - | text | nothing | written | builtin unit tests |
| `exit` | control | - | text | nothing | written | builtin unit tests |
Also: `prompt` (profile/theme/module/status/doctor/timings/inspect: tables and records at a terminal, pipeline sources, typed diagnostics), `view`, `repl` (terminal host commands).

## B. Abbreviations

- [x] Existing subsystem finished, not replaced: Space, Enter (reedline), Tab (new, via the completion engine), Ctrl+Space literal, command-position / `--anywhere` / `--command` scoping, quotes never expand.
- [x] SPA: `SparshAbbreviation.command`, builders `abbr`, `abbrAnywhere`, `abbrAfter`, `sparshDefaultAbbreviations()`; `abbr list|show` structured.
- [x] History stores the expanded command; Stow (stealth) records nothing; managed `abbreviations.spar` overrides config; reload keeps entries. 19 PTY checks (`tests/tty/abbr_pty.py`).
- [ ] Cursor markers and regex rules (deferred earlier by request). Undo after expansion was not re-verified in this pass.

## C/D/E. Recovery, rollback, SSH

- [x] `--safe`/`--no-config`/`SPARSH_SAFE`, `config disable|enable`, boot guard (crash bypass once), last-known-good fallback, defaults, startup hook failure continues, `-sparsh` login detection.
- [x] Three validated generations, manifests, locked atomic publish, rollback/roll-forward, interrupted/failed write tests, immediate pruning of excess manifests, artifacts after a 60 s age floor.
- [x] `config status|generations|rollback|disable|enable|doctor` work in safe mode and noninteractive runs.
- [x] SSH tested through a private loopback sshd (`tests/tty/ssh_recovery.py`): remote command, exit status, stdin script, `-tt` PTY, safe mode, `-sparsh` login invocation, nested start, corrupt artifacts.
- [x] Hanging or crashing configuration compile is contained by a worker process with a deadline, and start-up as a whole by a watchdog that restarts the shell (see the recovery design). Native ABI code is still not sandboxed.
- [~] No configurable startup-failure policy: a failing `startup()` always reports and continues.
- [~] Real `chsh`/system login shell never touched, by instruction; the `-sparsh` argv0 path is exercised instead.

## F. Callables and closures (spar)

- [x] Audit: closures `|x: T| expr`/blocks, function types `fn(name: T) -> R`, named functions as callbacks, positional runtime binding already existed; the **type checker** forced callback parameter names to equal the library's (`value`).
- [x] Fix: callables match by position (3 places in `typechecker.rs`); names in a function type only label explicit calls. Arity and types still checked. Commit `9974651` in spar (only these hunks; the working tree has 97 unrelated uncommitted files).
- [x] 10 tests (`spar/tests/callable_params.rs`): custom names, inferred params, named functions, explicit calls via types, returned closures, nesting/shadowing, snapshot capture, repeated calls, arity/type errors, error inside a closure.
- [x] Documented in `spar-docs` (Callables and closures) with checked examples.
- [x] Captures are by value; assigning to a captured local inside a closure is a compile error (`tests/closure_capture.rs` in spar). Module-level `var mut` is shared state.
- [~] No `outer(a)(b)` call chaining; untyped `Record` fields need `.asBool()/.asStr()/.asInt()`.

## G/H/I/J

- [x] Benchmarks, failure matrix, verification: see `SPARSH_V1_ACCEPTANCE_REPORT.md`.
