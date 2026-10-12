# Sparsh Phase 5 task tracker

## Baseline and scope

- [x] Read Phase 4 tracker and Phase 3 performance report.
- [x] Locate installed config at `~/.sparsh/src/config.spar` and prompt profiles at `~/.sparsh/src/modules/prompt_profiles.spar`.
- [x] Inventory public `sparsh` SDK, official theme and detector packages, and current prompt consumers. See `CONFIG_API_REDESIGN.md`.
- [x] Measure first current-load PTY baseline using installed `/home/occ/.cargo/bin/sparsh`. Three runs: plain startup median 54.2 ms, p95 363.3 ms; native no-module startup 388.8/431.0 ms; native Rust startup 396.6/409.5 ms. Sample is too small for a reliable p95.
- [x] Record host storage and pressure: 92% root filesystem used, 21 GiB available; `vmstat 1 3` showed about 4 GiB swap used and 7–18% I/O wait in sampled seconds.
- [x] Measure current-load isolated installed-shell startup and command-to-prompt median/p95 with 12 PTY runs. See `PROMPT_PHASE5_PERFORMANCE.md`.
- [ ] Measure idle host, personal startup, Git/language projects, and separate editor-readiness distributions.

## Public API

- [x] Confirm SPA list construction and nested layout composition with compiler and runtime fixtures. Enum runtime path remains untested.
- [x] Add composable SDK layout builders while retaining indexed layout compatibility. Existing Rust parser validates indexes, kinds, and module references; full typed enum validation remains open.
- [x] Derive unique active modules from layout when enabled list is empty; keep explicit legacy lists.
- [ ] Separate profile layout and module selection from theme presentation.
- [ ] Audit and migrate ordinary optional fields only where defaults preserve the same behavior.
- [ ] Update official SDK, themes, detectors, examples, and migration documentation.
- [x] Add `sparsh-prompts` package with ten distinct profiles, package test, and isolated PTY import/switch/persistence checks.

## Runtime and commands

- [x] Verify existing profile discovery, preview, selection, persistence, independent prompt-theme switching, and reload in isolated and installed-shell PTYs. Help and completion regression checks remain open.
- [ ] Design versioned compiled artifacts around actual SPA callback persistence capabilities.
- [ ] Implement consistent publication, selective invalidation, corruption recovery, and safe reload.
- [ ] Profile proven startup and detector bottlenecks, then change only hot paths that measurements justify.
- [ ] Run focused, workspace, package, and real PTY tests; document existing failures separately.
- [x] Back up user config and prior binary, replace only prompt-profile module and package manifest, verify installed shell profile switching and reload. Full Phase 5 acceptance remains open.

## Guardrails

- Existing working trees contain substantial Phase 4 changes. Preserve them.
- Do not modify the user's `sparshscripts` package.
- Do not modify the user's config until a backup and a tested replacement exist.
- Existing callbacks contain runtime function values; a data snapshot alone cannot replace compilation.

## Verification checkpoint, 2026-10-11

- Installed release binary and built release digest match. Version text remains `phase4` because Phase 5 acceptance is incomplete.
- Live user config passes `spar check`. Real installed-shell PTY listed ten imported profiles, switched `modern-minimal` to `compact` and back with visible layout changes, reloaded, and retained `modern-minimal`. Isolated PTY verified saved `developer` after restart, profile preview, and independent prompt-theme switch.
- Serial Sparsh workspace suite passed: core 411 passed, one ignored; all other workspace groups passed.
- SPA SDK builder test, prompts package test, detectors package test, and theme validation passed. Theme validation covered 26 themes and 82 roles.
- SPA runtime suite matched the reported baseline exactly: 1382 passed, 13 failed, one ignored. Failures were in formatter, loader, and legacy typechecker spread tests; none is a new Phase 5 change.
- A loaded-host `cd` trace placed most sampled delay before native prompt work. No performance improvement is claimed yet.
