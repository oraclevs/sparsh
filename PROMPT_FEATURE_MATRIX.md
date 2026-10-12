# Native prompt feature matrix

Verified status on 2026-10-11. These entries describe the native SPA prompt.

| Capability | Status | Evidence or limit |
| --- | --- | --- |
| SPA package modules | Complete | `promptConfig()` imports public package values and runs enabled IDs only. |
| Declarative detection | Complete | File, directory, glob, extension, environment, executable, platform, Git, and nested boolean rules have bounded traversal. |
| Shell context | Partial | Status, duration, paths, dimensions, jobs, user, host, editor mode, SSH, repository and project roots are available; previous command identity and terminal capability model are not. |
| Nested left/right layouts | Partial | Postorder layout tree, multiline content, fill, and collision handling have unit and PTY coverage. Other formatting controls remain absent. |
| Theme inheritance, palettes, and named styles | Complete | Parent themes, typed overrides, style inheritance, palette lookup, validation, and missing segment style fallback. |
| Five official native themes | Complete | Minimal, Gruvbox, Catppuccin, Powerline, and Monochrome are SPA theme values. |
| Theme list, current, use, preview | Complete | Registered themes can switch for the session; preview uses sample data and the real renderer without running callbacks or changing the active theme. |
| Five selectable prompt profiles | Complete | SPA profiles define enabled modules, layouts, markers, and theme references. Live PTY switching, preview, save, and restart were exercised. |
| Git snapshot | Partial | NUL-delimited porcelain v2 handles branches, changes, upstream, stash, operations, worktrees, bare repositories, and changed submodules. Git runs once per enabled module redraw with no module cache. A 500 ms command deadline and 64 KiB status cap can hide data in slow or large repositories. |
| Language and environment modules | Partial | Official local detectors are available; they do not cover every toolchain or remote context. |
| Module cache | Partial | TTL, watched metadata, and `prompt cache clear` work. Recursive rules rescan. Git disables caching to refresh external changes; no shared cross-package snapshot API exists. |
| Prompt diagnostics | Partial | `status`, `modules`, `inspect`, `timings`, `doctor`, `reload`, and cache controls report known state, including callback mode and effective access limits. Module timings omit full shell and terminal redraw. |
| Trusted callback failure handling | Complete | Callback errors hide a module and leave the REPL usable; official subprocess calls use deadlines and output limits. |
| Isolated callback execution | Partial | Explicit isolated modules run in a reused Linux worker with a verified wall deadline, kill/reap, crash recovery, read-only host mount, and network namespace. Host files remain readable; trusted callbacks have no hard limit. |
| Full prompt performance characterization | Partial | Release and debug PTY startup/redraw and command latency measurements are in `PROMPT_PHASE3_PERFORMANCE.md`; large repositories and varied host loads remain unmeasured. |
| Community package integration | Complete | Existing third-party detector fixture imports through the public SDK and is exercised by PTY coverage. |

## Module audit

This table describes the official `sparsh-detectors` package, not every possible community module. “Implemented” means a factory exists; the package-wide test covers only seven factories, so untested factories are marked separately.

| Category | Implemented and tested | Implemented, coverage incomplete | Missing or incomplete |
| --- | --- | --- | --- |
| Shell and system | Directory, exit status, duration, jobs, Git | User, hostname, UTC time, OS, editor mode | Local time, SSH, shell level, battery, memory, local IP, privilege status |
| Languages and tools | Python, Flutter | Rust, Node, Go, Dart, Java, C/C++, Ruby, PHP, Zig, Deno, Bun | Kotlin, Swift, Lua, .NET and other toolchains |
| Local environments | None in the package-wide test | Virtualenv, Conda, NVM, Nix, container, Docker context, Kubernetes context | direnv, mise, Kubernetes namespace |
| Cloud and infrastructure | AWS profile/region, Terraform/OpenTofu workspace | Kubernetes context | Azure context, Google Cloud project, Helm |
| Version control | Git | None | Mercurial |

Git also has dedicated repository scenario tests. “Missing” records absence from the official package, not a decision to implement every possible module. There is no evidence yet that other source control providers are needed. The package's time module reports UTC. Existing Kubernetes context detection should be extended for namespace rather than duplicated.

## Formatting audit

| Capability | Status | Current behavior or gap |
| --- | --- | --- |
| Conditional groups and nested layouts | Implemented and tested | Postorder nodes and conditional visibility are supported. |
| Named palettes, styles, icons, ASCII fallback | Implemented and tested | Rust renderer resolves styles and clips graphemes. |
| Left/right and multiline prompts | Implemented and tested | Right prompt occupies one line and hides on collision. |
| Fill | Implemented and tested | One fill per line consumes the remaining columns after fixed content; narrow and wide layouts have unit and PTY coverage. |
| Module format strings and optional variables | Missing | Modules return structured segments instead. |
| Path substitution, repository-relative directory, truncation strategies | Missing | Directory module currently displays basename or `~`. |
| Dynamic style selection and version formatting | Missing | Module callbacks choose segments; no shared formatter exists. |
| Transient prompt | Missing | No native prompt API for it. |

The renderer owns terminal widths and ANSI output. Callback text and theme strings pass core terminal-control validation before rendering.
