#!/usr/bin/env python3
"""Command-to-input-ready latency in a real PTY, split into phases.

Readiness is functional, not textual: after a command the harness waits for the
`pre_read` profile line (the editor is about to read), then for the next prompt
glyph, then types a probe character and times its echo. The probe echo proves
the line editor is accepting input and has redrawn.

Phases per command (SPARSH_PROMPT_PROFILE=1 supplies the shell-side numbers):
  submit_to_output  harness: Enter -> first byte back (submission + echo)
  execute           shell: PROFILE submit=            (parse + execute)
  prompt_build      shell: PROFILE pre_read=          (everything before read_line)
  detector_wait     shell: PROFILE engine=            (prompt modules, part of prompt_build)
  redraw            harness: prompt glyph -> probe echo
  input_ready       harness: Enter -> probe echo      (the number users feel)

Usage: bench_latency.py [--bin sparsh] [--home DIR] [--runs 20]
"""
import argparse
import os
import pty
import re
import select
import shutil
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

from safe_home import disposable_home, refuse_real_home

GLYPH = "❯".encode()
PRINTABLE = b"~"
DURATION = re.compile(rb"(\w+)=([0-9.]+)(ns|\xc2\xb5s|ms|s)")
UNITS = {b"ns": 1e-6, "µs".encode(): 1e-3, b"ms": 1.0, b"s": 1000.0}


