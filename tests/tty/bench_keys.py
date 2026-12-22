#!/usr/bin/env python3
"""Measure ordinary key-to-display latency in a disposable Sparsh PTY.

Usage: python3 tests/tty/bench_keys.py --bin /path/to/sparsh --runs 40
The script uses synthetic directories and an isolated HOME; no user history is read.
"""

import argparse
import fcntl
import json
import os
import pty
import select
import signal
import statistics
import struct
import subprocess
import tempfile
import termios
import time
from pathlib import Path

GLYPH = "❯".encode()


def read_until(fd, marker, timeout=15):
    data = b""
    deadline = time.perf_counter() + timeout
    while time.perf_counter() < deadline:
        ready, _, _ = select.select([fd], [], [], 0.01)
        if not ready:
            continue
        try:
            chunk = os.read(fd, 65536)
        except OSError as error:
            raise RuntimeError("PTY closed before expected redraw") from error
        data += chunk
        if b"\x1b[6n" in chunk:
            os.write(fd, b"\x1b[1;1R")
        if marker in data:
            return data
    raise TimeoutError("shell did not render the expected prompt or key")


def drain(fd):
    while select.select([fd], [], [], 0.03)[0]:
        try:
            os.read(fd, 65536)
        except OSError:
            return


def percentile(samples, fraction):
    values = sorted(samples)
    return values[min(len(values) - 1, int((len(values) - 1) * fraction + 0.999))]


def measure(binary, home, cwd, extra_path, prefix, runs):
    env = dict(
        os.environ,
        HOME=str(home),
        XDG_CONFIG_HOME=str(home / "config"),
        XDG_STATE_HOME=str(home / "state"),
        XDG_CACHE_HOME=str(home / "cache"),
        XDG_DATA_HOME=str(home / "data"),
        TERM="xterm-256color",
        SPARSH_PROMPT_PROFILE="1",
        PATH=f"{extra_path}:{os.environ.get('PATH', '')}" if extra_path else os.environ.get("PATH", ""),
    )
    started = time.perf_counter()
    pid, fd = pty.fork()
    if pid == 0:
        os.chdir(cwd)
        os.execvpe(binary, [binary], env)
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
    try:
        read_until(fd, GLYPH)
        startup_ms = (time.perf_counter() - started) * 1000
        if prefix:
            os.write(fd, b"\x1b[200~" + prefix.encode() + b"\x1b[201~")
            time.sleep(0.1)
            drain(fd)
        samples = []
        for index in range(runs):
            sent = time.perf_counter()
            os.write(fd, b"~")
            read_until(fd, b"~" * (index + 1))
            samples.append((time.perf_counter() - sent) * 1000)
        assert len(samples) == runs
    finally:
        os.kill(pid, signal.SIGTERM)
        _, _, usage = os.wait4(pid, 0)
        os.close(fd)
    return startup_ms, samples, usage.ru_maxrss


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--bin", required=True)
    parser.add_argument("--runs", type=int, default=40)
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("--runs must be positive")
    with tempfile.TemporaryDirectory(prefix="sparsh-keys-") as temporary:
        root = Path(temporary)
        repo = root / "repo"
        repo.mkdir()
        subprocess.run(["git", "init", "-q", str(repo)], check=True)
        (repo / "a.txt").write_text("fixture\n")
        large_repo = root / "large-repo"
        large_repo.mkdir()
        subprocess.run(["git", "init", "-q", str(large_repo)], check=True)
        for group in range(50):
            nested = large_repo / "src" / f"module-{group:02}"
            nested.mkdir(parents=True)
            for index in range(100):
                (nested / f"file-{index:03}.spar").write_text("fn main() -> int { return 1; };\n")
        subprocess.run(["git", "-C", str(large_repo), "add", "."], check=True)
        large_dir = root / "large-dir"
        large_dir.mkdir()
        for index in range(1000):
            (large_dir / f"file-{index:04}").touch()
        path_dirs = []
        for index in range(100):
            path = root / "path" / str(index)
            path.mkdir(parents=True)
            path_dirs.append(str(path))
        slow_git = root / "slow-git"
        slow_git.mkdir()
        fake_git = slow_git / "git"
        fake_git.write_text("#!/bin/sh\nsleep 2\n")
        fake_git.chmod(0o755)
        cases = [
            ("plain", repo, "", ""),
            ("large git repository", large_repo, "", "echo ready"),
            ("long line", repo, "", "q" * 2000),
            ("large directory hint", large_dir, "", "cat file-"),
            ("100 PATH directories", repo, ":".join(path_dirs), "missing-command"),
            ("large history", repo, "", "echo history-"),
            ("slow git detector", repo, str(slow_git), ""),
        ]
        for name, cwd, path, prefix in cases:
            home = root / ("home-" + name.replace(" ", "-"))
            home.mkdir()
            if name == "large history":
                history = home / "state/sparsh/history"
                history.parent.mkdir(parents=True)
                with history.open("w") as output:
                    for index in range(10_000):
                        output.write(json.dumps({"t": "cmd", "ts": index, "cmd": f"echo history-{index}", "cwd": str(repo), "kind": "command"}) + "\n")
            cold, _, _ = measure(args.bin, home, cwd, path, prefix, 1)
            warm, samples, peak_rss = measure(args.bin, home, cwd, path, prefix, args.runs)
            print(
                f"{name}: cold_prompt_ms={cold:.2f} warm_prompt_ms={warm:.2f} "
                f"key_median_ms={statistics.median(samples):.3f} "
                f"key_p95_ms={percentile(samples, 0.95):.3f} "
                f"key_max_ms={max(samples):.3f} peak_rss_kb={peak_rss} n={len(samples)}"
            )


if __name__ == "__main__":
    main()
