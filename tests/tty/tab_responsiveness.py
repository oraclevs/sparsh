#!/usr/bin/env python3
"""A stalled completion callback must not stall the editor's next keystroke."""

import os
import tempfile
import time
from pathlib import Path

import completion_pty
import smoke


def main():
    smoke.BIN = os.environ.get("SPARSH_BIN", "sparsh")
    repo = Path(__file__).resolve().parents[2]
    with tempfile.TemporaryDirectory(prefix="sparsh-tab-deadline-") as temporary:
        root = Path(temporary)
        home = root / "home"
        work = root / "work"
        home.mkdir()
        work.mkdir()
        source = home / ".config/sparsh/completions.spar"
        source.parent.mkdir(parents=True)
        (source.parent / "config.spar").write_text(
            "struct SparshConfig {};\n"
            "fn configure() -> SparshConfig { return SparshConfig(); };\n"
        )
        source.write_text(
            (repo / "examples/sparsh_types.spar").read_text()
            + "\n"
            + completion_pty.USER_COMPLETIONS
        )
        worker = root / "slow-worker"
        marker = root / "worker-started"
        worker.write_text(f"#!/bin/sh\nprintf called > '{marker}'\nexec sleep 10\n")
        worker.chmod(0o700)
        shots = smoke.run(
            ["mytool --target ", "\t", "x", "\x03", "\x04"],
            work,
            wait=0.2,
            home=home,
            env_overrides={"SPARSH_COMPLETION_WORKER_EXE": str(worker)},
            argv=[smoke.BIN],
        )
        assert marker.exists(), "the slow completion callback was not invoked"
        assert "mytool --target x" in shots[3], shots[3]
        marker.unlink()
        for mode in ("--safe", "--no-config"):
            screen = smoke.run(
                ["mytool --mo", "\t", "\x15", "mytool --target ", "\t", "x", "\x03", "\x04"],
                work,
                wait=0.2,
                home=home,
                env_overrides={"SPARSH_COMPLETION_WORKER_EXE": str(worker)},
                argv=[smoke.BIN, mode],
            )
            assert not marker.exists(), f"{mode} started user completion code"
            assert "--mode" not in screen[2], screen[2]
            assert "mytool-alpha" not in screen[5], screen[5]
            assert "mytool --target x" in screen[6], screen[6]
        (work / "zzfile.txt").write_text("")
        source.write_text(
            "fn stalledSpec() -> Record {\n"
            "  var mut spin: int = 0;\n"
            "  while spin < 2000000000 { spin = spin + 1; }\n"
            "  return { mytool: { subcommands: [{ name: \"deploy\"; }]; }; };\n"
            "};\n"
            "var completions: Record = stalledSpec();\n"
            "var sparOutput: Record = { completions: completions; };\n"
        )
        replacement = (
            'var completions: Record = { other: { options: [{ name: "--should-not-load"; }]; }; };\n'
            'var sparOutput: Record = { completions: completions; };\n'
        )
        stalled = smoke.run(
            ["nosuchtool zz", "\t", "\x1b", "\x15", lambda _: source.write_text(replacement),
             "other zz", "\t", "x", "\x15", "other --sh", "\t",
             lambda _: time.sleep(5.5), "\x1b", "\t", lambda _: time.sleep(1), "\x1b", "\t", "\x03", "\x04"],
            work,
            wait=0.2,
            home=home,
            argv=[smoke.BIN],
        )
        assert "zzfile.txt" in stalled[2], stalled[2]
        assert "zzfile.txt" in stalled[7], stalled[7]
        assert "other zzfile.txtx" in stalled[8], stalled[8]
        assert "--should-not-load" not in stalled[11], stalled[11]
        assert "--should-not-load" in stalled[17], stalled[17]
    print("ok   stalled completion sources leave Tab input responsive")


if __name__ == "__main__":
    main()
