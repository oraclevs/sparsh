#!/usr/bin/env python3
"""`prompt` without a terminal, against a real SDK configuration copied into a disposable HOME.
Usage: SPARSH_BIN=target/release/sparsh python3 tests/tty/prompt_noninteractive.py
Skips when ~/.sparsh has no SDK config to copy."""
import json, os, shutil, subprocess, sys, tempfile

BIN = os.path.abspath(os.environ.get("SPARSH_BIN", "sparsh"))
SOURCE = os.path.expanduser("~/.sparsh")
if not os.path.isdir(f"{SOURCE}/src"):
    print("skipped: no ~/.sparsh to copy")
    sys.exit(0)
home = tempfile.mkdtemp(prefix="sparsh-prompt-ni-")
shutil.copytree(SOURCE, f"{home}/.sparsh", ignore=shutil.ignore_patterns(".compiled", ".boot", ".failed", ".disabled"))
env = dict(os.environ, HOME=home, XDG_CACHE_HOME=f"{home}/.cache", XDG_DATA_HOME=f"{home}/.local/share", XDG_CONFIG_HOME=f"{home}/.config")
env.pop("NO_COLOR", None)
env.pop("SPARSH_SAFE", None)
results = []


def run(line, stdin=None):
    return subprocess.run([BIN, "-c", line], env=env, capture_output=True, text=True, timeout=120, stdin=stdin)


def check(label, ok, detail=""):
    results.append(ok)
    print(("ok   " if ok else "FAIL ") + label)
    if not ok:
        print(detail)


def rows(text):
    return [json.loads(line) for line in text.splitlines() if line.startswith("{")]


r = run("true")  # compile once so the cases below measure the warm path
r = run("prompt profile list")
profiles = rows(r.stdout)
check("prompt profile list: rows on stdout, status 0", r.returncode == 0 and len(profiles) > 0 and "name" in profiles[0], repr(r))
check("no escape codes without a tty", "\x1b" not in r.stdout and "\x1b" not in r.stderr, repr(r.stdout[:200]))
r = run("prompt profile list |> where(predicate: |p| p.active.asBool()) |> collect()")
check("pipeline over the profile table", r.returncode == 0 and r.stdout.startswith("["), repr(r))
r = run("prompt theme list")
check("prompt theme list", r.returncode == 0 and len(rows(r.stdout)) > 0, repr(r))
r = run("prompt module list")
check("prompt module list", r.returncode == 0 and len(rows(r.stdout)) > 0, repr(r))
r = run("prompt doctor")
check("prompt doctor record names the loaded configuration", r.returncode == 0 and '"native configuration"' in r.stdout and "loaded" in r.stdout, repr(r))
r = run("prompt profile preview nope")
check("preview is refused explicitly", r.returncode == 2 and "interactive shell" in r.stderr and r.stdout == "", repr(r))
r = run("prompt profile list | cat")
check("shell pipes are refused explicitly", r.returncode == 2 and "whole command line" in r.stderr, repr(r))
r = run("config status")
check("config status", r.returncode == 0 and "active generation" in r.stdout, repr(r))
r = run("help prompt")
check("help prompt", r.returncode == 0 and "usage" in r.stdout, repr(r))
r = subprocess.run([BIN, "-c", "prompt profile list"], env=env, capture_output=True, text=True, stdin=subprocess.DEVNULL, timeout=60)
check("no stdin at all", r.returncode == 0, repr(r))
shutil.rmtree(home, ignore_errors=True)
sys.exit(0 if all(results) else 1)
