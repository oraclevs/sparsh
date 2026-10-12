# Native prompt Phase 2 tasks

## Verified starting point

- Phase 1 is present as uncommitted changes in `sparsh`; preserve them.
- `NativePromptEngine` loads `promptConfig()`, validates API version 1, runs only enabled modules, caches rendered segments, and keeps prompt callbacks in a separate SPA runtime context.
- Declarative detection currently supports direct child file and directory names. Layouts support flat left and right segments and an optional second line. Theme inheritance is absent.
- The full `spar` library baseline on 2026-10-10: 1,382 passed, 13 failed, 1 ignored. None of the 13 failures is a native prompt test. See failure inventory below.

## Baseline failure inventory

- Formatter: `formatter::tests::mixed_shell_pipeline_formatting_preserves_explicit_bridges` changes `printf %s\\n` to `printf %sn`.
- Loader: `loader::tests::expand_imports_selective_transitively_pulls_spread_target` unexpectedly succeeds.
- Typechecker tests: `bound_type_accepts_list_of_named_object_literals`, all seven `spread_in_nested_field_*` tests, and all four `spread_mixed_with_*` tests fail during parsing. Their fixtures use removed struct type binding syntax.
- These are existing compiler failures outside the prompt implementation; their origin relative to recent runtime changes remains unverified.

## Work queue

- [x] Inspect Phase 1 implementation and run full SPA baseline.
- [x] Run the exact targeted prompt and PTY tests (11 core, 10 renderer, PTY).
- [x] Expand declarative detector rules and context snapshot. Remaining context gaps: previous command identity, terminal capability model, workspace root.
- [x] Implement nested layout composition and typed theme inheritance through the public SPA SDK. Named component styles remain open.
- [x] Extend official detector package with shell, Git, language, and environment modules. Git merge/rebase and toolchain selection remain open.
- [x] Document trusted callback boundary and use bounded subprocess commands in official detectors. Arbitrary SPA callback enforcement remains open.
- [ ] Complete diagnostics, package demos, integration tests, performance measurements, and documentation. PTY and shell suites passed; broader diagnostics and performance checks remain.

## Integration guardrails

- Keep the external Starship backend optional.
- Do not modify `sparshscripts`.
- Preserve previous command status and duration during prompt callback evaluation.
- Do not claim arbitrary SPA callbacks are sandboxed without a killable worker or runtime interruption.

## Verified Phase 2 checks

- `sparsh-core` native prompt tests: 11 passed.
- `sparsh-ui` native prompt tests: 10 passed.
- Canonical SDK and mirror pass `spar check`.
- Official detector package passes `spar check`, `tests/all.spar`, and a disposable Git repository test.
- Theme generator and validator pass with corrected script-relative paths; generated package passes `spar check`.
- PTY prompt scenario passed with imported theme inheritance and the full configuration example, including a separately installed community package.

## Remaining work

- Public helpers for community packages, named segment styles/palettes, callback hard limits, broader Git and toolchain semantics, theme preview and richer diagnostics, complete performance benchmarks, and standalone third-party package demonstration.
- Sparsh core and UI suites pass: 427 core tests, 226 UI tests, plus integration tests; one core test is ignored. The PTY prompt scenario passes.

## Measured module timing

- One PTY run with fake `rustc`: cold Rust module 28.689 ms; cache hit 0.030 ms. These are module timings. Startup and total redraw were not measured.

## Phase 2.5 production hardening

- [x] Named theme palettes, semantic styles, inheritance, user overrides, and renderer resolution.
- [x] Structured Git snapshot edge cases and 12 real temporary-repository scenarios, including worktrees, bare repositories, conflict states, rename records, and initial HEAD.
- [x] Theme preview through the native renderer without changing the active theme; focused tests and PTY theme-switch scenario pass.
- [x] Audit callback isolation feasibility and document the trust boundary. Worker-process isolation remains unimplemented.
- [x] Complete diagnostic command set and repeatable PTY performance benchmark. The benchmark found persistent native startup/redraw cost; internal source profiling remains pending.
- [x] Full Sparsh workspace rerun: 430 core, 228 UI, and all other workspace tests passed; one core test ignored.
- [x] Current SPA baseline rerun: 1,382 passed, 13 failed, 1 ignored. All 13 match the earlier failure inventory; no new regression. One formatter, one loader, and 11 typechecker fixture failures remain. No `spar` source changed in Phase 2.5.
- [x] Extended native prompt PTY coverage: community import, cache, diagnostics, theme list/current/preview/use/reload, live Git modification/stage/commit/branch/detached states, layout, inheritance, hidden detector, and failure recovery.

## Phase 2.5 continuation, 2026-10-11

- **Completed:** Git provider behavior and repository tests; theme preview and session-only switching; diagnostics commands; public SDK/community PTY compatibility; serial Sparsh workspace suite; public API, feature matrix, and user guide updates.
- **Partial:** Callback isolation. Trusted in-process execution remains the only mode. Official subprocess limits and runtime recursion guard are present. A killable worker protocol and OS resource/access restrictions remain a separate architectural phase.
- **Partial:** Performance. The reproducible debug PTY benchmark records median and p95 for plain, native no-module, and native Rust callback shells. Post-change medians are about 19 ms plain redraw versus 480–537 ms native redraw; the source of the remaining native overhead has not been profiled. Git benchmark encountered intermittent package resolution and is unverified. See `PROMPT_PHASE25_PERFORMANCE.md`.
- **Verified:** `cargo test --workspace --quiet -- --test-threads=1` passed: 430 core, 231 UI, and all integration tests; one core test ignored. Parallel run had a Starship 300 ms timeout, which did not recur serially.
- **Verified baseline:** Serial full SPA suite returned 1,382 passed, 13 failed, 1 ignored. The 13 match the prior inventory (one formatter, one loader, 11 typechecker fixture failures). A concurrent run had one additional transient `sh` spawn failure that passed alone. No SPA source was changed for this phase.
- **Documentation check:** `npm run docs:audit` passed (958 surfaces), and `npm run docs:links` passed (257 MDX pages). `npm run docs:validate` stopped at 134 existing repository-wide missing or unclaimed owner pages. `npm test` had five failures in the incomplete corpus: two missing owner-page errors, a raw MDX token in a separate process guide, and two audit/coverage expectations; none references the edited prompt guide.
- **Limits:** Git status uses a 500 ms deadline and 64 KiB output cap. Slow or large repositories may omit detail. Full terminal style matrix, large repository, theme-switch latency, and release-build performance remain unverified.
