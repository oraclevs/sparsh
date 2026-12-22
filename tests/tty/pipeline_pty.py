#!/usr/bin/env python3
"""Real-terminal checks for unified pipes and Ctrl+C cleanup.

Usage: SPARSH_BIN=target/debug/sparsh python3 tests/tty/pipeline_pty.py
"""

import os
import sys
import tempfile
import time

sys.path.insert(0, os.path.dirname(__file__))
import smoke  # noqa: E402


def check(label, steps, predicate, wait=0.8):
    with tempfile.TemporaryDirectory(prefix="sparsh-pipe-pty-") as home:
        shots = smoke.run(steps, home, home=home, wait=wait)
        ok = predicate(shots)
    print(("ok   " if ok else "FAIL ") + label)
    if not ok:
        print(shots[-1])
    return ok


def child_process_group_gone(home):
    try:
        with open(os.path.join(home, "pipeline-child.pid"), encoding="ascii") as pid_file:
            pgid = int(pid_file.read())
    except (OSError, ValueError):
        return False
    for _ in range(20):
        try:
            os.killpg(pgid, 0)
        except ProcessLookupError:
            return True
        time.sleep(0.05)
    return False


def main():
    binary = os.environ.get("SPARSH_BIN", "sparsh")
    smoke.BIN = os.path.abspath(binary) if os.path.sep in binary else binary
    mixed_cleanup = {}
    results = [
        check(
            "ls binds the implicit source for select at a terminal",
            [
                lambda home: open(os.path.join(home, "pipeline-entry"), "w").close(),
                'ls | select(fields:["name"])\r',
            ],
            lambda shots: "pipeline-entry" in shots[-1]
            and "missing arguments" not in shots[-1]
            and "undefined function" not in shots[-1],
        ),
        check(
            "encoded value reaches an external stage at a terminal",
            ["pwd | to json | cat\r"],
            lambda shots: '"' in shots[-1] and shots[-1].count("╰─ ❯") >= 1,
        ),
        check(
            "Ctrl+C cancels a running byte pipeline and returns to the editor",
            ["sleep 10 | cat\r", "\x03", "echo pipeline-ready\r"],
            lambda shots: "pipeline-ready" in shots[-1]
            and shots[-1].count("╰─ ❯") >= 1,
            wait=0.55,
        ),
        check(
            "Ctrl+C cancels a mixed pipeline and reaps its process group",
            [
                "pwd | to json | sh -c 'echo $$ > pipeline-child.pid; exec sleep 10'\r",
                "\x03",
                "echo mixed-ready\r",
                lambda home: mixed_cleanup.update(done=child_process_group_gone(home)),
            ],
            lambda shots: "mixed-ready" in shots[-1]
            and shots[-1].count("╰─ ❯") >= 1
            and mixed_cleanup.get("done", False),
            wait=0.55,
        ),
    ]
    return 0 if all(results) else 1


if __name__ == "__main__":
    sys.exit(main())
