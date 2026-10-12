# Sparsh stabilization tasks

Checked on 2026-10-12 against the installed `/home/occ/.cargo/bin/sparsh`.

## Completed
- [x] `help prompt` and nested help work in a fresh interactive shell.
- [x] Add `prompt profile` hierarchy with compatibility aliases and completion.
- [x] Verify profile list, switch, preview, save, and restart through the installed shell.
- [x] Add independent prompt theme selection/persistence and active-profile module commands.
- [x] Make `configuration.prompt.nativeFactory` activate the imported native factory; preserve legacy `promptConfig()` support.
- [x] Simplify ordinary SDK list, history, and completion defaults; keep genuine optional theme and prompt semantics.
- [x] Add composable typed detector rules and migrate official detectors.
- [x] Add official module enable/cache/deadline overrides and community-module registration.
- [x] Publish the requested ten profile names with distinct layouts; correct Powerline's doubled arrow.
- [x] Rebuild and install the shell; verify the installed binary checksum.
- [x] Run the full Sparsh workspace suite, SPA baseline, SDK, prompt, detector, theme, and native-prompt PTY checks.
- [x] Verify installed `spar-ls` reports zero diagnostics for the live config.
- [x] Run isolated-worker, native-prompt, and broad shell smoke PTY suites against the installed release.
- [x] Measure installed-shell startup/redraw under current disk pressure.

## Still open
- [ ] Replace remaining string-valued closed choices and broader optional wrappers where semantics permit.
- [ ] Extend typed module customization to icon, format, style, detection, visibility, label, and output controls.
- [ ] Review all ten presets in narrow, wide, ASCII, and mixed background terminals.
- [ ] Persist an executable SPA configuration representation with stable callback references.
- [ ] Load compatible compiled artifacts across fresh processes; validate missing, corrupt, incompatible, and failed reload recovery.
- [ ] Reuse unaffected configuration components on reload using dependency-aware invalidation.
- [ ] Recheck rich prompt latency and Git/Rust detector timeouts when machine I/O pressure is lower.

## Critical limit

`CompiledProgram` contains checked AST, lowered functions, VM code, and bytecode but has no persistent encoding. Startup still parses/evaluates SPA source, and `NativePromptEngine::load_named` compiles committed source to preserve callbacks. A data-only file would not meet the requested compiled-config acceptance condition, so no generated artifact is claimed.
