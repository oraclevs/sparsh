#!/usr/bin/env python3
"""Interactive start to first prompt (warm compiled cache), real-config copy in a disposable HOME.
Usage: python3 tests/tty/bench_prompt_start.py LABEL=BINARY [...]   (BENCH_RUNS, default 10)"""
import fcntl, os, pty, select, shutil, statistics, struct, sys, tempfile, termios, time

RUNS = int(os.environ.get("BENCH_RUNS", "10"))


def start_once(binary, home):
    env = dict(os.environ, HOME=home, TERM="xterm-256color", XDG_CACHE_HOME=home + "/.cache", XDG_DATA_HOME=home + "/.local/share")
    pid, fd = pty.fork()
    if pid == 0:
        os.chdir(home)
        os.execve(binary, ["sparsh"], env)
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
    begin, seen = time.perf_counter(), b""
    while time.perf_counter() - begin < 15:
        ready, _, _ = select.select([fd], [], [], 0.05)
        if ready:
            try:
                data = os.read(fd, 65536)
            except OSError:
                break
            seen += data
            if b"\x1b[6n" in data:  # cursor query: reedline is about to draw the prompt
                os.write(fd, b"\x1b[1;1R")
            if "❯".encode() in seen:
                break
    elapsed = (time.perf_counter() - begin) * 1000
    os.kill(pid, 9); os.waitpid(pid, 0); os.close(fd)
    return elapsed


def main():
    for arg in sys.argv[1:]:
        label, binary = arg.split("=", 1)
        home = tempfile.mkdtemp(prefix="sparsh-start-")
        shutil.copytree(os.path.expanduser("~/.sparsh"), home + "/.sparsh", ignore=shutil.ignore_patterns(".compiled"))
        start_once(binary, home)  # compile and warm
        times = sorted(start_once(binary, home) for _ in range(RUNS))
        print(f"{label:6} first prompt: median {statistics.median(times):7.1f} ms  p95 {times[max(0, int(len(times)*0.95)-1)]:7.1f} ms  min {times[0]:.1f}")

main()
