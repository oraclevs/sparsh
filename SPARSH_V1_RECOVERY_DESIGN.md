# Sparsh v1 recovery design

Goal: a broken configuration, package or startup hook must never be the reason you cannot get a prompt. This document describes what is implemented, the order of fallbacks, and what is **not** protected.

## Fallback ladder

Every start of `sparsh` (interactive, `-c`, `--remote-command`, stdin, login) goes through `ShellSession::load_user_config`. It picks the first rung that applies:

| # | Condition | Result |
|---|-----------|--------|
| 1 | `--safe` / `--no-config` / `SPARSH_SAFE=1` | Configuration, packages, startup hook, prompt callbacks, theme files and managed abbreviations are never read. Minimal Rust prompt `sparsh[safe] ~/dir $ `. |
| 2 | `~/.sparsh/.disabled` exists (`config disable`) | Same bypass as safe mode, persistent, prompt label `sparsh[disabled]`. |
| 3 | A leftover boot-guard file in `~/.sparsh/.boot/` whose pid is dead | An earlier start died while loading configuration. This start skips configuration (label `sparsh[no-config]`) and clears the guard, so only one start is bypassed. |
| 3b | The same inputs already failed to finish loading (see [Load deadline](#load-deadline-and-the-compiling-worker)) | Normal load is skipped; the next rungs apply immediately, with a notice naming when and why it failed. `reload` retries. |
| 4 | Normal load succeeds | Active compiled generation is restored (cache hit) or the source is compiled in a worker process and published as a new generation. |
| 5 | Normal load fails | The newest *other* retained generation that validates is loaded for this process (nothing on disk changes). The original error is printed first, then a notice naming the generation. |
| 6 | No retained generation loads | Built-in defaults, with a notice naming `config doctor`, `reload` and `sparsh --safe`. |

Rungs 5 and 6 still give a working shell: the error is shown and `echo`, `cd`, external commands and recovery commands work. Nothing in this ladder deletes or edits a user file.

`startup()` runs once, after configuration loads, only on rungs 4–5. A startup hook that returns an error prints the error and the shell continues. It is never removed from the user's source. The hook is skipped on rungs 1–3.

## Boot guard

`arm_boot_guard` writes `~/.sparsh/.boot/<pid>` before configuration loads and `finish_startup` removes it once configuration **and** the startup hook are done (interactive) or once configuration has loaded (`-c`, stdin). A guard whose process no longer exists means that start crashed, aborted (for example inside native ABI code) or was killed during loading. The next start bypasses configuration once (rung 3) and says why.

Known false positive: an ssh session dropped, or a shell killed with SIGKILL, in the middle of a slow load also leaves a guard. The cost is one start without configuration plus a notice; `config doctor` explains it.

The guard directory is not created when `~/.sparsh` does not exist.

## Compiled generations

Layout of `~/.sparsh/.compiled/`:

```
manifest.bin          active generation (byte copy of gen-<id>.bin)
gen-00000007.bin      one manifest per retained generation
program-<sha>.bin     content-addressed artifacts, shared between generations
session-<sha>.bin
config-<sha>.bin
.lock                 flock serialising publish and rollback
```

Each manifest records: generation id (monotonic), creation time, format and compiler/Bitcode version, content id, artifact digests, every tracked input with its digest (config source, imported package sources, package lock, the sparsh binary), the package-lock digest (required package identities), the prompt profile and theme at publish time, and the source identity (`path@digest`). Every artifact is wrapped in an envelope with magic, kind, generation id, compatibility digest, length and SHA-256, checked before Bitcode decoding.

Publishing (`reload`, first start, `abbr`/`pkg` changes) happens in this order, under the lock:

1. Compile and evaluate the candidate in memory. A failure here changes nothing on disk.
2. Write missing artifacts atomically (temp file, fsync, rename, directory fsync).
3. If an identical generation is already retained, reuse its slot (an unchanged `reload` never evicts a rollback point).
4. Write `gen-<id>.bin`, then swap `manifest.bin` — that rename is the commit point.
5. Prune: keep the newest three *valid* generations plus the active one.  Artifacts not referenced by any kept generation are removed under the same age floor.

A failed or interrupted publish at any step leaves the previous `manifest.bin` active. Unit tests inject a write failure after 0–5 writes and check this. Low disk space is the same case: the publish returns an error, the shell prints `compiled config not saved`, and the in-memory configuration still works.

A running process never needs a file again after startup because artifacts are read whole into memory; the 60-second age floor protects the short window while another process is mid-load.

### Compatibility and validity

A generation is valid when its manifest decodes, its three artifacts exist and hash correctly, the package lock still matches, and it was written by a compatible **Spar runtime**.

Runtime compatibility is not a property of the executable file. `build.rs` hashes the sources of the Spar family (the compiler and runtime crates, the process and command crates, SCOC and the native ABI crates) and the `rustc` version into `RUNTIME_ID`, and that id, the Bitcode version and a manual `COMPAT_EPOCH` go into the compatibility field of every artifact envelope. The envelope is checked before any Bitcode decoding. Consequences:

* A rebuilt or reinstalled `sparsh` whose Spar sources are unchanged keeps every retained generation, whatever its size or modification time (tested by running a copy of the binary from another path).
* Any change to the Spar compiler or runtime gives a new id, so older bytes are never decoded: `config generations` shows `written by a different Spar runtime build, so it is not decoded`, and rollback to it is refused.
* Replacing the executable does not need a 28 MB hash at start-up (that cost about 140 ms before). Reading the id is a constant.
* Changing what sparsh itself expects from a compiled configuration, without touching Spar, means bumping `COMPAT_EPOCH` in `compiled_config.rs`. A configuration that merely fails to convert into `SparshConfig` falls back to compiling the source (`compiled config unavailable: ...`).

If you upgrade and the new runtime differs, and your source is also broken, there is no usable generation: rung 6 (defaults) applies, and you fix the source or use `--safe`.

### Source drift and pinned rollback

Starts never recompile changed sources; `reload` does. So a rollback is *pinned* simply by being the active generation, and it stays in effect for every later start, including a start made after the source was edited and broken. `config status` states this plainly:

| Row | Meaning |
|-----|---------|
| `active generation`, `active created` | which generation the next start loads and when it was written |
| `active usable by this build` | `yes`, or why not (different runtime, lock changed, damaged artifact) |
| `pinned (rolled back)` | `yes: generation N is active but M is newer` when a newer generation exists |
| `source vs active` | `unchanged since generation N` or `changed since generation N: files` |
| `needs repair` | `yes: ...` when the current inputs did not finish loading on an earlier start |
| `runtime id` | the compatibility id of this build |

A pinned generation is left only by an explicit `reload` (or an `abbr`/`pkg` change, which reloads) that compiles successfully, which publishes a new generation. A `reload` of a broken source fails and keeps the pin.

## `config` command

| Command | Effect |
|---------|--------|
| `config` / `config status` | state (loaded / safe mode / disabled / bypassed), root, source, cache result, active generation, retained and usable counts |
| `config generations` | table: generation, active, valid, created, profile, theme, source, problem |
| `config rollback` | activate the newest valid generation older than the active one |
| `config rollback ID` | activate any retained valid generation, including a newer one (roll forward) |
| `config disable` / `config enable` | create / remove `~/.sparsh/.disabled`; effective on the next start |
| `config doctor [--compile\|--no-compile]` | static checks, plus compiling the source without publishing. In safe mode the compile step is skipped unless `--compile` is given, because it executes user code. |

`config` is handled by the session so it works with no user code loaded. Inside a command list or a function body it falls back to a registered builtin that prints plain text.

### Source versus compiled state

Rollback swaps which **compiled** generation is active. It never reads, writes or restores `config.spar`, module files or the package manifest. After `config rollback` the newer source is still on disk; the next start loads the rolled-back generation because starts do not recompile changed sources. An explicit `reload` (or `abbr`/`pkg` change) recompiles the current source and publishes it as a new generation, which ends the rollback. If you want the rollback to be permanent, put the source back (use version control; Sparsh does not keep source backups).

In safe mode or with configuration disabled, `config rollback` swaps the pointer and says it applies on the next normal start. Outside those modes it also reloads the running shell.

## SSH and login-shell behaviour

* An interactive login shell started by `sshd` is `argv[0] = "-sparsh"` with no arguments; this is recognised as a login shell. `sparsh --login` is the explicit form.
* `ssh host cmd` runs `sparsh -c cmd`. Configuration problems print to **stderr** only, so a command's stdout is unaffected and the exit status is the command's status.
* `ssh -t host sparsh --safe` (or `SPARSH_SAFE=1`) always works even when the login shell's configuration is broken.
* A hung configuration during login is killed at the deadline (worker or watchdog restart), the shell continues with a retained generation or defaults, and the next login skips the known-bad inputs. A crashed one is handled by the boot guard on the next login.

Tests that cover this: `tests/recovery.rs`, `tests/config_watchdog.rs`, `tests/rollback.rs` (non-PTY, real binary, disposable HOME) and the PTY suites under `tests/tty/`, including `ssh_recovery.py`.

## Load deadline and the compiling worker

Two mechanisms, because they cover different failures.

**Compiling in a worker process.** Compiling a configuration runs user-controlled code: module initialisation and `configuration()`. When the start has no usable generation (first run, upgrade, corruption) or the user runs `reload`, the shell starts `sparsh --config-worker` in its own process group. The worker compiles, validates and publishes the generation under the store lock; the shell waits up to `SPARSH_CONFIG_TIMEOUT_SECS` (default 20) and then restores what the worker published, exactly as any later start would. Exit status is the whole protocol:

| Worker result | Shell does |
|---------------|------------|
| status 0 and the line `sparsh-config-worker/1 published` | restore the new generation |
| status 10 (the configuration is wrong) | compile in-process to show the normal error; the worker already proved it terminates |
| status 11 (could not save, for example a full disk) | compile in-process; the in-memory configuration still works |
| deadline passed | `SIGKILL` the worker's process group (so anything it spawned goes too), reap it, report `timed out` |
| crash, other status, signal, malformed answer | report the status or signal and the last stderr line |

A timeout or crash is never retried. At start-up it also records a *failed-load marker* in `~/.sparsh/.failed/<fingerprint>`, where the fingerprint is the path, length and modification time of the sources, lock and active manifest plus the runtime id. The next start with the same fingerprint skips the compile and goes straight to a retained generation or the defaults, so a hanging configuration costs one deadline, not one per login. Editing the source changes the fingerprint; `reload` ignores markers and a successful `reload` clears them. A `reload` that fails or times out inside a running shell changes nothing in that shell. `config status` shows `needs repair`, and `config doctor` shows the last recorded failure.

**Start-up deadline (watchdog).** A thread timer covers everything between the first config read and the end of loading, including restoring a stored generation and native package initialisation, which no worker covers. When it expires (twice the worker deadline plus 5 s) it records the marker and replaces the process with a fresh `sparsh` (`exec`, same argv\[0\] and arguments, so a login shell stays a login shell). `exec` removes a thread stuck in a loop, a blocking read or native code, which cannot be interrupted from the inside. The new process sees the marker and falls back. If it hangs again, a counter in the environment stops a second restart and configuration is skipped. At most two restarts per login, so there is no loop. A notice appears after 3 s ("still loading configuration (phase)").

The deadline ends when configuration has loaded. The startup hook is **not** covered by it: it legitimately runs commands of unknown length. A hook that hangs is stopped with Ctrl-C and leaves a boot guard, so the next start skips configuration once.

Phases the deadline names: preparing the configuration directory, restoring a generation, compiling in a worker, evaluating, compiling, applying, saving.

## What is not protected

* **Native ABI code is not sandboxed.** A package that loads a native library runs that code in the Sparsh process. Memory corruption or `abort()` takes the process down; the boot guard turns the crash into a bypassed *next* start. Compiling happens in a worker, so a crash *while compiling* is contained, but a crash in a package while a stored generation is restored or while prompt callbacks run is not. A separate process is still not a security boundary: same user, same files. Nothing here is a sandbox or a trust boundary.
* **Children of the configuration.** When the watchdog restarts the shell, a program that the stuck configuration had started in the shell's own process group keeps running; only the worker path kills a whole group.
* **The startup hook** is not under a deadline (above).
* Prompt modules already run behind per-module failure isolation and deadlines (earlier phases); callbacks that cross a process boundary must be stable named functions, because arbitrary capturing closures cannot be serialised.
* If the `sparsh` executable itself is missing, corrupt or incompatible with the OS, none of this runs.

## Independent recovery path (do this before changing your login shell)

1. Keep a second root-capable login or console that does not use sparsh, or use the provider's serial/rescue console.
2. Do not remove `/bin/sh` or `/bin/bash`; `config doctor` reports whether `/bin/sh` exists.
3. Test `ssh -t host sparsh --safe` and `ssh host 'sparsh -c true'` *before* running `chsh`.
4. If an account's shell is broken, an administrator can run `chsh -s /bin/bash user` or `usermod -s /bin/bash user`, or connect with `ssh -t user@host /bin/bash`, which bypasses the login shell when the server allows it.

The verification process never ran `chsh` and never touched authentication configuration.
