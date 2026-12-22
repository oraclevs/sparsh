#!/usr/bin/env python3
"""Phase 6 completion acceptance in a real PTY against the installed `sparsh`.

Fixtures, not live devices: `adb` is a MOCK script on PATH that lists two fake
serials, so `adb -s` exercises the real provider path (subprocess, deadline,
parsing) without hardware. git, cargo, docker and pacman specs come from the
man pages installed on this machine via `completions update`.

Usage: completion_pty.py [HOME_DIR]   (HOME_DIR must be disposable)
"""
import os
import shutil
import stat
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
import smoke  # noqa: E402
from safe_home import refuse_real_home  # noqa: E402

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
    git("remote", "add", "upstream", "https://example.invalid/r.git")
    return work, bin_dir


USER_COMPLETIONS = """
fn targets(context: SparshCompletionContext) -> List<SparshCandidate> {
    return [
        SparshCandidate(text: "${context.command}-alpha", description: "computed from ${context.command}"),
        SparshCandidate(text: "${context.command}-beta", category: SparshCandidateKind::Branch),
    ];
};

var completions: Record = {
    mytool: SparshCommandCompletion(
        options: [
            SparshCompletionOption(name: "--target", takesValue: true, kind: SparshValueKind::Callback, callback: SparshCallback(name: "targets", cacheSeconds: 0)),
            SparshCompletionOption(name: "--mode", takesValue: true, choices: ["fast", "safe"]),
        ],
        subcommands: [SparshSubcommand(name: "deploy", description: "Ship it")],
        positionals: [SparshCompletionArgument(kind: SparshValueKind::Files, extensions: [".zip"])],
    );
};
var sparOutput: Record = { completions: completions; };
"""


def install_fixture_home(home, repo_root):
    """Per-run files inside the disposable HOME: ssh hosts, a completions.spar, and the spec cache."""
    ssh = Path(home) / ".ssh"
    ssh.mkdir(exist_ok=True)
    (ssh / "config").write_text("Host prod staging\n  HostName example.invalid\n")
    types = (repo_root / "examples" / "sparsh_types.spar").read_text()
    target = Path(home) / ".config" / "sparsh"
    target.mkdir(parents=True, exist_ok=True)
    (target / "config.spar").write_text(
        "struct SparshConfig {};\n"
        "fn configure() -> SparshConfig { return SparshConfig(); };\n"
    )
    (target / "completions.spar").write_text(types + "\n" + USER_COMPLETIONS)
    env = dict(os.environ, HOME=str(home), XDG_CONFIG_HOME=str(Path(home) / ".config"),
               XDG_CACHE_HOME=str(Path(home) / ".cache"),
               XDG_STATE_HOME=str(Path(home) / ".local/state"),
               XDG_DATA_HOME=str(Path(home) / ".local/share"))
    subprocess.run([smoke.BIN, "-c", "reload"], env=env, check=True, capture_output=True, timeout=120)
    subprocess.run([smoke.BIN, "-c", "completions update"], env=env, check=True, capture_output=True, timeout=30)
    warm = subprocess.run([smoke.BIN, "-c", 'completions debug "adb "'], env=env,
                          capture_output=True, text=True, timeout=30)
    assert warm.returncode == 0 and "27 returned" in warm.stdout, warm.stderr + warm.stdout


