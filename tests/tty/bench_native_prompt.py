#!/usr/bin/env python3
"""Measure real PTY startup and prompt redraw latency; see PROMPT_PHASE25_PERFORMANCE.md."""
import argparse
import fcntl
import os
from pathlib import Path
import pty
import select
import shutil
import statistics
import struct
import subprocess
import tempfile
import termios
import time

from smoke import Screen
from native_prompt import fixture

BIN = os.environ.get("SPARSH_BIN", "sparsh")


def percentile(values, percent):
    ordered = sorted(values)
    return ordered[max(0, (len(ordered) * percent + 99) // 100 - 1)]


def measure_session(cwd, home, commands, env_overrides=None, cols=120):
    env = dict(os.environ, HOME=str(home), TERM="xterm-256color",
               XDG_CONFIG_HOME=str(home / ".config"), XDG_CACHE_HOME=str(home / ".cache"),
               XDG_STATE_HOME=str(home / ".local/state"),
               XDG_DATA_HOME=str(home / ".local/share"))
    env.pop("NO_COLOR", None)
    env.update(env_overrides or {})
    started = time.perf_counter()
    pid, fd = pty.fork()
    if pid == 0:
        os.chdir(cwd)
        os.execvpe(BIN, ["sparsh"], env)
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 40, cols, 0, 0))
    screen = Screen(40, cols, lambda reply: os.write(fd, reply.encode()))

    def drain(expected=None):
        last = None
        limit = time.perf_counter() + 10
        while time.perf_counter() < limit:
            ready, _, _ = select.select([fd], [], [], 0.08)
            if not ready:
                lines = [line.strip() for line in screen.text().splitlines() if line.strip()]
                completed = expected is None or any(
                    line == expected and index < len(lines) - 1
                    for index, line in enumerate(lines)
                )
                if last is not None and completed:
                    return last, screen.text()
                continue
            try:
                data = os.read(fd, 65536)
            except OSError:
                break
            if not data:
                break
            screen.feed(data)
            if "error[resolve]" in screen.text() or "prompt: " in screen.text():
                raise RuntimeError(f"prompt failed: {screen.text()[-400:]}")
            last = time.perf_counter()
        raise TimeoutError(f"PTY did not settle: {screen.text()[-400:]}")

    try:
        first, text = drain()
        if not text.strip():
            raise RuntimeError("no prompt output")
        timings = [1000 * (first - started)]
        for command in commands:
            started = time.perf_counter()
            os.write(fd, command.encode() + b"\r")
            end, text = drain(command[5:] if command.startswith("echo ") else None)
            timings.append(1000 * (end - started))
        if os.getenv("SPARSH_PROMPT_PROFILE"):
            print("\n".join(line for line in screen.text().splitlines() if "PROFILE " in line))
        return timings
    finally:
        try:
            os.kill(pid, 9)
        except OSError:
            pass
        os.waitpid(pid, 0)
        os.close(fd)


def report(label, values):
    print(f"{label}: n={len(values)} median={statistics.median(values):.1f} ms "
          f"p95={percentile(values, 95):.1f} ms min={min(values):.1f} ms max={max(values):.1f} ms")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--runs", type=int, default=20)
    parser.add_argument("--skip-git", action="store_true")
    args = parser.parse_args()
    if args.runs < 2:
        parser.error("--runs must be at least 2")
    plain_home = Path(tempfile.mkdtemp())
    empty = Path(tempfile.mkdtemp())
    home = fixture()
    rust_project = Path(tempfile.mkdtemp())
    (rust_project / "Cargo.toml").write_text('[package]\nname = "prompt-test"\nversion = "0.1.0"\n')
    binary_dir = Path(tempfile.mkdtemp())
    rustc = binary_dir / "rustc"
    rustc.write_text('#!/bin/sh\nprintf "rustc 1.98.1 (test)\\n"\n')
    rustc.chmod(0o755)
    env = {"PATH": f"{binary_dir}:{os.environ.get('PATH', '')}"}
    empty_native_home = Path(tempfile.mkdtemp())
    shutil.copytree(home / ".config/sparsh", empty_native_home / ".config/sparsh")
    empty_config = empty_native_home / ".config/sparsh/config.spar"
    empty_config.write_text(empty_config.read_text()
                            .replace("modules: modulesWithCustom(),", "modules: [],")
                            .replace("profiles: profilesWithCustom(),", "profiles: [],")
                            .replace('activeProfile: some<string>(value: "tokyo-night"),',
                                     'activeProfile: none<string>(),'))
    empty_env = dict(os.environ, HOME=str(empty_native_home),
                     XDG_CONFIG_HOME=str(empty_native_home / ".config"),
                     XDG_CACHE_HOME=str(empty_native_home / ".cache"),
                     XDG_STATE_HOME=str(empty_native_home / ".local/state"),
                     XDG_DATA_HOME=str(empty_native_home / ".local/share"),
                     SPARSH_CONFIG_TIMEOUT_SECS="180")
    subprocess.run([BIN, "-c", "reload"], cwd=empty_native_home,
                   env=empty_env, check=True, capture_output=True, timeout=190)
    git_project = Path(tempfile.mkdtemp())
    subprocess.run(["git", "init", "-q", str(git_project)], check=True)
    cases = [
        ("plain empty", empty, plain_home, {}),
        ("native no modules", rust_project, empty_native_home, env),
        ("native Rust callback", rust_project, home, env),
        ("native Git+Rust", git_project, home, env),
    ]
    for label, cwd, case_home, case_env in cases:
        if args.skip_git and label == "native Git+Rust":
            continue
        startup = []
        redraw = []
        for i in range(args.runs):
            sample = measure_session(cwd, case_home, [f"echo BENCH_{i}", f"echo WARM_{i}"], case_env)
            startup.append(sample[0])
            redraw.append(sample[1:])
        report(label + " startup", startup)
        report(label + " first redraw", [pair[0] for pair in redraw])
        report(label + " second redraw", [pair[1] for pair in redraw])


if __name__ == "__main__":
    main()
