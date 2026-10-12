# Sparsh Phase 4 status

The Phase 3 working tree was preserved. This records observed results, including unfinished work.

## Completed and verified

- [x] Traced the installed shell and native prompt path. The original prompt callbacks re-evaluated imported SPA modules on every command; individual callbacks took roughly 150–240 ms. `PreparedRuntime` now initializes module state once per prompt engine and gives each callback a fresh context. A release trace after `pwd` measured command submission at 0.37 ms, native prompt work at 5.0 ms, and the pre-read path at 6.63 ms. The first prompt load in that trace took 357.1 ms.
- [x] Added five SPA profiles in `examples/prompt-profiles-phase4.spar`: minimal, powerline, developer, gruvbox, modern-minimal. Each uses the official prompt SDK. The Powerline PTY capture showed Git and Rust 1.98.1 in this Rust repository.
- [x] Added `prompt list`, `current`, `use`, `save`, and live `preview`. The saved choice uses `~/.sparsh/src/.generated/prompt-profile`. A fresh installed-shell process restored modern-minimal.
- [x] Extended the user's existing `~/.sparsh/src/config.spar` and prompt module, with a native backend and `promptConfig()`. `spar check` passes for the live config.
- [x] Removed the external Starship backend, invocation, command, tests, and documentation from Sparsh. Obsolete Starship files in Sparsh’s own `.generated` directory were removed. User-authored Starship files and the system Starship installation were preserved.
- [x] Built and installed `/home/occ/.cargo/bin/sparsh` (`sparsh 0.1.0 (phase4)`). The installed and release binary SHA-256 values matched: `e4b2ac0b2ad2246d83dbb3f8951a23ece426c88dcc65ba6ef0a99b9adf3846df`.
- [x] Ran `cargo test --workspace --quiet -- --test-threads=1`: passed. Parallel test runs intermittently failed two package-completion tests; the serial core suite passed 410 tests with one ignored.

## Remaining Phase 4 acceptance work

- [ ] Implement a persistent, versioned compiled configuration snapshot with compatibility checks, corruption fallback, atomic publication, and reload integration. No compiled-config artifact exists yet; startup still reads and compiles SPA source.
- [ ] Meet and measure the cold and warm startup target. One installed-shell PTY startup under heavy host I/O took 7.59 s. Baseline PTY startup before these changes was about 1.33 s at home and 1.45 s in a Rust project. These runs were under different host loads, so they are not a valid before/after startup comparison.
- [ ] Run the complete installed-shell median/p95 benchmark matrix, including empty input, external commands, no detectors, Git operations, and first command after reload. The available traces support the callback fix but do not prove end-to-end interactive latency under every workload.
- [ ] Verify every requested detector and custom callback visually, including Python, Node.js, Flutter/Dart, duration, status, jobs, and changes to Git working-tree state.
- [ ] Verify compiled-config tests, snapshot recovery, and cached startup after reload once the snapshot is implemented.
