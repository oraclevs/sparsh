#!/usr/bin/env python3
"""End-to-end editor and job-control checks in an isolated Sparsh PTY.

Usage: SPARSH_BIN=target/debug/sparsh python3 tests/tty/repl_acceptance.py
The suite creates a fresh HOME/XDG tree per case and never reads user config.
"""

import fcntl
import os
import pty
import select
import shlex
import signal
import struct
import sys
import tempfile
import termios
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
from smoke import Screen  # noqa: E402


EDITOR_ON = b"\x1b[?2004h"
EDITOR_OFF = b"\x1b[?2004l"
BIN = str(Path(os.environ.get("SPARSH_BIN", "target/debug/sparsh")).resolve())


class PtyShell:
    def __init__(self, home, wrapper=False):
        self.home = Path(home)
        env = {key: value for key, value in os.environ.items()
               if not key.startswith("SPARSH_") and key not in ("NO_COLOR",)}
        env.update(HOME=str(home), TERM="xterm-256color",
                   XDG_CONFIG_HOME=str(self.home / ".config"),
                   XDG_CACHE_HOME=str(self.home / ".cache"),
                   XDG_STATE_HOME=str(self.home / ".local/state"),
                   XDG_DATA_HOME=str(self.home / ".local/share"))
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            os.chdir(home)
            if wrapper:
                script = (f"stty -g > before.tty; {shlex.quote(BIN)}; "
                          "stty -g > after.tty; echo __WRAPPER_DONE__")
                os.execvpe("/bin/sh", ["sh", "-c", script], env)
            os.execvpe(BIN, [BIN], env)
        self.screen = Screen(30, 100, lambda reply: os.write(self.fd, reply.encode()))
        self.resize(30, 100)
        self.transcript = bytearray()
        self.read_until(EDITOR_ON, 10)
        self.drain(0.08)

    def resize(self, rows, cols):
        fcntl.ioctl(self.fd, termios.TIOCSWINSZ,
                    struct.pack("HHHH", rows, cols, 0, 0))
        self.screen = Screen(rows, cols, lambda reply: os.write(self.fd, reply.encode()))

    def send(self, data):
        os.write(self.fd, data.encode() if isinstance(data, str) else data)

    def read_until(self, marker, timeout=5):
        seen = bytearray()
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            ready, _, _ = select.select([self.fd], [], [],
                                        max(0, min(0.05, deadline - time.monotonic())))
            if not ready:
                continue
            try:
                chunk = os.read(self.fd, 65536)
            except OSError:
                break
            if not chunk:
                break
            seen.extend(chunk)
            self.transcript.extend(chunk)
            self.screen.feed(chunk)
            if marker in seen:
                return bytes(seen)
        tail = bytes(self.transcript[-1200:]).decode("utf-8", "replace")
        raise AssertionError(f"timed out waiting for {marker!r}; terminal tail:\n{tail}")

    def read_submission(self, timeout=5):
        """Wait for Reedline to leave the old edit and enter a fresh prompt."""
        seen = bytearray()
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            ready, _, _ = select.select([self.fd], [], [],
                                        max(0, min(0.05, deadline - time.monotonic())))
            if not ready:
                continue
            try:
                chunk = os.read(self.fd, 65536)
            except OSError:
                break
            if not chunk:
                break
            seen.extend(chunk)
            self.transcript.extend(chunk)
            self.screen.feed(chunk)
            off = seen.find(EDITOR_OFF)
            if off >= 0 and seen.find(EDITOR_ON, off + len(EDITOR_OFF)) >= 0:
                self.drain(0.04)
                return bytes(seen)
        tail = bytes(self.transcript[-1200:]).decode("utf-8", "replace")
        raise AssertionError(f"timed out waiting for a fresh prompt; terminal tail:\n{tail}")

    def drain(self, seconds=0.2):
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            ready, _, _ = select.select([self.fd], [], [], 0.02)
            if ready:
                try:
                    chunk = os.read(self.fd, 65536)
                except OSError:
                    return
                if not chunk:
                    return
                self.transcript.extend(chunk)
                self.screen.feed(chunk)

    def command(self, text, timeout=5):
        self.send(text + "\r")
        return self.read_submission(timeout)

    def wait_for_foreground_job(self, timeout=3):
        """Wait until the child owns the terminal before sending a tty signal.

        Reedline disables bracketed paste before Sparsh spawns a command, so
        EDITOR_OFF alone is too early: an immediate Ctrl+C would hit Sparsh.
        """
        shell_pgid = os.getpgid(self.pid)
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            job_pgid = os.tcgetpgrp(self.fd)
            if job_pgid != shell_pgid:
                return job_pgid
            time.sleep(0.01)
        raise AssertionError("foreground job never acquired the terminal")

    def close(self):
        try:
            os.kill(self.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        try:
            os.waitpid(self.pid, 0)
        except ChildProcessError:
            pass
        os.close(self.fd)


def require_file(home, name, expected):
    path = Path(home) / name
    assert path.read_text() == expected, f"{name}: {path.read_text()!r} != {expected!r}"


def unicode_editing(shell, home):
    shell.send("echo AéZ")
    shell.send("\x1b[D\x7fΩ\x05 > unicode.txt\r")
    shell.read_submission()
    require_file(home, "unicode.txt", "AΩZ\n")


def bracketed_multiline_paste(shell, home):
    shell.send("\x1b[200~echo first > one.txt\necho second > two.txt\x1b[201~")
    shell.drain()
    assert not (Path(home) / "one.txt").exists(), "paste executed without review"
    shell.send("\r")
    shell.read_until(b"[e]xecute")
    assert not (Path(home) / "one.txt").exists(), "paste executed before approval"
    shell.send("e\r")
    shell.read_until(EDITOR_ON)
    require_file(home, "one.txt", "first\n")
    require_file(home, "two.txt", "second\n")


def resize_and_redraw(shell, home):
    shell.send("echo resize-ok")
    shell.drain()
    shell.resize(36, 112)
    shell.drain()
    shell.send(" > resized.txt\r")
    shell.read_submission()
    require_file(home, "resized.txt", "resize-ok\n")
    shell.command("stty size > size.txt")
    require_file(home, "size.txt", "36 112\n")


def ctrl_c_and_foreground(shell, home):
    shell.send("echo cancelled > cancelled.txt\x03")
    shell.read_submission()
    assert not (Path(home) / "cancelled.txt").exists(), "Ctrl+C ran a cancelled line"
    shell.command("echo editor-ready > editor.txt")
    require_file(home, "editor.txt", "editor-ready\n")
    shell.send("sleep 10\r")
    shell.read_until(EDITOR_OFF)
    shell.wait_for_foreground_job()
    started = time.monotonic()
    shell.send("\x03")
    shell.read_until(EDITOR_ON, 3)
    assert time.monotonic() - started < 3, "Ctrl+C did not interrupt foreground sleep"
    shell.command("echo after-signal > after.txt")
    require_file(home, "after.txt", "after-signal\n")


def background_and_wait(shell, home):
    shell.command("sleep 10 &")
    jobs = shell.command("jobs")
    assert b"Running" in jobs and b"sleep 10 &" in jobs, jobs.decode("utf-8", "replace")
    shell.command("kill %1")
    shell.command("wait %1")
    shell.command("echo background-ready > background.txt")
    require_file(home, "background.txt", "background-ready\n")


def ctrl_z_bg_fg(shell, home):
    shell.send("sleep 10\r")
    shell.read_until(EDITOR_OFF)
    shell.wait_for_foreground_job()
    shell.send("\x1a")
    shell.read_until(EDITOR_ON, 3)
    jobs = shell.command("jobs")
    assert b"Stopped" in jobs and b"sleep 10" in jobs, jobs.decode("utf-8", "replace")
    shell.command("bg %1")
    jobs = shell.command("jobs")
    assert b"Running" in jobs and b"sleep 10" in jobs, jobs.decode("utf-8", "replace")
    shell.send("fg %1\r")
    shell.read_until(EDITOR_OFF)
    shell.wait_for_foreground_job()
    shell.send("\x03")
    shell.read_until(EDITOR_ON, 3)
    shell.command("echo job-ready > job.txt")
    require_file(home, "job.txt", "job-ready\n")


def ctrl_d_and_terminal_restore(shell, home):
    shell.send("\x04")
    shell.read_until(b"__WRAPPER_DONE__", 5)
    before = (Path(home) / "before.tty").read_text()
    after = (Path(home) / "after.tty").read_text()
    assert before == after, f"terminal settings changed: {before!r} -> {after!r}"


def repl_external_editor_save_and_discard(shell, home):
    editor = Path(home) / "save-editor"
    editor.write_text("#!/bin/sh\nprintf '%s\\n' 'fn ready() -> string { return \"save-ok\"; };' > \"$1\"\n")
    editor.chmod(0o700)
    shell.command(f"export EDITOR={editor}")
    saved = shell.command("repl --editor")
    assert b"session updated" in saved, saved.decode("utf-8", "replace")
    # Ordinary shell calls run for effects and keep their return value in `_`.
    assert b"save-ok" in shell.command("println(value: ready())"), "saved function did not execute"

    discard = Path(home) / "discard-editor"
    discard.write_text("#!/bin/sh\nprintf '%s\\n' 'fn discarded() -> int { return 1; };' > \"$1\"\nexit 1\n")
    discard.chmod(0o700)
    shell.command(f"export EDITOR={discard}")
    rejected = shell.command("repl --editor")
    assert b"nothing applied" in rejected, rejected.decode("utf-8", "replace")
    assert b"save-ok" in shell.command("println(value: ready())"), "discard replaced the live session"
    assert b"error[" in shell.command("discarded()"), "discarded function remained live"


def private_repl_discards_declarations_and_history(shell, home):
    def submit_block(source):
        # srepl accepts a complete Spar block only after a blank line.
        shell.send(source + "\r\r")
        return shell.read_submission()

    shell.command('fn publicFn() -> string { return "public-ok"; };')
    shell.command("srepl")
    blocked = submit_block("stealth off")
    assert b"history disabled until Ctrl-D" in blocked, "srepl allowed history to resume"
    submit_block('fn privateFn() -> string { return "private-ok"; };')
    assert b"private-ok" in submit_block("privateFn()"), "private function was unavailable inside srepl"
    shell.send("\x04")
    shell.read_submission()
    assert b"public-ok" in shell.command("println(value: publicFn())"), "public function was lost on srepl exit"
    history = (Path(home) / ".local/state/sparsh/history").read_bytes()
    assert b"privateFn" not in history, "private declaration was saved in history"
    assert b"error[" in shell.command("privateFn()"), "private function remained live after srepl exit"


def detector_cache_refresh(shell, _home):
    shell.command("reload", timeout=90)
    assert b"detector cache cleared" in shell.command("prompt cache clear"), "detector refresh confirmation missing"


def explicit_cd_bookmark(shell, home):
    saved = Path(home) / "saved-project"
    saved.mkdir()
    shell.command(f"cd {saved}")
    shell.command("cd -s work")
    shell.command("cd /")
    shell.command("cd --saved work")
    assert str(saved).encode() in shell.command("pwd"), "saved directory did not resolve"
    shell.command("cd --forget work")
    assert b"work" not in shell.command("cd --list"), "forgotten bookmark is still listed"


def main():
    if not Path(BIN).is_file():
        raise SystemExit(f"missing Sparsh binary: {BIN}")
    cases = [
        ("Unicode grapheme editing", unicode_editing, False),
        ("bracketed multiline paste review and execution", bracketed_multiline_paste, False),
        ("terminal resize and editor redraw", resize_and_redraw, False),
        ("Ctrl+C editor and foreground cancellation", ctrl_c_and_foreground, False),
        ("background jobs and wait", background_and_wait, False),
        ("Ctrl+Z, bg and fg job control", ctrl_z_bg_fg, False),
        ("Ctrl+D exit restores terminal settings", ctrl_d_and_terminal_restore, True),
        ("repl --editor saves and discards transactionally", repl_external_editor_save_and_discard, False),
        ("srepl discards private declarations and history", private_repl_discards_declarations_and_history, False),
        ("prompt detector cache can be refreshed explicitly", detector_cache_refresh, False),
        ("explicit cd bookmarks save, resolve and forget", explicit_cd_bookmark, False),
    ]
    failed = 0
    for label, check, wrapper in cases:
        with tempfile.TemporaryDirectory(prefix="sparsh-repl-pty-") as home:
            shell = None
            try:
                shell = PtyShell(home, wrapper=wrapper)
                check(shell, home)
                print(f"ok   {label}")
            except Exception as error:
                failed += 1
                print(f"FAIL {label}: {error}")
                if shell is not None:
                    print(bytes(shell.transcript[-1200:]).decode("utf-8", "replace"))
            finally:
                if shell is not None:
                    shell.close()
    print(f"{len(cases) - failed}/{len(cases)} REPL PTY cases passed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