def case(label, work, home, env, steps, expect=(), forbid=()):
    screen = smoke.run(steps, work, wait=1.0, home=home, env_overrides=env)[-1]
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
    home = str(refuse_real_home(home))
    work, bin_dir = build_fixture()
    (bin_dir / "sparsh").symlink_to(Path(shutil.which(smoke.BIN) or smoke.BIN).resolve())
    install_fixture_home(home, Path(__file__).resolve().parents[2])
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
    c("cargo --<Tab> offers cargo options", ["cargo --", TAB], expect=["--help", "--offline"], forbid=["zzlocal.txt"])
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


    # ---- more of the required real-world commands (live man pages and live read-only providers)
    c("adb shell <Tab> is never local files", ["adb shell ", TAB], forbid=["zzlocal.txt", "app.apk"])
    c("git switch <Tab> offers refs", ["git switch ", TAB], expect=["feature-login", "main"], forbid=["zzlocal.txt"])
    c("git branch <Tab> offers branches", ["git branch ", TAB], expect=["feature-login", "main"], forbid=["zzlocal.txt", "upstream/"])
    c("git remote <Tab> offers remote subcommands", ["git remote sh", TAB], expect=["show"], forbid=["zzlocal.txt"])
    c("git remote show <Tab> offers remote names", ["git remote show ", TAB], expect=["upstream"], forbid=["zzlocal.txt", "feature-login"])
    c("git add <Tab> offers files", ["git add ", TAB], expect=["zzlocal.txt", "downloads/"])
    c("git commit --<Tab> offers commit options", ["git commit --am", TAB], expect=["--amend"], forbid=["zzlocal.txt"])
    c("cargo <Tab> offers subcommands", ["cargo b", TAB], expect=["build", "bench"], forbid=["zzlocal.txt"])
    c("cargo build --<Tab> offers build options", ["cargo build --rel", TAB], expect=["cargo build --release"])
    c("cargo run --<Tab> offers run options", ["cargo run --bi", TAB], expect=["cargo run --bin"], forbid=["zzlocal.txt"])
    c("systemctl <Tab> offers real commands, not prose", ["systemctl list-u", TAB], expect=["list-units", "list-unit-files"], forbid=["systemd"])
    c("systemctl status <Tab> offers units, not files", ["systemctl status systemd-journal", TAB], expect=["systemd-journald.service"], forbid=["zzlocal.txt"])
    c("journalctl -<Tab> offers journal options", ["journalctl --unit", TAB], expect=["--unit"], forbid=["zzlocal.txt"])
    c("journalctl -p <Tab> offers priorities", ["journalctl -p ", TAB], expect=["warning", "err"], forbid=["zzlocal.txt"])
    c("ssh <Tab> offers hosts from ssh config", ["ssh ", TAB], expect=["prod", "staging"], forbid=["zzlocal.txt", "agent"])
    c("rustup <Tab> offers subcommands, not files", ["rustup tool", TAB], expect=["toolchain"], forbid=["zzlocal.txt"])
    c("npm <Tab> offers subcommands", ["npm ins", TAB], expect=["install"], forbid=["zzlocal.txt"])
    c("spar <Tab> offers spar subcommands", ["spar fm", TAB], expect=["spar fmt"], forbid=["zzlocal.txt"])
    c("sparsh <Tab> offers its options", ["sparsh --log", TAB], expect=["sparsh --login"])
    c("builtin path <Tab> offers its subcommands", ["path pre", TAB], expect=["path prepend"])
    c("builtin path prepend <Tab> offers directories", ["path prepend ", TAB], expect=["downloads/"], forbid=["zzlocal.txt"])
    c("builtin stealth <Tab>", ["stealth st", TAB], expect=["stealth status"])
    c("builtin completions <Tab> offers doctor and debug", ["completions d", TAB], expect=["doctor", "debug"])

    # ---- extending completion with SPA, in the real shell
    c("SPA static specification: subcommand", ["mytool dep", TAB], expect=["mytool deploy"])
    c("SPA static specification: choices", ["mytool --mode s", TAB], expect=["mytool --mode safe"])
    c("SPA static specification: subcommand and typed file share the slot", ["mytool ", TAB], expect=["deploy", "downloads/"], forbid=["zzlocal.txt"])
    c("SPA callback computes candidates in the worker", ["mytool --target ", TAB], expect=["mytool-alpha", "mytool-beta"], forbid=["zzlocal.txt"])
    c("SPA callback result is filtered and inserted", ["mytool --target mytool-b", TAB], expect=["mytool --target mytool-beta"])

    # ---- diagnostics
    c("completions doctor reports binary and matching", ["completions doctor\r"], expect=["up to date", "Smart", "registered", "mytool", "targets(): ok"])
    c("completions debug explains the provider choice", ['completions debug "adb -s "\r'], expect=["provider: adb devices", "not used for this position", "emulator-5554"])
    c("completions debug explains the generic fallback", ['completions debug "nosuchtool "\r'], expect=["generic fallback", "yes: no specification"])
    c("help completions", ["help completions\r"], expect=["doctor"])

    # ---- restart persistence: a second shell sees the same registrations
    c("custom specification persists across shells", ["mytool dep", TAB], expect=["mytool deploy"])

    print(f"\n{len(failures)} failed" if failures else "\nall passed")
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
