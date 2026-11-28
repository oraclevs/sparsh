# Sparsh Interactive Upgrade

## Phase 6 — Bitcode artifacts and runtime optimization (in progress)

- [x] Record live JSON cache baseline: program 5,335,749 bytes; session 994,893 bytes; config 550,236 bytes; manifest 9,029 bytes (2026-10-12).
- [ ] Replace JSON cache payloads with versioned, bounded Bitcode artifacts and safe legacy regeneration.
- [ ] Keep only active themes and profiles materialized; verify 1, 26, and 300-theme catalogs.
- [ ] Validate atomic publication, corruption recovery, and concurrent reloads.
- [ ] Measure installed-shell startup and prompt latency before and after; run Rust, SPA, and PTY regressions.

## Native prompt engine (started 2026-10-10)

- [x] Audit Reedline, built-in and Starship prompts, SPA runtime, package imports, SDK, theme package, reload, and PTY harness.
- [x] Add compiled SPA callable API that retains structured values and function references.
- [x] Add explicit native backend with built-in fallback, structured left/right and two-line renderer, Unicode clipping, styling, and timing capture.
- [x] Add experimental version 1 types in official `sparsh` package. Only listed module IDs execute.
- [x] Add cwd file/directory detection, SPA callbacks, per-module error isolation, and configurable cache dependencies with cwd/file invalidation.
- [x] Add minimal and Powerline prompt themes to `sparshThemes` and its generator.
- [x] Verify independent `sparsh-detectors` package imports, Rust-version callback, theme switch, reload, right/multiline layout, hide-on-miss, and failure fallback in PTY.
- [x] Document current API in `PROMPT_API.md` and README. Measure uncached module at 18.680 ms and cached at 0.026 ms in one fake-`rustc` PTY run.
- [ ] Add remaining declarative rules: extensions, globs, environment, executables, project roots, OS, exclusions, and search depth.
- [ ] Add nested layouts, theme inheritance/overrides, and broader prompt context.
- [ ] Add enforceable callback isolation or cooperative cancellation, plus recursion guard.
- [ ] Add portable CI fixtures and broader terminal resize and Ctrl+C checks.
- [x] Verify `cargo test --workspace --quiet`, all 41 existing PTY smoke checks, the native package PTY suite, and `spar check` for SDK, themes, and detector packages (2026-10-10).

The SPA package sources are in `/home/occ/Projects/Spar/SparLibs`, outside this Rust workspace. The API remains experimental. Current diagnostics command `prompt timings` is interactive only.

## Architecture Audit
- [x] Repository inspection — Rust workspace, Reedline 0.49, SPA config, aliases, themes, completion, history, and Stow traced.
- [x] Integration design — native Reedline hooks and existing session/builtin boundaries retained.

## Starship
- [x] CLI integration — direct process invocation, prompt fallback, status/duration/width/jobs, timeout.
- [x] SPA configuration — typed StarshipConfig, active Sparsh palette merging, preset recoloring, and legacy Record source support.
- [x] Generated files and symlinks — output lives beside ~/.sparsh/src/config.spar; exact legacy generated artifacts and owned links migrate.
- [x] Built-in management commands — preset overlays preserve handwritten SPA; list/status render as tables.
- [x] Tests — unit tests, fake executable PTY check, and installed Starship pure-preset verified. SSH remains unverified.

## Abbreviations
- [x] Storage and configuration — managed SPA file and config entries.
- [ ] Editor expansion — literal command-position/anywhere expansion on Space and Enter, Ctrl+Space bypass and undo work. Command-specific rules work. Cursor markers remain unavailable; regex rules were optional.
- [x] Built-in commands — add/set/list/show/remove/rename.
- [x] Tests — unit tests and PTY Space expansion.

## Intelligent Completion
- [x] Completion engine — nested subcommands, flags, Starship preset names, and config keys repaired.
- [x] Manual-page parser — compressed pages and XDG cache; explicit update/rebuild.
- [x] Command-specific specifications — bundled and user JSON specs with options, values, subcommands.
- [x] Interactive menu — nested Starship commands verified in a real PTY and installed shell.
- [x] Tests — focused unit coverage and PTY Git option completion.

## Interactive History
- [x] History provider integration — existing persisted history and Stow reused.
- [x] Search and selection menu — uses Sparsh's bordered menu with empty query activation, buffer restore, and full-buffer insertion.
- [x] Keyboard controls — Escape restores buffer; Enter inserts without execution; Ctrl+C handled.
- [x] Privacy integration — existing Stow provider preserved.
- [x] Tests — unit tests and PTY selection/cancellation.

## Final Integration
- [x] Regression testing — cargo test --workspace --quiet passed.
- [x] Interactive terminal verification — all 41 PTY checks passed; installed Starship pure-preset and theme merge verified. SSH and resize remain unverified.
- [x] Documentation — README setup, commands, shortcuts, storage.
- [x] Performance review — measured warm startup median 27.23 ms; fake Starship next prompt median 11.09 ms; 10k history Ctrl+R first output 35.91 ms in one PTY sample.

## Notes
Completed: core integration, focused tests, 41 PTY checks, and release binary installed at ~/.cargo/bin/sparsh (SHA-256 852613aa87739a45755c0c333ef853347f3e59372d560bc2938aaba433c65cc4).
Files changed: core Starship, abbreviations, completion, session, config, builtins; UI editor, prompt, history; README and PTY tests.
Remaining: abbreviation cursor markers (deferred per user request); SSH and terminal resize verification.
Blockers: Reedline native abbreviation map supports literal replacement only and does not expose cursor marker or regex hooks. Workspace-wide cargo fmt --check fails on pre-existing formatting in the sibling spar crate; new modules pass rustfmt --check.

## Reopened after user testing
User observed completion failures, the mismatched history menu, scattered Starship generated files, preset rewriting failure, and hard-coded colors. These cases are now covered by focused Rust tests and 41 terminal checks. Installed pure-preset recolors from the active Sparsh theme and keeps the handwritten source.

## Jetpack and Docker follow-up
- [x] Escape Starship `${...}` placeholders during SPA preset conversion; real Jetpack selection and prompt rendering verified.
- [x] Default StarshipConfig source is self-contained; live managed SPA migrated with a preserved backup.
- [x] Derive cached subcommands from companion man pages; Docker root and `docker run` flags verified in a fresh PTY.
- [x] Live completion cache rebuilt: 1,887 specifications.
