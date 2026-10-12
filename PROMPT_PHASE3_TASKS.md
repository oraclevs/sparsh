# Native prompt Phase 3 tasks

Checkpoint: 2026-10-11. Preserve the existing uncommitted Phase 2.5 and Phase 3 work in `sparsh/`. This tracker records verified work and remaining limits.

## Environment and SPA imports

- [x] Trace the default command-tool failure: Codex's bubblewrap launcher rejects non-absolute Docker network namespace entries in `/proc/self/mountinfo`. Authorized commands start Bash, Sparsh, and SPA normally. No mount or security setting was changed.
- [x] Reproduce the `ShellResult` import error with a one-import SPA fixture. The installed `~/.cargo/bin/spar` is stale; the current workspace SPA binary checks the same fixture and official package successfully. A current release CLI was built and installed to `~/.cargo/bin/spar` after backing up the old binary as `spar.phase3-backup-20261011`. The one-import fixture and official detector/theme packages now pass through normal `spar` on PATH.
- [x] Check SDK, theme, and detector package imports with the current SPA binary; rerun detector and theme checks through normal PATH after installation.

## Command path and rendering

- [x] Profile submission through command parsing, execution, prompt context, native engine, and terminal redraw. Record inclusive PTY and gated exclusive phase timings.
- [x] Fix literal command parsing to avoid recompiling the SPA config/import graph; retain evaluator handling for dynamic syntax.
- [x] Run focused fast-path equivalence test and release/debug 12-run PTY startup and redraw benchmarks. Results and commands: `PROMPT_PHASE3_PERFORMANCE.md`.
- [x] Measure empty, built-in, external, native, and Git command-to-prompt cases.
- [ ] Characterize performance on a large or heavily loaded Git repository. One Git test timed out under host load, then all 12 cases passed on rerun.
- [ ] Measure isolated callback scheduling beyond its deadline and cache cases. Slow callbacks still delay the prompt until result or deadline.

## Worker

- [x] Define module-ID/context/structured-result IPC and explicit trusted/isolated modes; no silent trusted fallback.
- [x] Verify worker startup and reuse, installed SPA package loading, callback result, external crash recovery, IPC error handling, and reaping. Idle and directory-change restart paths are implemented but not directly exercised.
- [x] Verify a deliberately infinite SPA callback stops: deadline kills and reaps its worker process, then shell input continues.
- [x] Verify host-write denial in a SPA callback and network namespace denial with a direct socket probe; inspect private temporary directory, environment allowlist, payload caps, and per-process address-space/CPU limits in code.
- [ ] Provide confidential-file isolation: the read-only host mount permits host-file reads by design. Do not call this a complete sandbox.
- [ ] Provide asynchronous prompt redraw while a slow isolated callback is running. The shell resumes after result or timeout.
- [ ] Add distinct bad-response and missing-package fault injection; current tests cover crash, deadline, IPC failure, and fallback.

## Feature and integration verification

- [x] Audit the feature matrix without expanding the detector catalog beyond AWS and Terraform/OpenTofu.
- [x] Verify fill layout at narrow and wide widths, AWS/Terraform prompt output without showing a credential value, five themes, Git states, community imports, reload, and native fallback in PTYs.
- [x] Run native and external Starship/built-in prompt PTY smoke tests.
- [x] Run full Sparsh workspace suite: 433 core passed, one ignored; 232 UI passed; remaining integration suites passed.
- [x] Run full SPA suite: 1,382 passed, 13 failed, one ignored, matching the reported failure count and known formatter/loader/typechecker cases.
- [x] Run detector package suite and five cloud tests; Git repository scenarios passed 12/12 on rerun.
- [x] Run release build, focused package checks, worker PTY failure test, and release PTY benchmarks.
- [x] Run docs audit, links, examples, safety, and tests. `docs:validate` remains blocked by 134 missing/unclaimed owner entries, matching the prior baseline after claiming the new internal worker flag; independent docs tests remain 19 passed / five failed.
- [x] Update API, feature matrix, performance report, user docs, and this tracker.

## Completion status

Phase 3 implementation and main PTY path are verified. Full acceptance remains open for the documented worker access/responsiveness limits, large-repository Git characterization, distinct worker fault injection, and documentation coverage/test failures. Coverage briefly reported 135 errors; the new `--prompt-worker` flag was the extra unclaimed surface. Its canonical reference claim returned the count to 134. Do not claim unrestricted callback isolation or a fully green documentation suite.

## Commands and outcomes

Run from the named repository unless otherwise noted. Package fixture paths are `/home/occ/Projects/Spar/SparLibs/`.

| Command | Outcome |
| --- | --- |
| `cd sparsh && cargo build --release --quiet` | Passed. |
| `cd sparsh && cargo test --workspace --quiet -- --test-threads=1` | Passed on serial rerun: 433 core, 232 UI, and integration suites; one core ignored. A concurrent run had one 300 ms Starship timeout, which passed alone and in the serial rerun. |
| `cd sparsh && cargo fmt --check` | Passed. |
| `cd spar && cargo test --quiet -- --test-threads=1` | 1,382 passed, 13 failed, one ignored; same reported formatter, loader, and typechecker baseline. |
| `cd spar && cargo build --release --quiet` | Passed; installed to `~/.cargo/bin/spar` after backup. |
| `cd /tmp/sparsh-phase3-shellresult-repro && spar check src/lib.spar` | Passed through PATH after CLI replacement; failed with `ShellResult` not exported on the stale CLI. |
| `spar check src/lib.spar`, `spar exec tests/all.spar`, and `python3 tests/cloud.py` from `sparsh-detectors/` | Passed; five cloud cases passed. |
| `cd sparsh-themes && spar check src/lib.spar` | Passed. |
| `cd sparsh && python3 tests/tty/native_prompt.py` with `SPARSH_BIN`, `SPAR_BIN`, and three package path variables set | Passed, including fill and cloud output. |
| `cd sparsh && python3 tests/tty/isolated_prompt.py` with release `SPARSH_BIN`, workspace `SPAR_BIN`, and `SPARSH_SDK_PATH` set | Passed serially; a concurrent run exceeded its three-second startup window. |
| `cd sparsh && python3 tests/tty/smoke.py` with release binary | Passed, including native, built-in, and external Starship paths. |
| `cd spar-docs && npm run docs:validate` | Failed at coverage: initially 135; the new worker flag was claimed, and `npm run docs:coverage` then reported the prior 134. |
| `cd spar-docs && npm run docs:links && npm run docs:examples && npm run docs:safety` | Passed separately: 257 pages with no broken local links, 138 examples inspected, two safety tests passed. |
| `cd spar-docs && npm test` | 19 passed, five failed, matching prior failure count; missing owner pages and source inventory assertions. |
