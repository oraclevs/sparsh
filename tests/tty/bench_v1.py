#!/usr/bin/env python3
"""Release-build startup and output latency, run against one or more binaries with a
disposable HOME. Usage: python3 tests/tty/bench_v1.py LABEL=BINARY [LABEL=BINARY ...]
Prints median and p95 of N runs per scenario (N from BENCH_RUNS, default 30)."""
import os, statistics, subprocess, sys, tempfile, time

RUNS = int(os.environ.get("BENCH_RUNS", "30"))
CONFIG = ('struct SparshConfig { aliases: List<Record> = []; };\n'
          'function configuration() -> SparshConfig { return SparshConfig(); };\n')


def home_with_config(real=False):
    home = tempfile.mkdtemp(prefix="sparsh-bench-")
    if real:
        import shutil
        source = os.path.expanduser("~/.sparsh")
        shutil.copytree(source, os.path.join(home, ".sparsh"), ignore=shutil.ignore_patterns(".compiled"))
    else:
        os.makedirs(os.path.join(home, ".sparsh", "src"))
        open(os.path.join(home, ".sparsh", "src", "config.spar"), "w").write(CONFIG)
    return home


def env_for(home):
    return dict(os.environ, HOME=home, XDG_CACHE_HOME=home + "/.cache", XDG_DATA_HOME=home + "/.local/share",
                XDG_CONFIG_HOME=home + "/.config")


def measure(binary, home, args):
    env = env_for(home)
    subprocess.run([binary] + args, env=env, capture_output=True)  # warm: fills caches
    times = []
    for _ in range(RUNS):
        start = time.perf_counter()
        subprocess.run([binary] + args, env=env, capture_output=True)
        times.append((time.perf_counter() - start) * 1000)
    times.sort()
    return statistics.median(times), times[max(0, int(len(times) * 0.95) - 1)]


def cold_after_upgrade():
    """First start with no usable generation (what an upgrade or a first run does): compile in a
    worker process, publish, restore. One fresh HOME per run."""
    binaries = [arg.split("=", 1) for arg in sys.argv[1:]]
    cells = []
    for label, binary in binaries:
        times = []
        for _ in range(max(5, RUNS // 3)):
            home = home_with_config(True)
            start = time.perf_counter()
            subprocess.run([binary, "-c", "true"], env=env_for(home), capture_output=True)
            times.append((time.perf_counter() - start) * 1000)
        times.sort()
        cells.append(f"{statistics.median(times):9.1f} / {times[max(0, int(len(times) * 0.95) - 1)]:9.1f} ms ")
    print(f"{'first start, real config, no generation (cold)':46}" + "".join(f"{c:>24}" for c in cells))




def main():
    binaries = [arg.split("=", 1) for arg in sys.argv[1:]]
    scenarios = [
        ("start, minimal config (cache hit)", False, ["-c", "true"], False),
        ("start, no config", None, ["-c", "true"], False),
        ("start, real ~/.sparsh config (cache hit)", True, ["-c", "true"], False),
        ("start, safe mode", False, ["--safe", "-c", "true"], True),
        ("builtin text output: alias", False, ["-c", "alias"], False),
        ("builtin text output: type ls", False, ["-c", "type ls"], False),
        ("builtin value pipeline: abbr |> take", False, ["-c", "abbr |> take(count: 1)"], True),
        ("help page as text", False, ["-c", "help abbr"], False),
        ("help page as record + to json", False, ["-c", "help abbr |> to json"], True),
        ("config generations (3 retained)", False, ["-c", "config generations"], True),
        ("commands after reload: reload; true", False, ["-c", "reload; true"], False),
        ("config rollback + back (2 swaps)", False, ["-c", "config rollback 1; config rollback 3"], True),
        ("prompt status under -c (no config prompt)", False, ["-c", "prompt status"], True),
        ("prompt profile list under -c (real config)", True, ["-c", "prompt profile list"], True),
        ("start, hanging source already recorded (fallback)", "hang", ["-c", "true"], True),
    ]
    print(f"{'scenario':46}" + "".join(f"{label:>24}" for label, _ in binaries))
    for name, real, args, new_only in scenarios:
        cells = []
        for label, binary in binaries:
            if new_only and label != binaries[-1][0]:
                cells.append(f"{'n/a':>24}")
                continue
            home = home_with_config(True) if real is True else (tempfile.mkdtemp(prefix="sparsh-bench-") if real is None else home_with_config())
            if real == "hang":
                open(os.path.join(home, ".sparsh", "src", "config.spar"), "w").write(
                    CONFIG.replace("return SparshConfig(); }", "while true { } return SparshConfig(); }", 1))
                env = dict(env_for(home), SPARSH_CONFIG_TIMEOUT_SECS="1")
                subprocess.run([binary, "-c", "true"], env=env, capture_output=True)  # records the failure once
            if "config generations" in name or "rollback" in name:
                for i in range(3):
                    open(os.path.join(home, ".sparsh", "src", "config.spar"), "a").write(f"// {i}\n")
                    subprocess.run([binary, "-c", "reload"], env=env_for(home), capture_output=True)
            median, p95 = measure(binary, home, args)
            cells.append(f"{median:9.1f} / {p95:9.1f} ms ")
        print(f"{name:46}" + "".join(f"{c:>24}" for c in cells))


main()
cold_after_upgrade()
