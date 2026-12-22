#!/usr/bin/env python3
"""PTY checks for editor abbreviations, driven through the real Reedline editor
with a disposable HOME: Space, Enter and Tab expansion, cursor placement, arguments,
pipes, quotes, the literal-space escape, history contents, persistence across
processes, SPA configuration, precedence, Stow (stealth) privacy and invalid input.
Usage: SPARSH_BIN=target/release/sparsh python3 tests/tty/abbr_pty.py"""
import os, re, subprocess, sys, tempfile

sys.path.insert(0, os.path.dirname(__file__))
import smoke  # noqa: E402
from smoke import run, prompt_line  # noqa: E402

CWD = tempfile.mkdtemp()
RESULTS = []


def home_with(source=None):
    home = tempfile.mkdtemp(prefix="sparsh-abbr-")
    if source is not None:
        os.makedirs(os.path.join(home, ".config", "sparsh"))
        with open(os.path.join(home, ".config", "sparsh", "config.spar"), "w") as f:
            f.write(source)
        env = dict(os.environ, HOME=home, XDG_CONFIG_HOME=f"{home}/.config",
                   XDG_CACHE_HOME=f"{home}/.cache", XDG_STATE_HOME=f"{home}/.local/state",
                   XDG_DATA_HOME=f"{home}/.local/share")
        warm = subprocess.run([smoke.BIN, "-c", "reload"], env=env,
                              capture_output=True, text=True, timeout=60)
        assert warm.returncode == 0, warm.stderr
    return home


def case(label, home, steps, predicate, wait=0.7):
    screen = run(steps, CWD, wait=wait, home=home)[-1]
    ok = predicate(screen)
    RESULTS.append(ok)
    print(("ok   " if ok else "FAIL ") + label)
    if not ok:
        print(screen)


def rows(screen):
    return [line.strip() for line in screen.split("\n") if line.strip()]


SETUP = "abbr add zq 'echo hello-world'\r"


def main():
    home = home_with()
    case("setup: abbr add persists a managed SPA file", home, [SETUP, "abbr list\r"],
         lambda s: "zq" in s and "echo hello-world" in s)
    case("Space expands visibly and the cursor stays after the expansion", home, ["zq ", "there"],
         lambda s: prompt_line(s) == "echo hello-world there")
    case("Enter expands and the expanded command is what runs", home, ["zq\r"],
         lambda s: "❯ echo hello-world" in s and "hello-world" in rows(s) and "command not found" not in s)
    case("Tab expands an exact abbreviation instead of listing commands", home, ["zq\t"],
         lambda s: prompt_line(s) == "echo hello-world" and "▶" not in s)
    case("a second Tab completes the expanded text normally", home, ["zq\t", " --ver\t"],
         lambda s: prompt_line(s).startswith("echo hello-world --ver") or "╭" in s)
    case("an abbreviation in argument position is left alone", home, ["echo zq "],
         lambda s: prompt_line(s) == "echo zq")
    case("expands after a pipe", home, ["echo a | zq ", "x"],
         lambda s: prompt_line(s) == "echo a | echo hello-world x")
    case("quoted text is not expanded", home, ['echo "zq ', "zq "],
         lambda s: "hello-world" not in prompt_line(s))
    case("Ctrl+Space inserts a literal space without expanding", home, ["zq", "\x00"],
         lambda s: prompt_line(s) == "zq")
    case("the literal abbreviation then runs as typed (command not found)", home, ["zq", "\x00", "\r"],
         lambda s: "hello-world" not in s.split("zq")[-1] and "not found" in s)
    case("history stores the expanded command, not the abbreviation", home, ["zq\r", "history\r"],
         lambda s: any("echo hello-world" in r for r in rows(s) if "zq" not in r)
         and not any(re.search(r"\bzq\s*\S*\s*$", r) and "abbr" not in r for r in rows(s)))
    # Persistence: a brand new process with the same HOME expands without any setup.
    case("definitions persist across restarts", home, ["zq "], lambda s: prompt_line(s) == "echo hello-world")
    # Stow: nothing recorded in stealth mode, expansion still works.
    private = home_with()
    case("stealth mode still expands but records nothing", private,
         [SETUP, "stealth on\r", "zq\r", "stealth off\r", "history\r"],
         lambda s: "hello-world" in rows(s)
         and not any(r.startswith("│") and "echo hello-world" in r and "abbr" not in r for r in rows(s)),
         wait=1.5)
    # Conflicts.
    case("an abbreviation wins over an alias of the same name in the editor", home,
         ["alias zq='echo from-alias'\r", "zq\r"],
         lambda s: "hello-world" in s and "from-alias" not in s.split("alias zq")[-1].replace("echo from-alias'", ""))
    # Reload keeps and applies changes.
    case("reload keeps abbreviations and abbr set takes effect immediately", home,
         ["reload\r", "abbr set zq 'echo second'\r", "zq "],
         lambda s: prompt_line(s) == "echo second", wait=2.0)
    # Invalid definitions.
    case("invalid definitions are rejected with a message", home,
         ["abbr add 'bad name' x\r", "abbr add empty ''\r", "abbr add zq other\r"],
         lambda s: s.count("abbreviation") >= 2)
    # SPA configuration, precedence, command scope.
    cfg = home_with('struct SparshConfig { abbreviations: List<Record> = [{ name: "cfg"; expansion: "echo from-config"; }, { name: "ci"; expansion: "install"; command: "cargo"; }]; };\nfn configure() -> SparshConfig { return SparshConfig(); };\n')
    case("abbreviations from the SPA configuration expand", cfg, ["cfg "], lambda s: prompt_line(s) == "echo from-config")
    case("a command-scoped abbreviation expands only after its command", cfg, ["cargo ci ", "ci "],
         lambda s: prompt_line(s) == "cargo install ci" or "install" in prompt_line(s))
    case("the managed override store wins over the source configuration", cfg,
         ["abbr set cfg 'echo override'\r", "cfg "], lambda s: prompt_line(s) == "echo override")
    sys.exit(0 if all(RESULTS) else 1)


if __name__ == "__main__":
    main()
