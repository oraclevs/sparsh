# Sparsh Phase 5 finalization report

## Installed result

The installed `/home/occ/.cargo/bin/sparsh` and the release build have the same SHA-256: `d73f4082c4575ca76495cb5729b98bbadadf009bec68e0be73f2be86941b5594`. The live `~/.sparsh/src/config.spar` passes `spar check`. Its previous source files were backed up beside them with `.before-phase5-final-2026-10-12` suffixes.

`configuration() -> SparshConfig` now returns one `prompt: SparshPrompt(...)` value. That value contains modules, profiles, themes, the active theme and profile, and `settings: SparshPromptSettings(...)` for the old status, duration, path, Git, time, and right-side fields. The normal load calls the compiled configuration directly; it does not need `backend: "native"` or a string `nativeFactory`. The old factory path remains for older configurations. Examples and the current prompt guide use the unified API.

The official `sparsh-prompts` package provides Horizon. The live config imports it and saves Horizon as the selected profile and theme. The installed-shell capture in [SPARSH_PHASE5_HORIZON_PTY.txt](SPARSH_PHASE5_HORIZON_PTY.txt) shows a cache hit, real Git branch/status and Rust version, clock, normal command output, and switching to Minimal and back. Detector Git spacing was corrected so branch and status remain separated.

## Compiled configuration

The root `/home/occ/.sparsh/.compiled` contains `manifest.json`, `program-<sha256>.bin`, `session-<sha256>.bin`, and `config-<sha256>.bin`. Other generated assets include `theme.generated.spar`, `completions/`, `man/`, `prompt-profile`, and `prompt-theme`. The manifest records the format, compiler version, required binary and package inputs, and source dependencies. On startup, the loader checks required inputs and artifact digests, then restores the compiled program, SPA session, and configuration value. It does not read or recompile SPA source on a compatible hit. Source dependency scanning occurs when publishing after an explicit reload.

A disposable project proved first-run generation, fresh-process cache hits, unchanged artifact mtimes, failed reload preserving the manifest and usable prompt, valid reload publishing a new manifest, and restart loading the new snapshot. Focused tests cover missing and corrupt artifacts, version mismatch, interrupted publication, concurrent startup, and failed writes. The live manifest tracks 45 inputs, including `sparsh-detectors/src/lib.spar`; a second fresh process launched without a cache warning. `prompt doctor` reported `cache: hit` in the installed PTY.

A cache hit still initializes imported SPA modules in `PreparedRuntime` so callback bindings can run. It does not call the root `configuration()` function, parse source, resolve imports, or typecheck. This is the main remaining persistence limit.

## Performance

Earlier installed source-loaded startup was 1,314.3 ms median under I/O pressure. With the final installed release and live compiled snapshot, six genuine Horizon PTY samples were 725.2, 727.8, 722.9, 733.3, 723.7, and 726.9 ms: median 726.1 ms, p95 733.3 ms. At measurement time `/proc/pressure/io` reported `full avg10=71.81`; CPU `some avg10=0.00`. Those samples establish an improvement but are not controlled A/B measurements. A separate fresh-process noninteractive warm command completed in about 244 ms during an earlier build. The principal warm interactive costs are imported module initialization and synchronous first-prompt detector work; heavy host I/O further lengthens them.

## Verification

- `cargo test --workspace -q`: all suites passed, including 420 core tests with one ignored, 68 CLI tests, and 231 UI tests.
- `cargo test cache_roundtrip_tests` in the SPA compiler: one cache restoration test passed.
- `spar check` on the official SDK, Horizon package, and live config: passed.
- Official `sparsh-prompts` and `sparsh-detectors` SPA self-tests: passed.
- Installed native prompt PTY: detector rendering, cache, themes, Git states, inheritance, community package, reload, layout, hiding, and failure recovery passed.
- Installed isolated prompt PTY: output, reuse, host-write denial, crash recovery, deadline, and reaping passed.
- `git diff --check` in the Sparsh shell and SPA compiler repositories: passed.

## Remaining limits

A full evaluated-module snapshot is still needed to remove warm import initialization. Expensive Git and language detection can still delay the first editable prompt; asynchronous refresh and stale-result handling remain open. The final six startup samples were collected under unusually high I/O pressure, so a quieter A/B benchmark would give a cleaner speedup estimate. This build should not be described as a stable release until those responsiveness limits are addressed.
