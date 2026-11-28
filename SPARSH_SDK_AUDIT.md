# Sparsh SDK audit

Checked against the current source and installed shell on 2026-10-11.

- Public SDK: `sparsh/src/lib.spar` in SparLibs exports shell settings, themes, and native prompt structs. `SparshConfig` has ten optional sections. The Rust decoder starts with concrete defaults; an absent section preserves those defaults. Theme style options also express inheritance, so they need separate treatment.
- Defaults: Rust supplies history (10,000 entries, deduplication), completion, prompt, and shell defaults. SPA constructors expose options for history and completion even where the decoder has an ordinary default. Replacing a missing collection with `[]` is safe only when that collection does not mean inherit.
- Registration: the user's `promptConfig()` imports `sparshPrompts()`, `sparshPromptModules()`, and `sparshPromptThemes()` from `sparsh-prompts`. `NativePromptEngine` parses the registry, checks duplicate profile names, and derives active modules from layouts with no explicit enabled list.
- Commands: `prompt list/current/use/save/preview` and theme list/current/use/preview are handled in the interactive editor. `prompt save` writes `.sparsh/src/.generated/prompt-profile`. No profile command hierarchy or persistent theme selection exists.
- Help: builtin `help` consults `BuiltinRegistry`. Interactive prompt dispatch is outside that registry, so `help prompt` fails. Prompt completion has a separate hard-coded list and omits profile commands.
- Prompt package: `sparsh-prompts` has ten exported profile values, module registry, and themes. Profiles use the SDK layout builders. Its module settings remain package defaults; there is no typed override API.
- Compiled configuration: startup compiles SPA source; `NativePromptEngine::load` calls `Session::compile_committed()` to retain callbacks. `.generated` contains completion and theme files, but no serialized compiled shell configuration. Current `CompiledProgram` has no persistent encoding.
- Documentation/tests: `PROMPT_API.md`, `README.md`, Phase 5 tracker, package tests, core tests, and PTY tests exist. Current tests cover legacy prompt commands. They do not prove compiled startup.

User data: configuration backup exists at `~/.sparsh/backup-before-phase5-2026-10-11.tar`. The personal `sparshscripts` package is outside this work. Existing working trees contain extensive unrelated changes and must be preserved.

## Result on 2026-10-12

The official SDK now defaults ordinary collection fields to `[]`, history to `SparshHistory()`, and completion to `SparshCompletion()`. `prompt` and `theme` remain optional because absence has distinct meaning. The root prompt field names the active native factory through `nativeFactory`; the prior `promptConfig()` path remains for existing configs. Official detector rules now use typed builders and flatten only at the detector boundary. The installed `spar-ls` returned zero diagnostics for the migrated live config after these changes, matching `spar check`.

Executable snapshot persistence remains absent. `CompiledProgram` contains callback-capable AST/lowered state plus VM and universal bytecode, but the SPA runtime exposes no stable serialization format. This is a required architectural follow-up, not a generated-theme artifact.
