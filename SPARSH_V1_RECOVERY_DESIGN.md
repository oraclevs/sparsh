# Sparsh v1 recovery design

Goal: a broken configuration, package or startup hook must never be the reason you cannot get a prompt. This document describes what is implemented, the order of fallbacks, and what is **not** protected.

## Fallback ladder

Every start of `sparsh` (interactive, `-c`, `--remote-command`, stdin, login) goes through `ShellSession::load_user_config`. It picks the first rung that applies:

| # | Condition | Result |
|---|-----------|--------|
| 1 | `--safe` / `--no-config` / `SPARSH_SAFE=1` | Configuration, packages, startup hook, prompt callbacks, theme files and managed abbreviations are never read. Minimal Rust prompt `sparsh[safe] ~/dir $ `. |
| 2 | `~/.sparsh/.disabled` exists (`config disable`) | Same bypass as safe mode, persistent, prompt label `sparsh[disabled]`. |
| 3 | A leftover boot-guard file in `~/.sparsh/.boot/` whose pid is dead | An earlier start died while loading configuration. This start skips configuration (label `sparsh[no-config]`) and clears the guard, so only one start is bypassed. |
| 4 | Normal load succeeds | Active compiled generation is restored (cache hit) or the source is compiled and published as a new generation. |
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
5. Prune: keep the newest three *valid* generations plus the active one. Invalid or incomplete generations never count toward the three and are removed once older than 60 seconds. Artifacts not referenced by any kept generation are removed under the same age floor.

A failed or interrupted publish at any step leaves the previous `manifest.bin` active. Unit tests inject a write failure after 0–5 writes and check this. Low disk space is the same case: the publish returns an error, the shell prints `compiled config not saved`, and the in-memory configuration still works.

A running process never needs a file again after startup because artifacts are read whole into memory; the 60-second age floor protects the short window while another process is mid-load.

### Compatibility and validity

`config generations` marks a generation valid only when its manifest decodes, its three artifacts exist and hash correctly, and every *required input* still matches: the lock file digest and the running binary. The binary is identified by length and modification time, not content, because hashing 28 MB on every start cost about 200 ms (see the acceptance report). A new build therefore invalidates all retained generations, which is the safe direction: a generation compiled by another binary is never activated, because compiled bytecode and native ABI layouts are not promised stable between builds.

Consequence for recovery after an upgrade: if you upgrade `sparsh` and your source is also broken, there is no usable generation, so rung 6 applies (defaults) and you fix the source or use `--safe`. Rolling back across a binary change is refused with the reason shown in the `problem` column.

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
* A hung or crashing configuration during an interactive login is handled by the boot guard on the next login.

Tests that cover this: `tests/recovery.rs` (non-PTY, real binary, disposable HOME) and the PTY suites under `tests/tty/`.

## What is not protected

* **Native ABI code is not sandboxed.** A package that loads a native library runs that code in the Sparsh process. Memory corruption or `abort()` takes the whole process down. The boot guard turns a crash during loading into a bypassed *next* start; it does not prevent or contain the crash. Running optional packages in worker processes would contain more, but a separate process is still not a security boundary (same user, same files), so nothing here is a sandbox or a trust boundary.
* **A hang is not detected during load.** If a package spins forever while loading, Ctrl-C ends the process (leaving a guard, so the next start is bypassed). There is no watchdog timer on configuration load yet.
* Prompt modules already run behind per-module failure isolation and deadlines (earlier phases); callbacks that cross a process boundary must be stable named functions, because arbitrary capturing closures cannot be serialised.
* If the `sparsh` executable itself is missing, corrupt or incompatible with the OS, none of this runs.

## Independent recovery path (do this before changing your login shell)

1. Keep a second root-capable login or console that does not use sparsh, or use the provider's serial/rescue console.
2. Do not remove `/bin/sh` or `/bin/bash`; `config doctor` reports whether `/bin/sh` exists.
3. Test `ssh -t host sparsh --safe` and `ssh host 'sparsh -c true'` *before* running `chsh`.
4. If an account's shell is broken, an administrator can run `chsh -s /bin/bash user` or `usermod -s /bin/bash user`, or connect with `ssh -t user@host /bin/bash`, which bypasses the login shell when the server allows it.

The verification process never ran `chsh` and never touched authentication configuration.
