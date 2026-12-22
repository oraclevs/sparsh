#!/usr/bin/env python3
"""PTY checks for builtin output: tables and records at a terminal, typed pipelines,
NO_COLOR, and typed diagnostics. Usage: SPARSH_BIN=target/release/sparsh python3 tests/tty/output_pty.py"""
import os, re, sys, tempfile

sys.path.insert(0, os.path.dirname(__file__))
from smoke import run  # noqa: E402

CWD = tempfile.mkdtemp()
RESULTS = []
COLOR = re.compile(rb"\x1b\[(?:[0-9;]*;)?(?:3[0-7]|9[0-7]|38|48)[;m]")


def case(label, steps, predicate, env=None, wait=0.8):
    home = tempfile.mkdtemp(prefix="sparsh-out-")
    shots, raws = run(steps, CWD, wait=wait, home=home, env_overrides=env, include_raw=True)
    ok = predicate(shots[-1], b"".join(raws[1:]))
    RESULTS.append(ok)
    print(("ok   " if ok else "FAIL ") + label)
    if not ok:
        print(shots[-1])


SETUP = "abbr add gs 'git status'\r"

case("a list builtin is a table with a row count", [SETUP, "abbr\r"],
     lambda s, r: "╭" in s and "gs" in s and "git status" in s and "1 row" in s)
case("help is sectioned and colored at a terminal", ["help config\r"],
     lambda s, r: "USAGE" in s and "OPTIONS" in s and "EXAMPLES" in s and COLOR.search(r) is not None)
case("NO_COLOR removes every color from help and tables", ["help config\r", SETUP, "abbr\r"],
     lambda s, r: b"USAGE" in r and "git status" in s and COLOR.search(r) is None, env={"NO_COLOR": "1"})
case("a record builtin is a key/value view", ["config status\r"],
     lambda s, r: "state" in s and "active generation" in s and "safe mode" in s)
case("a builtin feeds a typed pipeline", [SETUP, 'abbr | where(predicate: |entry| entry.name == "gs") | map(transform: |entry| entry.expansion.asStr())\r'],
     lambda s, r: '["git status"]' in s)
case("typed diagnostics show code, command and help", ["config rollback 7\r"],
     lambda s, r: "error[config.rollback]" in s and "--> config rollback 7" in s and "help:" in s)
case("the result stays available as _", ["use pkg std::data::{take};\r", "config status\r", "_ | take(count: 2)\r"],
     lambda s, r: "state" in s and "config root" in s and "2 rows" in s)
sys.exit(0 if all(RESULTS) else 1)
