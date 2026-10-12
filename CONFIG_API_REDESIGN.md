# Sparsh configuration API audit and redesign

## Current public contract

`/home/occ/Projects/Spar/SparLibs/sparsh/src/lib.spar` exports 44 configuration structs. The first group covers aliases, abbreviations, environment, legacy prompt, history, completion, keybindings, `SparshConfig`, and shell UI theme. The second group covers native prompt context, segments, detector rules, modules, indexed layout nodes, styles, themes, profiles, and `SparshNativePrompt`.

Top-level `SparshConfig` uses `Option` for every section. Its Rust decoder treats absence as leave-default and validates each field softly. Keep these option fields until the decoder's merge semantics and existing community consumers are inventoried. Theme style `Option<bool>` means inherit versus explicit true or false; replacing it with `bool` would lose inheritance. A clear/reset state needs an explicit override type if introduced.

Native prompt currently takes `modules: List<SparshPromptModule>`, `enabled: List<str>`, `themes`, `themeOverrides`, `profiles`, and `activeProfile`. Each profile requires a theme name and repeats an enabled ID list. Layouts are flat postorder `SparshPromptLayoutNode` lists with string `kind`, string `value`, and numeric child indexes. Rust `parse_layout` validates that child indexes point backward, bounds nodes at 256, and rejects unknown kinds. `select_profile` resolves enabled IDs and a theme by name; layout module IDs must also be enabled. This is why authoring repeats module IDs.

Official `sparsh-themes` (0.3.3) depends on SDK `sparsh` (0.1.0). Official `sparsh-detectors` (0.2.0) exports module factory functions. User config imports both and keeps five hand-authored profiles in `modules/prompt_profiles.spar`; active profile is `modern-minimal`. `prompt list/current/use/save/preview` already exist. Saved state location reported by Phase 4 is `~/.sparsh/src/.generated/prompt-profile`; verify against current implementation before changing it.

## Proposed authoring contract

1. Keep existing flat node type as the internal and compatibility format. Add SDK layout functions that return a list of nodes in postorder and offset child indexes when joining fragments. SPA lists and functions exist; recursive exported structs and variadic syntax need compiler proof before use. A layout fragment can carry both nodes and its root index. Expose `module`, `row`, `column`, `conditional`, `left`, `right`, `text`, `separator`, `spacer`, and `fill` only where renderer semantics exist. Make module functions accept `SparshPromptModule` values and derive ID from `module.id`.
2. Let a profile supply layout plus optional explicit module overrides. Derive active modules from unique module nodes and conditional references; resolve each ID once. Preserve legacy `enabled` when supplied. Reject unknown module references and contradictory placement. Maintain stable module order from layout traversal.
3. Give profile a theme reference or theme name that can be overridden independently. Theme definitions contain presentation only; profile owns layout, marker placement, and modules. Existing mixed theme fields require a migration layer.
4. Convert closed string choices to SPA enums after a compiler fixture confirms enum values pass through the `promptConfig()` runtime path. Candidates: layout kind, module execution policy, detector match policy, alignment, placement. Keep module IDs, file paths, palette keys, and user text as strings.
5. Give concrete fields defaults where absence has no meaning. Keep `Option` for inherited theme fields, absent sections, callbacks, and settings where absence differs from an explicit value. Avoid mass replacement of `Option` because it changes existing source and merge behavior.

## Migration and compatibility

Before: `SparshPromptLayoutNode(kind: "module", value: "sparsh-detectors/git")` plus `enabled: ["sparsh-detectors/git"]`.

Target: a layout builder takes `gitModule()` directly; enabled modules derive from layout. Keep indexed node decoding until official packages and known consumers have migrated. A package version bump and before/after examples must accompany any field type change. Existing `SparshPromptTheme` and `SparshPromptStyle` constructors must remain valid through the transition.

## Runtime constraint

Native prompt modules carry `render` functions and optional detector callbacks. `NativePromptEngine::load` evaluates `promptConfig()` and reads these callable values. A serialized Rust configuration record cannot restore those functions by itself. Persistent compilation requires an executable SPA representation with stable callback references or a fallback that still initializes callbacks from source. Measure this before promising cached startup.

## Phase 5 implementation to date

The SDK now provides `SparshPromptLayout` and `promptModule`, `promptText`, `promptSeparator`, `promptSpacer`, `promptFill`, `promptRow`, `promptColumn`, `promptConditional`, `promptLeft`, `promptRight`, and `promptNodes`. Builders copy child nodes and offset their indexes, then append a parent node. `promptModule` and `promptConditional` take a `SparshPromptModule` value, so authoring avoids literal module IDs. Existing `SparshPromptLayoutNode` fields remain unchanged for compatibility.

The Rust loader derives a stable unique module list from layout module and conditional nodes, followed by right modules, only when a profile or base prompt has a nonempty layout and an empty `enabled` list. An explicit `enabled` list retains its existing behavior and validation. Existing profiles continue to compile. SDK package test and focused Rust tests cover nested offsets and duplicate module references.

The new `sparsh-prompts` package exposes `sparshPrompts()`, `sparshPromptModules()`, and `sparshPromptThemes()` for use inside `promptConfig()`. Its ten profiles have distinct layouts and leave `enabled` empty. Runtime function exports must be called after package initialization; top-level variables that call imported detector factories failed with unresolved callback references in current SPA.

The installed user configuration now imports these functions from `modules/prompt_profiles.spar`, preserving active `modern-minimal` and its monochrome prompt theme. A durable pre-migration backup is at `~/.sparsh/backup-before-phase5-2026-10-11.tar`. The rest of `config.spar` and the user's `sparshscripts` package were not changed.

This is an additive migration stage. Closed string fields, broad default changes, theme override representation, persistent compiled artifacts, and independent prompt theme selection still require design and implementation. `CompiledProgram` contains a checked AST, symbol table, imported modules, lowered functions, and two bytecode forms; it has no persistent serialization API. `Session::compile_committed()` compiles the committed source again for native prompt callbacks. A data-only snapshot cannot restore those callbacks or satisfy the cached startup requirement.

## Stabilization update (2026-10-12)

The public SDK now has concrete defaults for ordinary lists, history, and completion. Typed detector-rule builders generate the flat internal representation. The root `SparshConfig.prompt.nativeFactory` selects a named SPA factory; legacy `promptConfig()` remains compatible. Prompt profile and theme selection are independently available through the installed shell. Persistent executable configuration snapshots and further closed-choice typing remain open; see `SPARSH_STABILIZATION_TASKS.md`.
