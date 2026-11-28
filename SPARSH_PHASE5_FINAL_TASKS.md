# Sparsh Phase 5 finalization

Audited 2026-10-12. Continue completed stabilization milestones in `SPARSH_STABILIZATION_TASKS.md`.

## Current state before edits

- Entry: `~/.sparsh/src/config.spar`, beside the root package manifest and lockfile. The live config assigns `SparshConfig.prompt = some(shellPrompt)`; `shellPrompt` in `modules/prompt.spar` selects `shellPromptConfig` by `nativeFactory` string, and `modules/prompt_profiles.spar` returns `SparshNativePrompt`.
- Startup: `ShellSession::rebuild_spar` calls `base_session`, which prepares package discovery, reads source, builds `spar::Engine`, and `evaluate_source_in_session`. UI then calls `load_native_prompt`, which calls `Session::compile_committed` and `PreparedRuntime` before invoking the factory. Thus each new process parses/resolves/evaluates and compiles source.
- Existing project root `.compiled` contains `.generated/theme.generated.spar`, but no persistent executable config manifest. Other generated theme, completion, man and saved profile/theme assets still use `src/.generated`. Every relocated asset needs an actual consumer and non-destructive migration.
- Previous installed source-loaded median startup: 1314.3 ms for a copied real config under heavy I/O pressure. See `SPARSH_STABILIZATION_PERFORMANCE.md`; remeasure with current installed SHA and machine pressure.
- `spar::CompiledProgram` holds checked AST, lowered functions, VM and bytecode; it has no stable serialization. `spar::Session` holds committed source and interactive definitions. Callback values live in `PreparedRuntime`. A serialized `SparshConfig` alone would not prevent source compilation and cannot be claimed as a cache hit.

## Completed and remaining

- [x] `SparshConfig.prompt` is the normal native prompt entry. The live configuration uses `configuration() -> SparshConfig`; the old prompt factory is retained only as a compatibility path.
- [x] A versioned manifest and content-addressed program, session, and configuration artifacts exist in project-root `.compiled` and load in fresh processes. Required binary and package metadata are checked on startup; explicit reload compiles source and refreshes tracked package files.
- [x] Invalid or interrupted publication leaves the previous manifest intact. Missing, corrupt, outdated, concurrent, and failed-write cases have focused tests. Failed source reload leaves the active prompt usable.
- [x] Horizon is in the official `sparsh-prompts` package and selected in the live config. The installed PTY capture shows a real cache hit, Git and Rust content, and profile switching.
- [x] Generated theme, completion, manual, and saved preference consumers use project-root `.compiled`. Existing saved preferences were preserved.
- [x] Release binary installed; checksums match. Rust workspace, official prompt and detector SPA tests, and native and isolated PTY suites pass.
- [ ] Cached `PreparedRuntime` still evaluates imported module initializers to restore callback bindings. It does not parse, resolve, typecheck, or evaluate the root `configuration()` function on a hit. A future SPA runtime snapshot would remove this remaining evaluation.
- [ ] Expensive Git and language detection can still delay the first editable prompt. The strict responsiveness target needs asynchronous refresh or a longer-lived detector cache, with stale-result handling.

See [SPARSH_PHASE5_FINAL_REPORT.md](SPARSH_PHASE5_FINAL_REPORT.md) for evidence and measurements.

## Data and compatibility scope

Affected callers include shell core config parse/session and UI prompt selection, SPA SDK and package examples, live config, generated theme/completion/man paths, saved prompt preferences, reload, and diagnostics. Keep existing user files unless a backed-up migration and successful reload prove replacement; failed publication must preserve the last good snapshot.