def percentile(values, pct):
    ordered = sorted(values)
    return ordered[max(0, min(len(ordered) - 1, -(-len(ordered) * pct // 100) - 1))]


def parse_profile(buffer):
    """Last value (ms) of every `name=duration` pair in PROFILE lines."""
    found = {}
    for line in buffer.split(b"\n"):
        if b"PROFILE" not in line:
            continue
        for name, number, unit in DURATION.findall(line):
            found[name.decode()] = float(number) * UNITS[unit]
    return found


class Shell:
    def __init__(self, binary, home, cwd):
        env = dict(
            os.environ,
            HOME=str(home),
            XDG_CONFIG_HOME=str(home / ".config"),
            XDG_STATE_HOME=str(home / ".local/state"),
            XDG_CACHE_HOME=str(home / ".cache"),
            XDG_DATA_HOME=str(home / ".local/share"),
            TERM="xterm-256color",
            SPARSH_PROMPT_PROFILE="1",
        )
        env.pop("NO_COLOR", None)
        self.started = time.perf_counter()
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            os.chdir(cwd)
            os.execvpe(binary, [binary], env)
        self.pending = b""

    def read_until(self, predicate, timeout=15.0):
        """Reads until predicate(accumulated) is true; returns (bytes, time-of-satisfaction)."""
        buffer = self.pending
        self.pending = b""
        limit = time.perf_counter() + timeout
        while time.perf_counter() < limit:
            if predicate(buffer):
                return buffer, time.perf_counter()
            ready, _, _ = select.select([self.fd], [], [], 0.002)
            if not ready:
                continue
            try:
                data = os.read(self.fd, 65536)
            except OSError:
                break
            if b"\x1b[6n" in data:
                os.write(self.fd, b"\x1b[1;1R")
            buffer += data
        raise TimeoutError(f"not ready after {timeout}s; tail={buffer[-300:]!r}")

    def close(self):
        try:
            os.write(self.fd, b"\x04")
            os.close(self.fd)
        except OSError:
            pass
        try:
            os.waitpid(self.pid, 0)
        except ChildProcessError:
            pass


def wait_prompt(shell):
    """Returns (buffer, glyph time, probe-echo time)."""
    buffer, _ = shell.read_until(lambda b: b"pre_read=" in b and GLYPH in b[b.rindex(b"pre_read="):])
    glyph_at = time.perf_counter()
    os.write(shell.fd, PRINTABLE)
    after, echoed = shell.read_until(lambda b: PRINTABLE in b)
    os.write(shell.fd, b"\x15")  # Ctrl-U clears the probe
    time.sleep(0.01)
    shell.pending = b""
    return buffer, glyph_at, echoed


def measure(shell, command):
    sent = time.perf_counter()
    os.write(shell.fd, command.encode() + b"\r")
    first, first_at = shell.read_until(lambda b: len(b) > 0)
    buffer, glyph_at, echoed = wait_prompt(shell)
    buffer = first + buffer
    profile = parse_profile(buffer)
    return {
        "submit_to_output": (first_at - sent) * 1000,
        "execute": profile.get("submit"),
        "prompt_build": profile.get("pre_read"),
        "prompt_setup": profile.get("before_native"),
        "detector_wait": profile.get("engine"),
        "redraw": (echoed - glyph_at) * 1000,
        "input_ready": (echoed - sent) * 1000,
    }


def tab_sample(shell, text, expect):
    """Types `text`, presses Tab and times until `expect` is on screen; then clears the line."""
    os.write(shell.fd, text.encode())
    # A human types, then presses Tab: let the echo settle so keystrokes are not read as one paste burst.
    time.sleep(0.25)
    while select.select([shell.fd], [], [], 0.05)[0]:
        os.read(shell.fd, 65536)
    shell.pending = b""
    sent = time.perf_counter()
    os.write(shell.fd, b"\t")
    _, seen = shell.read_until(lambda b: expect.encode() in b, timeout=5)
    os.write(shell.fd, b"\x1b")  # Escape closes the menu
    time.sleep(0.05)
    os.write(shell.fd, b"\x15")  # Ctrl-U clears the line
    time.sleep(0.05)
    shell.pending = b""
    return (seen - sent) * 1000


def run_tab_bench(shell, repo, runs):
    """First and warm Tab for a static man-page spec, a subprocess provider and a path."""
    os.write(shell.fd, f"cd {repo}\r".encode())
    wait_prompt(shell)
    rows = {}
    for label, text, expect in [
        ("tab: man-page options", "cargo build --rel", "--release"),
        ("tab: git refs (subprocess)", "git checkout mai", "main"),
        ("tab: subcommand list", "git remote sh", "show"),
        ("tab: directory", "cd ", "/"),
    ]:
        samples = [tab_sample(shell, text, expect) for _ in range(runs + 1)]
        rows[label] = (samples[0], samples[1:])
    return rows


def run(binary, home, runs, repo):
    shell = Shell(binary, home, repo.parent)
    boot_buffer, _, boot_echo = wait_prompt(shell)
    startup_ms = (boot_echo - shell.started) * 1000
    plan = [
        ("empty", [""]),
        ("pwd", ["pwd"]),
        ("echo", ["echo hello"]),
        ("cd (plain dir)", ["cd /tmp", "cd -"]),
        ("cd into git repo", [f"cd {repo}", f"cd {repo.parent}"]),
    ]
    results = {}
    for label, commands in plan:
        samples = []
        for _ in range(runs):
            for command in commands:
                samples.append(measure(shell, command))
        results[label] = samples
    tabs = run_tab_bench(shell, repo, runs)
    shell.close()
    return startup_ms, results, tabs


def report(startup_ms, results, tabs=None):
    print(f"startup to first input-ready: {startup_ms:.0f} ms")
    columns = ["submit_to_output", "execute", "prompt_build", "prompt_setup", "detector_wait", "redraw", "input_ready"]
    print(f"{'scenario':<20}" + "".join(f"{c:>20}" for c in columns))
    print(f"{'':<20}" + "".join(f"{'median / p95 ms':>20}" for _ in columns))
    for label, samples in results.items():
        cells = []
        for column in columns:
            values = [s[column] for s in samples if s[column] is not None]
            cells.append(f"{statistics.median(values):8.1f} / {percentile(values, 95):7.1f}" if values else "n/a")
        print(f"{label:<20}" + "".join(f"{c:>20}" for c in cells))
    for label, (first, warm) in (tabs or {}).items():
        print(f"{label:<30} first {first:7.1f} ms   warm median {statistics.median(warm):6.1f} / p95 {percentile(warm, 95):6.1f} ms")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--bin", default=shutil.which("sparsh") or "sparsh")
    parser.add_argument("--home", default=None, help="disposable HOME; default: a temp copy of ~/.sparsh without caches")
    parser.add_argument("--runs", type=int, default=20)
    args = parser.parse_args()
    args.home = refuse_real_home(args.home) if args.home else disposable_home()
    work = Path(tempfile.mkdtemp(prefix="sparsh-bench-"))
    repo = work / "repo"
    repo.mkdir()
    subprocess.run(["git", "-c", "init.defaultBranch=main", "init", "-q"], cwd=repo, check=True)
    (repo / "a.txt").write_text("x")
    subprocess.run(["git", "add", "."], cwd=repo, check=True)
    subprocess.run(["git", "-c", "user.email=b@b", "-c", "user.name=b", "commit", "-qm", "x"], cwd=repo, check=True)
    try:
        report(*run(args.bin, args.home, args.runs, repo))
    finally:
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    main()
