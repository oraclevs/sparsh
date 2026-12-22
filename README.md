# Sparsh

Sparsh is an interactive Unix shell built on the [Spar](https://github.com/oraclevs/spar) programming language. Spar programs can define functions and typed values for shell configuration and command execution:

```spar
fn build(profile: string) -> ShellResult<int, string> {
    cargo build --profile "${profile}";
    return ok(value: 0);
};

build(profile: "release")
```

Bare words still run commands like any shell. The difference shows up the moment you want a function, a typed config, or a structured `ls` you can actually query.

- `spar` is the language, compiler, and runtime.
- `spar-command` is the neutral command-plan representation.
- `spar-process` owns Unix process execution primitives.
- `sparsh` (this repo) is the interactive shell and persistent Spar session.

Spar never depends on Sparsh. Sparsh uses Spar, `spar-command`, and `spar-process` as libraries — native Spar shell syntax is never silently translated to Bash/Zsh/Fish.

## Beta source installer

The [source installer](install-from-source.sh) checks for Rust, Cargo, Git, and a C compiler, clones the toolchain and [Spar libraries](https://github.com/oraclevs/spar-libraries), then builds and installs the binaries and libraries. See [release instructions](RELEASE.md) for the command and install paths, and [migration notes](MIGRATION_BETA.md) for configuration and pipeline changes.

## Build

Keep the sibling repositories together because the workspaces use path
dependencies:

```text
project/
  spar/
  spar-command/
  spar-process/
  scoc/
  spar-native-sys/
  spar-native-macros/
  spar-native/
  spar-ls/
  spar-libraries/
  sparsh/
```

Use the matching public `beta-2026-12` source for Spar, Sparsh, spar-ls, spar-process, and spar-libraries; the source installer currently uses `main` for spar-command and SCOC. Copy all three crates from `spar-libraries/sdk/` to sibling directories when running the full Spar test suite. The [source installer](install-from-source.sh) builds the binaries and copies the SDK crate needed for the build.

Then:

```sh
cd sparsh
cargo build --release --locked
./target/release/sparsh --version
```

## Command-first interactive model

Bare words are shell commands. Explicit call syntax is Spar:

```text
git status       # external command / builtin / alias resolution
build()          # Spar function call
build            # command named "build", never an implicit function call
```

A direct Spar call to a function returning `ShellResult<T, E>` runs the
commands in its body and yields the result:

```spar
fn build(profile: string) -> ShellResult<int, string> {
    cargo build --profile "${profile}";
    return ok(value: 0);
};

build(profile: "release")
var result: ShellResult<int, string> = build(profile: "release");
```

Spar variables and environment variables remain different namespaces:

```spar
var name: string = "Ada";
echo "${name}";       // Spar expression interpolation
```

```text
export NAME=Ada
echo "$NAME"         # shell environment shorthand
```

## Mixing commands and Spar

Each statement in a submission is classified on its own, so commands and Spar
can share a line:

```text
echo hi; var a: int = 2; a + 1
```

This runs the command, declares `a` and prints `3`. Commands also run inside
blocks: `if true { echo yes }` and `for i in [1, 2] { echo n${i} }`.

A variable that shares a name with a command wins. After
`var ls: List<int> = [1, 2]`, `ls` prints the list. Write `~ ls` to run the
command. Commands joined with `;`, `&&`, `||` or `|` stay one shell command
group. `~` followed by a space marks a statement as a shell command anywhere,
including inside plain Spar functions.

## Command input and redirection

Sparsh accepts backslash-newline continuation, escaped shell arguments, `<`, `>`, `>>`, and here-documents for commands. A here-document is passed to the command on standard input; its body is not parsed as Spar.

```text
find ~/Pictures -type f \( -iname '*.jpg' -o -iname '*.png' \) | head -n1
cat <<'END' > sample.txt
one line
END
```

Use a Spar declaration to store a command result:

```spar
var img: string = $(find ~/Pictures -type f \( -iname '*.jpg' -o -iname '*.png' \) | head -n1);
echo "${img}";
```

`IMG=...` on its own is Bash assignment syntax; Sparsh uses `var` for persistent values. Here-document bodies are passed literally, with or without quotes around the marker. An unfinished marker keeps the interactive prompt open for more input.

## Native Sparsh builtins

The practical stateful/interactive builtin set is owned by Sparsh itself:

```text
cd pwd dirs pushd popd
alias unalias
export unset path hash
type which command builtin
jobs fg bg wait disown kill
history stealth
echo printf read
umask ulimit
source . deactivate reload
exec logout
help repl exit
```

Utilities such as `chmod`, `mkdir`, `touch`, `cp`, `mv`, `rm`, `cat`, `grep`,
`head`, `tail`, `find`, `eza`, `git`, and `cargo` stay external programs and are
resolved through PATH.

Examples:

```text
cd ~/Projects
export EDITOR=nvim
alias gs = git status
printf "one\ntwo\n" | grep two
sleep 30 &
jobs
fg %1
history 20
help source
```

`cd -s` saves the current directory under its basename. Use `cd -s NAME` to
choose a name, `cd --list` to see bookmarks, `cd --saved NAME` to open one,
and `cd --forget NAME` to remove it. `cd NAME` opens a relative directory
first, then a saved bookmark with that name. `cd -` returns to the previous
directory. Bookmarks are saved only on request. `cd --migrate-z` imports old
explicit `z` aliases and keeps the old data.

Stateful builtins used as pipeline stages operate on isolated shell-service
state, so `cd /tmp | cat` or `export FOO=x | cat` cannot mutate the parent
interactive session.

## Functions in native pipelines

An explicit Spar function call may be a native pipeline stage when it returns
`ShellResult<T, E>`:

```spar
fn readLog(file: string) -> ShellResult<int, string> {
    cat "${file}";
    return ok(value: 0);
};
```

```text
readLog(file: "server.log") | grep error | head -n 10
```

A function's `println` output also reaches the next pipeline stage. Commands in a
`ShellResult` function body run as the command stage; neither its return value
nor its exit status is added to standard output.

For functions that produce pipeline data, return `ShellResult<T, E>`. Bare command
lines in the body run when the function is called. The value in `ok(value: ...)`
becomes the pipeline input: strings are sent as text and records are encoded
as JSON. `err(error: ...)` writes to standard error and stops the pipeline
with a nonzero status. A `ShellResult` value also supports `Result` methods
such as `isOk()` and `unwrap()`. Printing inside the function is a side
effect; it does not supply pipeline input.

```spar
export struct Data { name: string = "Ada"; age: int = 33; };

fn getProfile() -> ShellResult<Data, string> {
    echo preparing;
    return ok(value: Data());
};

fn missingProfile() -> ShellResult<Data, string> {
    return err(error: "profile unavailable");
};
```

```text
getProfile() | to json
_ | to json
missingProfile() | to json | cat
```

A `ShellResult` function is useful when a function runs a command whose output
should be piped. `from record` is not a codec. Sparsh
accepts `json`, `jsonl`, `csv`, `tsv`, `lines`, `yaml`,
`toml`, and `text`.

## Configuration: `$XDG_CONFIG_HOME/sparsh/config.spar`

Sparsh loads one config entry point from `$XDG_CONFIG_HOME/sparsh/config.spar`
(`~/.config/sparsh/config.spar` when `XDG_CONFIG_HOME` is unset). The directory
is a Spar package:

```text
$XDG_CONFIG_HOME/sparsh/
  SparManifest.spar        manifest (name, entry, dependencies)
  SparLock.spar            generated lockfile
  config.spar              loaded automatically
  functions.spar           imported only if config.spar uses it
```

The V1 development build uses `fn configure() -> ShellConfig` from one
first-party `sparsh` package. A new installation gets this minimal typed config:

```spar
use pkg sparsh::ShellConfig;

fn configure() -> ShellConfig {
    return ShellConfig();
};
```

Prompt, theme, detectors and settings have independent defaults. A custom
layout can be selected without replacing theme colors:

```spar
use pkg sparsh::{ ShellConfig, PromptConfig, PromptLayout };

fn configure() -> ShellConfig {
    return ShellConfig().withPrompt(
        prompt: PromptConfig().withLayout(layout: PromptLayout.compact()),
    );
};
```

To move an older `~/.sparsh` tree, run `config migrate`.
Migration copies and validates it before activation; the legacy tree remains
in place. Source written for older compiler syntax must be updated before it
can pass validation. `config doctor` shows load errors, and `reload` applies a
validated candidate without replacing the current config on failure. Generated
config artifacts live in `$XDG_CACHE_HOME/sparsh`; persistent state lives in
`$XDG_STATE_HOME/sparsh`.

### Dependencies and `pkg`

Add packages from GitHub or a local path and import them from your config, the
prompt, or scripts:

```text
pkg add myTools github:owner/my-tools@1.0.0
pkg add local path:../my-local-tools
pkg tree
pkg install [--offline]
pkg update [alias]
pkg remove myTools
```

```spar
use pkg myTools::{ dismantler };
```

Aliases are identifiers (letters, digits, underscores). Requests are
`github:owner/repo@1.4.0`, `github:owner/repo#branch-or-commit`, or
`path:../local-dir`. `pkg` runs against `$XDG_CONFIG_HOME/sparsh` from any directory and
reloads the running session, so a new dependency can be imported immediately.
Startup and imports never use the network: they read the lockfile and the
global package store only. If a locked package is missing, run `pkg install`. Sparsh does not inject a hidden
configuration type package. Public configuration types are normal Spar source
in the first-party `sparsh` package when that dependency is installed.

Older Sparsh 2.0 configurations used `SparshConfig` and a wire function. That
format remains a migration input in this development build:

```spar
use pkg sparsh::config::{SparshConfig};
use pkg sparsh::compile::{compile};

fn configure() -> SparshConfig {
    return SparshConfig();
};

fn sparshConfigWire(config: SparshConfig) -> Record {
    return compile(config: config);
};
```

Spar checks the returned type. `sparshConfigWire` converts SDK prompt and theme
values to the shell's validated configuration format.

### Custom themes

Write a theme as an ordinary Spar module. [theme.spar](examples/theme.spar)
builds a typed `Theme` and uses `Color.fromHex` to set the accent. Put it beside
`config.spar`, then import its exported function:

```spar
use pkg sparsh::ShellConfig;
use mod theme::{ mineTheme };

fn configure() -> ShellConfig {
    return ShellConfig.default().withTheme(theme: mineTheme());
};
```

The complete pair is in [config.spar](examples/config.spar) and
[theme.spar](examples/theme.spar). The V1 theme changes colors only; the layout
stays in `PromptConfig`. After editing, run `reload`.

With typed V1 configuration, select themes in `config.spar` or use `prompt theme set NAME`; `theme set` and `theme import` reject changes to that configuration. For legacy configuration or `--no-config`, theme commands write generated overrides to
`$XDG_STATE_HOME/sparsh/theme.generated.spar`, never to your theme module. If
`XDG_STATE_HOME` is unset, the state file is
`~/.local/state/sparsh/theme.generated.spar`.

### Terminal capabilities

The first-party package exposes `TerminalCapabilities.current()` for Spar code
that needs the current process's color depth and terminal size. It honors
`NO_COLOR`, reads dimensions through the bundled terminal API, and uses 80 by 24
when a terminal reports zero dimensions. It does not send a terminal response
query. A config worker may have redirected stdout, so its result describes that
worker rather than the interactive editor. `StyledText.resolve` turns a
semantic color role and a `Theme` into a typed terminal span; the native shell
owns the escape sequences.

In legacy configuration or `--no-config`, `theme set wallpaper` reads the focused Hyprland display through Noctalia or
hyprpaper. If there is no focused display, it asks those providers for their
default image. Use `theme set wallpaper FILE` for an explicit image, or
`theme set wallpaper --monitor CONNECTOR` to follow one display. The shell
checks for changes in the background between commands and applies new colors
on a later prompt. If it cannot read a replacement image, it keeps the last
valid colors.

The rc file is ordinary Spar. Normal functions can live in `functions.spar` and
be selectively imported. `reload` builds a candidate session/configuration and
only swaps it into the live shell when parsing, resolving, type checking,
evaluation, and Sparsh validation all succeed.

Sparsh has one startup mechanism: an optional normal Spar function named
`startup`. It runs once for interactive/login shells after the interactive
editor is initialized and before the first prompt. If it returns `shell`, that
shell plan executes in the same persistent `ShellSession` as commands entered
later. For example:

```spar
fn startup() -> ShellResult<int, string> {
    nitch;
    return ok(value: 0);
};
```

There is intentionally no `startup.commands` config field. Static environment
configuration belongs in `environment`; imperative or dynamically computed
startup work belongs in `startup()`. The startup hook is not run for `sparsh -c`, remote commands, or piped
noninteractive stdin. Each new interactive process runs its own hook once.
Configuration compilation, prompt redraws, theme/profile switching, and `reload`
do not run it again. Keep required startup work lightweight: long-running
commands delay the first prompt.

`environment` entries use `value` for fixed variables. `PATH` additionally
supports `prepend` and `append`, which preserve the inherited PATH, expand
`$NAME` references from the current environment, and avoid duplicate path
entries. (`${...}` is Spar's own string-interpolation syntax, so `$HOME` is the
recommended form inside environment strings.) `value` cannot be combined with
`prepend`/`append`. Environment config does not execute command substitution;
dynamic paths such as `$(npm prefix -g)/bin` should be added from `startup()`
with the native `path` builtin.

The default prompt leaves path widths unspecified. It renders the complete cwd
while it fits the actual terminal and only abbreviates components when width is
constrained. Explicit `parentLength`, `maxLastLength`, and `maxWidth` settings
override that default behavior.

Use `pkg install` after changing package dependencies, then `reload` to apply
the edited configuration.

### Moving from the earlier shell

Save the working `sparsh` binary before replacing it. The shell does not change
your login-shell setting or delete `~/.sparsh`. Run `config migrate` to copy an
older configuration into the XDG directory; validation must pass before that
copy becomes active. If the older source uses obsolete Spar syntax, update the
copy to current `use pkg` imports and either retain the compatible
`SparshConfig` contract or move to `fn configure() -> ShellConfig`; then run
`pkg install` and `reload`. `config doctor` reports the failing source when a
candidate cannot load, and `sparsh --safe` starts without user configuration.

Prompt profile, theme, and layout selections now live in the XDG state
directory. `prompt theme set NAME` changes colors and `prompt layout set NAME`
changes structure; neither rewrites `config.spar`. Directory visits are no
longer saved automatically. Use `cd -s [NAME]` for a bookmark and
`cd --migrate-z` if you want to import older saved aliases. Replace `|>` with
`|`, using `from FORMAT` or `to FORMAT` when a pipeline crosses between bytes
and Spar values; [pipeline examples](SPARSH_2_PIPELINES.md) show both directions.

To roll back an installation, restore the saved binary to its original path and
start it with the preserved `~/.sparsh` tree. Keep the saved binary and legacy
tree until your migrated config, prompt, completions, and daily commands work
in the new shell.

## Prompt v2

The default two-line prompt is width-aware. It keeps the shape of a long path by
abbreviating parent components rather than replacing the whole prefix with an
opaque ellipsis:

```text
~/Projects/Rust/spar_dev/sparsh/crates/sparsh-core
~/Pr/Ru/oc/sp/cr/sparsh-core
```

As the terminal narrows, parent components shrink further and the final
component receives the largest share of the width budget. The prompt can also
show:

```text
 main +2 ~3 ?1 !1 ↑2 ↓1
```

for branch, staged, modified, untracked, conflicts, commits ahead, and commits
behind. Previous failure status, slow-command duration, and current time are
right-aligned when space allows (customizable, see below). Optional information degrades before the cwd
becomes unreadable.

### Right prompt

The right side of the first line is `status`, then three slots you control.
`status` (`✕ 7` after a failed command, nothing after success) is always first and
is not configurable. Each slot is a template string with `{widget}` placeholders
and an optional color:

```spar
prompt = {
    right: {
        slot1: { text: "{duration}"; color: "yellow"; };
        // Nerd Font glyphs are pasted straight into the text; sparsh does not install fonts.
        slot2: { text: " {cpu}%   {ram}%"; color: "cyan"; style: ["bold"]; };
        slot3: { text: " {date:%a %d %b}   {time:%I:%M %p}"; };
        separator: "  ";
        glyphWidth: 1;
        thresholds: {
            cpu: { warn: 70; critical: 90; };
            battery: { warn: 30; critical: 15; };
        };
    };
};
```

Widgets (`{{` and `}}` write literal braces; `time`/`date` take a `strftime`
format and keep commas, other widgets take comma-separated arguments):

| Widget | Shows | Arguments |
|---|---|---|
| `{time}` | local time, default `%H:%M:%S` | `strftime` format, e.g. `{time:%I:%M %p}` |
| `{date}` | local date, default `%Y-%m-%d` | `strftime` format, e.g. `{date:%a %d %b}` |
| `{duration}` | last command's run time; hidden below `durationThresholdMs` | none |
| `{cpu}` | busy % since the previous prompt | `free` (idle %) |
| `{ram}` | used % | `free`, or a size: `used`, `avail`, `total` |
| `{disk}` | used % of the current directory's filesystem | `free`, a size (`used`, `avail`, `total`), or a path such as `/home` |
| `{battery}` | charge %; hidden with no battery | `icon` (Nerd Font glyph), `state` |
| `{load}` | 1-minute load average | `5` or `15` |
| `{uptime}` | `3d 4h`, `4h 12m` | none |
| `{user}`, `{host}` | login name, short hostname | `host:full` |
| `{jobs}` | background job count; hidden at 0 | none |

Percent widgets print the bare number, so write the `%` yourself. "Remaining
disk percentage" is `{disk:free}`. A widget with nothing to show renders empty,
and a slot whose placeholders are all empty disappears entirely (its text and
separator too), so `"  {jobs}"` leaves no stray glyph at 0 jobs.

Colors are a name (`cyan`, `lightred`, `gray`, ...), `#rrggbb` (downgraded to
256 colors unless `COLORTERM` is `truecolor`/`24bit`), or `"0"`-`"255"`. Styles
are any of `bold`, `dim`, `italic`, `underline`. `cpu`, `ram`, `disk`, `battery`
and `load` turn warning/critical colored automatically; `thresholds` overrides
the defaults (cpu 70/90, ram 80/90, disk 85/95, battery 30/15 where lower is
worse, load = cores and 2x cores). CPU, RAM, disk, battery, load and uptime are
read from `/proc` and `/sys`, so they are Linux-only for now and simply hidden
elsewhere.

When the terminal is narrow, whole slots are dropped from the right (slot3, then
slot2, slot1, and status last) before git and the path shrink. If your terminal
draws Nerd Font glyphs two cells wide, set `glyphWidth: 2`.

Without a `right` section the prompt looks exactly as before (duration and a
clock), and the older `showDuration` and `time` keys keep working; setting both
`right` and those keys makes `right` win.

**A configuration mistake never breaks the shell.** Every problem in the
`prompt` section (including the older keys) is soft: the shell starts, the rest of
your config (aliases, environment, history) still applies, and:

- a slot with a bad template, color or style is drawn as a red `✕ slotN` in its
  place while the other slots keep working;
- any other bad value falls back to its default;
- the problems are printed above the prompt once each time the config loads
  (startup and `reload`), for example:

```text
sparsh: 2 prompt config problems (the shell is unaffected)
  ✕ config.prompt.right.slot2.text: unknown widget 'cpuu'; did you mean 'cpu'?
  ✕ config.prompt.right.glyphWidth: must be between 1 and 2, got 9 (using default)
```

Errors outside the `prompt` section (Spar syntax errors, invalid aliases or
environment entries) still reject the config as before.

`NO_COLOR` disables Sparsh UI colors. External program output is never
recolored or stripped, so `eza --icons`, `bat`, `rg`, `git`, and other ANSI/
Nerd-Font-aware tools pass through unchanged.

## History and completion

Interactive editing uses Reedline with file-backed history, hints, completion,
syntax highlighting, parser-aware multiline validation, and bracketed-paste
review.

### Keybindings

Keybindings are configured in `$XDG_CONFIG_HOME/sparsh/config.spar` with the rest of Sparsh. User bindings are layered on top of Reedline/Sparsh defaults, so a matching chord overrides the default while unrelated defaults remain active. Actions are validated names rather than arbitrary closures.

```spar
keybindings: List<SparshKeybinding> = [
    { key: "ctrl+r"; action: "historySearch"; },
    { key: "alt+e"; action: "openEditor"; },
    { key: "ctrl+l"; action: "clearScreen"; }
];
```

Supported modifiers are `ctrl`, `alt`, and `shift`. Supported actions are `completion`, `historyMenu`, `historySearch`, `openEditor`, `clearScreen`, `submit`, `cancel`, `eof`, `previousHistory`, `nextHistory`, `up`, `down`, `left`, `right`, `toStart`, `toEnd`, and `pager`.

### Structured `ls` and the pager

In an interactive session a plain `ls [-a] [-l] [paths]` returns a table (`name`, `type`, `size`, `modified`; `-l` adds `mode`, `user`, `group`, `target`). Hidden files are always listed, directories come first, and `type` is one of `dir`, `file`, `exe`, `symlink`, `fifo`, `socket`, `block`, `char`. Anything more complex (pipes, globs, other flags) still runs the external `ls`, and `command ls` bypasses the table. The listing is an ordinary value, so `ls | take(5)`, `ls | to yaml` and `_ | to json` work.

Tables show 50 rows (`SPARSH_MAX_ROWS`) and encoded output 80 lines (`SPARSH_MAX_LINES`). The footer then says `type `view` to page through all of them`. `view`, or `alt+v` at the prompt, opens a full-screen pager over that result with no row, line or width limit. Table headers stay pinned and wide tables scroll sideways.

Default pager keys: `j`/`down`/`enter` line down, `k`/`up` line up, `space`/`pagedown`/`ctrl+f` page down, `b`/`pageup`/`ctrl+b` page up, `d`/`ctrl+d` and `u`/`ctrl+u` half pages, `g`/`home` top, `G`/`end` bottom, `h`/`left` and `l`/`right` sideways, `/` search, `n`/`N` next/previous match, `q`/`esc`/`ctrl+c` quit. Add or replace keys with `pagerKeybindings`; a binding on an existing chord replaces the default:

```spar
pagerKeybindings: List<SparshPagerKeybinding> = [
    { key: "ctrl+n"; action: "lineDown"; },
    { key: "ctrl+p"; action: "lineUp"; },
    { key: "space"; action: "halfPageDown"; }
];
```

Pager actions: `lineDown`, `lineUp`, `pageDown`, `pageUp`, `halfPageDown`, `halfPageUp`, `top`, `bottom`, `left`, `right`, `search`, `searchNext`, `searchPrevious`, `quit`.


Default history location:

```text
$XDG_STATE_HOME/sparsh/history
```

or:

```text
$HOME/.local/state/sparsh/history
```

Use `stealth on` to stop saving submitted lines to Sparsh history. The prompt
shows `🔒 stealth` while it is active. `stealth status` checks the mode and
`stealth off` resumes recording. Private commands are not written to a second
history file. Alt+E is unavailable while stealth is on because its editor
uses a temporary file. External programs and editors may still write their own files.

Use `history --search TEXT` to find line numbers, `history --delete LINE` to
remove one entry, `history --delete-matching TEXT` to remove every entry
containing a string, `history --delete-exact COMMAND` for exact matches, or
`history --clear` to clear all entries (`history -c` still works). History
management commands are not saved. The normal history file is owner-readable
only on Unix. Search results appear in terminal scrollback; deleting a file
entry cannot erase copies in backups, snapshots, or another running shell.

Completion combines builtins, aliases, cached PATH executables, filesystem
paths, and identifiers from the persistent Spar session. Filesystem completion
works in ordinary command arguments (`ls Pro<Tab>`), `cd`, after pipelines, and
for `~/...` paths. Quoted/spaced directory completion remains open so deeper
components can continue completing.

### Completion

Completion depends on the command and on the Spar code around the cursor.

- Argument kinds are per command. `cat`, `less` and `head` offer files only.
  `cd`, `pushd` and `rmdir` offer directories only. `cp`, `mv`, `rm`, `ls` and
  unknown commands offer both. `echo`, `printf`, `kill`, `which` and `type`
  offer nothing. Command-specific options come from built-in, user, or cached manual-page specifications. The context restarts after
  `;`, `&&`, `|`, `~ ` and `{`. `VAR=val cmd` and `/bin/cat` work, and
  redirections offer files and directories.
- `use mod file::{ | }` and `use pkg std::fs::{ | }` list the
  exported names of the target. Private and already-listed names are left out.
  Results are cached, and a lookup that takes over 500 ms gives an empty list.
- After `value.` you get the struct fields and methods of the value.
- In Spar code you get the names in scope: locals, parameters, loop variables,
  functions, constructors and keywords.
- While the cursor is inside a call, the signature is shown after the buffer,
  with the active parameter in bold (`build(profile: string, release: bool =
  false)`). Tab inside the call offers named parameters with types and
  defaults. The hint only shows when the cursor is at the end of the buffer
  (reedline calls the hinter only then); inside a Spar call it replaces the
  history hint, and it is never inserted.
- The menu shows a short kind tag and the detail, colored by kind.

Limits: the command table is built in and has no user overrides. `sudo cat`
and `command cat` use the default kind. Only `.` triggers member completion,
not `::`. Signature and member lookups use the declarations already committed
in the session. The menu colors have not been checked in a live terminal yet.

Use `hash -r` after installing a new executable into an already scanned PATH
directory.

## `source` and `.`

For Spar files:

```text
source ~/.config/sparsh/functions.spar
. ~/.config/sparsh/functions.spar
```

The file is evaluated into the current persistent Spar session. Variables and
functions remain available afterwards, and relative imports resolve from the
sourced file's directory.

For a foreign shell activation script:

```text
source .venv/bin/activate
source --shell bash ./script
source --shell zsh ./script
```

Sparsh runs the foreign source operation in a child shell and atomically imports
only the resulting environment and working directory. This supports Python
virtual-environment activation without pretending Bash aliases/functions/traps
are Spar constructs.

When `source` activates a Python environment by setting `VIRTUAL_ENV`, Sparsh
records the environment changes made by that activation. Use the native builtin:

```text
deactivate
```

to restore those activation-owned environment entries (including `PATH`) while
preserving unrelated environment changes made later in the session. The
standard spelling is `deactivate`; a mistyped `deactive` is offered
`deactivate` by command suggestions.

## Executable `.spar` programs

Inside Sparsh, an executable `.spar` file without a foreign shebang is routed to
the Spar runtime rather than `/bin/sh`:

```sh
chmod +x main.spar
./main.spar
```

A Spar shebang is also supported:

```spar
#!/usr/bin/env spar
fn main() -> int { return 0; };
```

An explicit foreign shebang such as `#!/bin/sh` is respected. The executable
bit is still required for `./file.spar`. Executable Spar programs may
participate in redirects and pipelines.

## Job control

On Unix, foreground/background external commands and pipelines use process
groups. Interactive Sparsh transfers the controlling terminal to the foreground
process group and restores it afterwards.

```text
sleep 30 &
jobs
fg %1
bg %1
wait %1
kill -TERM %1
disown %1
```

The implementation is Linux-first. Use the PTY/manual checks in `VERIFY.md`
before selecting Sparsh as a login shell.

## Async functions and HTTP at the prompt

`await` is a shell keyword. Async functions return a promise; put `await` in front of the call to wait for it:

```
use pkg std::http::{ get };
await get(url: "https://pokeapi.co/api/v2/pokemon/ditto")
_.json()
```

The response is shown as a status line and the body: JSON becomes a table or tree, HTML/XML/text is shown as text. `_` holds the response, so `_.status`, `_.body`, `_.contentType` and `_.json()` work.

You can also keep an HTTP response for later prompt lines:

```spar
use pkg std::http::{ get };
var res: HttpResponse = await get(url: "https://pokeapi.co/api/v2/pokemon/ditto");
res.status
res.json()
```

Sparsh makes this request once and stores the response data in the session. Other awaited declarations should go inside an async function.

The `std/data` functions (`where`, `map`, `take`, ...) are available at the interactive prompt without an import. Scripts still import them.

## Multiline Spar

Normal command mode submits complete input immediately and keeps structurally
incomplete Spar open for more lines. `repl` enters an explicit multiline Spar
editor; Ctrl-D returns to command mode. Bracketed multiline paste gets an
execute/edit/cancel review step. In normal command mode, executing a reviewed
paste runs complete command lines sequentially in the same persistent session,
while structurally incomplete Spar constructs stay grouped until complete.

## Startup modes

```sh
sparsh
sparsh -c 'git status'
printf 'pwd\n' | sparsh
sparsh --login
sparsh --remote-command 'pwd'
sparsh --safe            # also --no-config, or SPARSH_SAFE=1
```

`--help` and `--version` do not initialize a shell session. `--safe` skips all user configuration, packages, the startup hook and prompt callbacks; see [Recovery](#recovery-safe-mode-and-configuration-rollback). A login shell started by `sshd` (`argv[0]` of `-sparsh`) is treated as `--login`.

## Verification status

The source tree can be built and tested with the pinned Rust toolchain. See
`VERIFY.md` for the full release checklist.

### Legacy native Spar prompt

Older `SparshConfig` configurations can still load for migration. New V1 configurations use `ShellConfig` as shown above. The following profile and callback commands describe the older native prompt interface.

The [Phase 4 profile example](examples/prompt-profiles-phase4.spar) defines Minimal, Powerline, Developer, Gruvbox, and Modern Minimal profiles. Copy it into your configuration package, import `shellPromptConfig`, and use its result as `SparshConfig(prompt: some(value: shellPromptConfig()))`. The official `sparsh-detectors` package supplies Git, language, directory, status, duration, time, and environment modules. Register its path dependency with `spar add sparshDetectors path:/path/to/sparsh-detectors`.

Use `prompt profile list` to see profiles, `prompt profile current` for the active name, and `prompt profile set NAME` to switch now and keep the choice for new shells in `$XDG_STATE_HOME/sparsh/prompt-profile`. `prompt theme set NAME` changes colors without rearranging the prompt; `prompt layout set compact|twoLine` changes structure without replacing the palette. Both choices are kept under `$XDG_STATE_HOME/sparsh` without rewriting `config.spar`. Queries and diagnostics (`prompt profile list`, `prompt theme list`, `prompt layout current`, `prompt module list`, `prompt status`, `prompt doctor`, `prompt module inspect ID`) also work under `sparsh -c` and over `ssh host sparsh -c ...`: JSON lines on stdout without escape codes, problems as diagnostics on stderr, and `|` stages after them. A saved choice takes precedence over `activeProfile` in Spar. `prompt profile preview NAME [THEME]` renders the current directory and status without changing the active profile; preview needs an interactive terminal. `reload` reads edited Spar files and rebuilds the prompt. Saved choices still apply after reload when their names exist.

Use `prompt timings` for module times and cache hits. The [legacy native prompt API](PROMPT_API.md) records the earlier callback and layout model; current configuration uses the typed `sparsh` package.

### Abbreviations

Abbreviations change the visible edit buffer on Space or Enter. They do not
change command resolution like aliases: an alias is replaced when the command runs, an abbreviation is replaced in the editor and history stores the expanded command. For example, run
`abbr add gco 'git checkout'`, then type `gco `: the editor displays
`git checkout ` before execution. `abbr list|show NAME|remove NAME|rename OLD NEW`
and `abbr set NAME EXPANSION` manage definitions. `abbr add --command git co checkout` expands `co` only after `git`. `--anywhere` on `add` or
`set` also expands outside command positions. Tab expands an exact match at
once (a second Tab completes normally). Ctrl+Space inserts a literal
space without expanding. Undo can restore the typed abbreviation. Literal rules are supported; cursor markers and regex rules are not yet available.

Definitions persist as Spar in `$XDG_CONFIG_HOME/sparsh/abbreviations.spar`. They may also
be supplied through `ShellConfig.settings.abbreviations` with typed `Abbreviation`
values. A managed-file definition wins
when names match. Quoted strings, comments, and noninteractive scripts do not
expand. `abbr` refuses to rewrite a custom Spar file, so custom expressions
remain intact.

In Spar V1, use `Abbreviation(trigger: "cbr", expansion: "cargo build --release")`.
Set `command: some<string>(value: "git")` for a command-specific expansion or
`anywhere: true` for expansion in argument positions.

### Builtin output is data

A builtin that has something to show produces a typed value (table, record, scalar), not drawn text. At a terminal tables and records are drawn with the theme's colors and the terminal width (`NO_COLOR` turns colors off). In scripts and `-c` they are JSON lines or JSON. Use an explicit encoder, such as `abbr | to json | cat`, before passing a value to an external command. The same value feeds a typed pipeline:

```text
jobs | where(predicate: |job| job.state == "Running")
prompt profile list | where(predicate: |p| p.active.asBool()) | map(transform: |p| p.name.asStr())
config generations | take(count: 2)
help abbr | to json
```

Closure parameters can have any name. Fields of an untyped row (`Record`) need `.asBool()`, `.asStr()`, `.asInt()` before a typed use. Sources: `alias`, `abbr`, `config`, `completions doctor|list`, `cd --list`, `dirs`, `export`, `hash`, `help [NAME]`, `history`, `jobs`, `ls`/`ll`, `path`, `prompt ...`, `pwd`, `theme`, `type`, and `which`. `output::BUILTIN_OUTPUT` in `sparsh-core` lists every builtin with its shape, error style and script behavior, and a test keeps it complete. Problems from `config` and `prompt` are typed diagnostics (`error[config.rollback]: ...` with the command, context and a `help:` line).

### Recovery: safe mode and configuration rollback

Sparsh keeps the three newest validated compiled configurations. `config generations`, `config rollback [ID]`, `config disable|enable`, `config status` and `config doctor` work in every mode. A failed load falls back to the newest other generation that loads, then to built-in defaults; a start that died while loading configuration is bypassed once. A configuration that hangs or crashes while compiling is stopped at a deadline (`SPARSH_CONFIG_TIMEOUT_SECS`, default 90 s; the compile runs in a worker process that is killed) and is not retried until its sources change or you run `reload`. A rollback stays in effect for later starts; `config status` shows `pinned (rolled back)` and whether the source has changed since the active generation. Compiled generations stay valid across a reinstall of the same Spar runtime and are refused, never decoded, when the runtime differs. Rollback changes only the compiled generation, never your `.spar` files; `reload` recompiles the source. Details, the trust model (native code is not sandboxed) and the SSH checklist are in [SPARSH_V1_RECOVERY_DESIGN.md](SPARSH_V1_RECOVERY_DESIGN.md). Before making Sparsh a login shell, keep an independent way in and test `ssh -t host sparsh --safe`.

### Command completion and interactive history

Tab opens the completion menu; Shift+Tab moves backward, arrows select, Enter
inserts, and Escape cancels. Bundled command specifications cover common tools.
Write native Spar completion records in `$XDG_CONFIG_HOME/sparsh/completions.spar`. These take
priority over bundled specifications and generated manual-page completions.
The file can use Spar imports and variables. For example:

```spar
var flag: string = "--region";
var completions: Record = {
    mytool: {
        options: [{ name: flag; description: "Deployment region"; takes_value: true; values: ["east", "west"]; }];
        subcommands: [{ name: "deploy"; description: "Deploy the project"; }];
    };
    "mytool.deploy": { options: [{ name: "--dry-run"; }]; };
};
var sparOutput: Record = { completions: completions; };
```

The command name is the record key; use `command.subcommand` for nested flags.
Changes are picked up automatically. `completions update` validates the Spar
source and reports errors. Existing JSON specifications can still go in
`$XDG_CONFIG_HOME/sparsh/completions/COMMAND.json` with `options` and
`subcommands` arrays. Each option has a `name` and optional `description`,
`takes_value`, and `values`. For example:

```json
{"options":[{"name":"--color","description":"Color output","takes_value":true,"values":["auto","always","never"]}],"subcommands":[{"name":"build"}]}
```

Run `completions update` inside Sparsh to regenerate every installed command's
completion specification after installing binaries. Run `completions update docker`
to refresh just Docker. Specifications live in
`$XDG_CACHE_HOME/sparsh/.compiled/completions/COMMAND.json`. The same update publishes
manual pages for `spar`, `sparsh`, and `spar-ls` in
`$XDG_CACHE_HOME/sparsh/.compiled/man/man1/`. Sparsh adds that manual directory to
`MANPATH` in interactive sessions, so `man sparsh` works there.
`completions rebuild` repeats the scan. Companion pages such as `docker-run` supply
subcommands and their flags. `list`, `inspect COMMAND`, and `clear-cache` manage
the cache. A command without an installed manual may need a JSON specification.

#### Typed arguments

A specification can say what a value is, so the right candidates appear and unrelated ones do not.
`adb -s <Tab>` lists device serials, never local files; `adb push` offers local files first and
remote roots second; `git checkout <Tab>` lists branches, tags and remotes; `git remote show <Tab>`
lists remotes; `ssh <Tab>` lists hosts from `~/.ssh/config` and `known_hosts`;
`systemctl status <Tab>` lists units; `journalctl -p <Tab>` lists priorities; `cd` lists directories.
Where nothing is known about a position, Sparsh falls back to files, and says so in
`completions debug`.

Where specifications come from, highest priority first:

1. Your `$XDG_CONFIG_HOME/sparsh/completions.spar` (below).
2. Typed knowledge bundled with Sparsh (adb, git refs and remotes, ssh, systemctl, journalctl, rustup,
   and every Sparsh builtin, which is read from its own `help` page so the two cannot drift).
3. The manual-page cache from `completions update`. Subcommands are taken only from command
   definition lines, never from running text; an option is typed only from an unambiguous placeholder
   (`FILE`, `DIR`, `COMMAND`, `N`, `{a,b,c}`); anything else stays untyped.
4. `--help` output, learned by `completions update` for tools without a manual page (rustup, spar,
   sparsh).
5. The generic file fallback.

Bundled and cached information are merged, so typed positionals add to, not replace, the manual's flags.

#### Writing completions in Spar

With the SDK package (`use pkg sparsh::{...}`) describe a command with typed constructors:

```spar
fn targets(context: SparshCompletionContext) -> List<SparshCandidate> {
    return [
        SparshCandidate(text: "${context.command}-alpha", description: "built from ${context.cwd}"),
        SparshCandidate(text: "${context.command}-beta", category: SparshCandidateKind::Branch),
    ];
};

var completions: Record = {
    mytool: SparshCommandCompletion(
        options: [
            SparshCompletionOption(name: "--target", takesValue: true,
                kind: SparshValueKind::Callback, callback: SparshCallback(name: "targets")),
            SparshCompletionOption(name: "--mode", takesValue: true, choices: ["fast", "safe"]),
        ],
        subcommands: [SparshSubcommand(name: "deploy", description: "Ship it")],
        positionals: [SparshCompletionArgument(kind: SparshValueKind::Files, extensions: [".zip"])],
    );
};
var sparOutput: Record = { completions: completions; };
```

`SparshValueKind` is `Unknown` (the generic fallback applies), `Nothing` (offer nothing), `Files`
(optionally only some extensions; directories stay for navigation), `Directory`, `Executable`,
`RemotePath` (never local files), `Command` or `Callback`.

* **Callback** runs the named function from `completions.spar` and receives a
  `SparshCompletionContext`: `input`, `cursor`, `command`, `subcommand`, `option` (the option whose value
  is being completed), `position` (index of the positional argument), `token`, `prefix`, `cwd`, `home`
  and `words`. It returns `List<SparshCandidate>` (`text`, `label`, `description`, `category`,
  optional `replaceStart` and `replaceEnd`). The shell still filters and ranks what comes back. Environment
  variables are not passed in.
* The function runs in a separate `sparsh --completion-worker` process that starts warming in the
  background before the first interactive prompt and is reused across callbacks. Each callback has
  `timeoutMs` (default 800), `cacheSeconds` (default 2) and `limit` (default 200). A callback that
  does not return is killed at its deadline and the next request starts a fresh worker. After a
  failure the function is paused for 2 s, then 4, 8… up to 32 s, and the reason is kept for
  `completions debug`. Editing `completions.spar` restarts the worker on the next Tab. The worker is an
  ordinary child process with your privileges: it is isolated so it cannot hang the shell, it is not a
  sandbox.
* **Command** providers run a program (one second deadline, at most 500 lines and 256 KiB, current
  directory, three second cache) and use the first word of each output line after `commandSkip`
  lines. Neither kind runs while you only type: the inline hint reads caches and never starts a
  process.

Changes to `completions.spar` are picked up automatically. `completions update` validates the file.

#### Matching

`completion.matchMode` in `config.spar` picks how typed text meets candidates:

| Mode | Matches |
|---|---|
| `Exact` | the whole candidate equals the text |
| `Prefix` | the candidate starts with the text |
| `Fuzzy` | the text's characters appear in order, anywhere |
| `Smart` (default) | ranked: exact, prefix, case-insensitive prefix, word start (`switchWorker` for `wo`), substring, fuzzy; a single character matches prefixes only |

```spar
completion: SparshCompletion = SparshCompletion(matchMode: SparshMatchMode::Smart);
```

Candidates are filtered by argument validity first (a directory-only position never sees files), then
matched and ranked. Ranking 10,000 candidates takes a few milliseconds.

**History in Smart ranking.** For commands and subcommands, words you have used after the same
typed words rank first inside their match tier: `git ch` offers the one you use more often and more
recently first. The score is capped at 600 against a gap of 100,000 between tiers, so history never
outranks a better match. It is computed from the shell's own history store at the time of the Tab, from
the last 2,000 entries, and only for plain words that directly follow the typed words (never for the
value of an option, a quoted string or a path). Nothing is persisted: there is no separate index, so
anything in stealth mode, deleted from history or cleared is not used. `history --delete-matching`
takes effect at the next prompt.

#### Inline suggestions

The dim text after the cursor is the most recent history entry that starts with what you typed. When
history has none, it is the rest of the single best completion. Right arrow or End accepts it. Stealth
mode suppresses history suggestions as before. Inside a Spar call the hint is the function signature.

#### Why did Tab do that?

```text
completions doctor
completions debug "adb -s "
```

`doctor` reports the running binary and whether it is the one installed on `PATH` (a shell opened
before an upgrade keeps running the old program until you start a new one), the match mode, the
specification cache and the state of your `completions.spar` and its callbacks. `debug INPUT [CURSOR]`
shows the command, subcommand, argument index, expected value type, the specification and its source,
the provider and its status, whether files were allowed, candidate counts before and after matching,
and the time. It runs the same read-only providers a Tab would, nothing else. `completion` is an alias
of `completions`.

#### Prompt module timeouts and backoff

A prompt module that fails or exceeds its `deadlineMs` is skipped for 2 s, then 4, 8, … up to 64 s,
per module and per project (repository, project or directory). One success resets it; it is a pause,
never a permanent disable. Re-enabling a module with `prompt module enable` clears it. Another project
is unaffected. Set `SPARSH_PROMPT_PROFILE=1` to print the per-phase timings (`pre_read`, `engine`,
`submit`) to stderr. `tests/tty/bench_latency.py` turns them into median and p95 tables. Prompt
refreshes stay synchronous: the pinned Reedline 0.49 has no way to repaint the prompt from another
thread (`repaint_signal` arrived in 0.50), and the measured prompt build is a few milliseconds.

Ctrl+R opens Sparsh’s bordered, searchable history menu. Type to filter, use Up/Down to select,
and press Enter to insert a command for editing without executing it. Escape
restores the original buffer and cursor. History uses the existing store;
`stealth on` continues to suppress new history entries and suggestions.
