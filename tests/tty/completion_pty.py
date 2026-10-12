#!/usr/bin/env python3
"""Phase 6 completion acceptance in a real PTY against the installed `sparsh`.

Fixtures, not live devices: `adb` is a MOCK script on PATH that lists two fake
serials, so `adb -s` exercises the real provider path (subprocess, deadline,
parsing) without hardware. git, cargo, docker and pacman specs come from the
man pages installed on this machine via `completions update`.

Usage: completion_pty.py [HOME_DIR]   (HOME_DIR must hold a copy of ~/.sparsh)
"""
import os
import stat
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
import smoke  # noqa: E402

smoke.BIN = os.environ.get("SPARSH_BIN", "sparsh")
TAB, LEFT, BACKSPACE, CTRL_U, CTRL_R, ESC = "\t", "\x1b[D", "\x7f", "\x15", "\x12", "\x1b"
MOCK_ADB = """#!/bin/sh
case "$1" in
  devices) printf 'List of devices attached\\nemulator-5554\\tdevice\\nR58M123456\\toffline\\n' ;;
esac
"""
failures = []


def build_fixture():
    root = Path(tempfile.mkdtemp(prefix="sparsh-completion-"))
    work, bin_dir = root / "work", root / "bin"
    work.mkdir()
    bin_dir.mkdir()
    for name in ["app.apk", "zzlocal.txt", "my file.apk"]:
        (work / name).write_text("")
    (work / "downloads").mkdir()
    adb = bin_dir / "adb"
    adb.write_text(MOCK_ADB)
    adb.chmod(adb.stat().st_mode | stat.S_IXUSR)
    git = lambda *a: subprocess.run(["git", "-c", "user.email=t@t", "-c", "user.name=t", "-c", "init.defaultBranch=main", *a], cwd=work, check=True, capture_output=True)
    git("init", "-q")
    git("add", "app.apk")
    git("commit", "-qm", "x")
    git("branch", "feature-login")
    return work, bin_dir


def case(label, work, home, env, steps, expect=(), forbid=()):
    screen = smoke.run(steps, work, wait=0.7, home=home, env_overrides=env)[-1]
    missing = [e for e in expect if e not in screen]
    present = [f for f in forbid if f in screen]
    ok = not missing and not present
    print(("ok   " if ok else "FAIL ") + label + (f"  missing={missing}" if missing else "") + (f"  unexpected={present}" if present else ""))
    if not ok:
        failures.append(label)
        print("\n".join("      | " + line for line in screen.splitlines() if line.strip()))


def main():
    home = sys.argv[1] if len(sys.argv) > 1 else None
    if not home:
        sys.exit(__doc__)
    work, bin_dir = build_fixture()
    env = {"PATH": f"{bin_dir}:{os.environ['PATH']}"}
    c = lambda label, steps, **kw: case(label, work, home, env, steps, **kw)

    c("adb <Tab> offers subcommands", ["adb ", TAB], expect=["devices", "install", "1/27"], forbid=["zzlocal.txt"])
    c("adb p<Tab> narrows to push and pull", ["adb p", TAB], expect=["push", "pull"], forbid=["install"])
    c("adb -s <Tab> uses the serial provider, not files", ["adb -s ", TAB], expect=["emulator-5554"], forbid=["zzlocal.txt", "app.apk", "downloads/"])
    c("adb install <Tab> prefers apks and keeps directories", ["adb install ", TAB], expect=["app.apk", "downloads/"], forbid=["zzlocal.txt"])
    c("adb push <Tab> offers local files", ["adb push ", TAB], expect=["zzlocal.txt"], forbid=["/sdcard/"])
    c("adb push x <Tab> offers remote roots only", ["adb push x ", TAB], expect=["/sdcard/"], forbid=["zzlocal.txt", "app.apk"])
    c("adb pull <Tab> offers remote roots only", ["adb pull ", TAB], expect=["/sdcard/"], forbid=["zzlocal.txt"])
    c("adb pull x <Tab> offers local directories", ["adb pull /sdcard/x ", TAB], expect=["downloads/"], forbid=["zzlocal.txt"])
    c("git checkout <Tab> offers refs, not files", ["git checkout ", TAB], expect=["feature-login", "main"], forbid=["zzlocal.txt"])
    c("cargo --<Tab> offers cargo options", ["cargo --", TAB], expect=["--help", "--offline", "1/11"], forbid=["zzlocal.txt"])
    c("cargo --ver<Tab> completes --version", ["cargo --versi", TAB], expect=["cargo --version"])
    c("cd <Tab> offers directories only", ["cd ", TAB], expect=["downloads/"], forbid=["zzlocal.txt", "app.apk"])
    c("docker <Tab> offers subcommands", ["docker ", TAB], expect=["attach", "build", "1/57"], forbid=["zzlocal.txt"])
    c("docker ru<Tab> narrows to run", ["docker ru", TAB], expect=["docker run"])
    c("pacman -<Tab> offers pacman options", ["pacman -", TAB], expect=["1/"], forbid=["zzlocal.txt"])
    c("pacman --db<Tab> completes --dbpath", ["pacman --dbp", TAB], expect=["pacman --dbpath"])

    c("cursor in the middle completes at the cursor", ["adb inst", LEFT * 4, TAB], expect=["devices"])
    c("names with spaces are inserted quoted", ["adb install my", TAB], expect=['"my file.apk"'])
    c("an escaped space in the input still completes", ["adb install my\\ f", TAB], expect=["file.apk"], forbid=["app.apk"])
    c("quoted path keeps its quote", ['adb install "my', TAB], expect=['"my file.apk"'])
    c("unknown command falls back to files", ["nosuchtool zz", TAB], expect=["zzlocal.txt"])
    c("no stale suggestions after the input changes", ["adb install ", TAB, ESC, CTRL_U, "cd ", TAB], expect=["downloads/"], forbid=["app.apk"])
    c("inline hint continues the unique completion", ["adb inst"], expect=["adb install"])
    c("Ctrl+R finds earlier history", ["echo alpha-marker\r", CTRL_R, "alpha"], expect=["echo alpha-marker"])

    print(f"\n{len(failures)} failed" if failures else "\nall passed")
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
