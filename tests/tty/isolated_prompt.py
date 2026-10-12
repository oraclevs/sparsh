#!/usr/bin/env python3
"""Exercise managed prompt workers through a real terminal and process tree."""
import fcntl
import os
import re
from pathlib import Path
import pty
import select
import signal
import struct
import subprocess
import tempfile
import termios
import time

from smoke import Screen

ROOT = Path(__file__).resolve().parents[2]
BIN = os.environ["SPARSH_BIN"]
SPAR = os.environ["SPAR_BIN"]
SDK = os.environ["SPARSH_SDK_PATH"]


def fixture(body, deadline, probe=None):
    home = Path(tempfile.mkdtemp())
    package = home / ".sparsh"
    (package / "src").mkdir(parents=True)
    (package / "spar.package.spar").write_text(
        'struct Package { name: str = "worker-test"; version: str = "0.1.0"; '
        'kind: str = "config"; entry: str = "src/config.spar"; };\n'
        f'struct Dependencies {{ sparsh: str = "path:{SDK}"; }};\n'
    )
    command_import = 'import pkg { run, CommandOutput, CommandError } from "std/command";\n' if probe else ""
    if probe:
        body = (
            'var ignored: ShellResult<CommandOutput, CommandError> = run('
            f'program: "sh", args: ["-c", "printf blocked > {probe}"], '
            'cwd: context.cwd, stdout: "capture", stderr: "capture", '
            'check: false, timeoutMs: 500); '
        ) + body
    (package / "src/config.spar").write_text(
        command_import
        + 'import pkg { SparshConfig, SparshPrompt, '
        'SparshPromptModule, SparshPromptDetector, SparshPromptContext, '
        'SparshPromptSegment } from "sparsh";\n'
        
        f'fn detect(context: SparshPromptContext) -> ShellResult<Record, str> {{ {body} }};\n'
        'fn show(context: SparshPromptContext, data: Record) -> List<SparshPromptSegment> '
        '{ return [SparshPromptSegment(text: data.label.asStr())]; };\n'
        'fn configuration() -> SparshConfig { return SparshConfig(prompt: some(value: SparshPrompt('
        'modules: [SparshPromptModule(id: "test", '
        'detector: SparshPromptDetector(callback: some(value: detect)), '
        f'render: show, execution: "isolated", cacheMs: 0, deadlineMs: {deadline}, '
        'allowHostRead: true)], enabled: ["test"]))); };\n'
    )
    subprocess.run([SPAR, "install", "--offline"], cwd=package, check=True, capture_output=True)
    subprocess.run([SPAR, "check", "src/config.spar"], cwd=package, check=True, capture_output=True)
    return home


class Terminal:
    def __init__(self, home):
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            os.chdir(tempfile.gettempdir())
            os.execve(BIN, ["sparsh"], dict(os.environ, HOME=str(home), TERM="xterm-256color"))
        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
        self.screen = Screen(40, 120, lambda answer: os.write(self.fd, answer.encode()))
        self.output = bytearray()
        self.seen = set()

    def children(self):
        path = Path(f"/proc/{self.pid}/task/{self.pid}/children")
        return {int(value) for value in path.read_text().split()}

    def drain(self, seconds):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            self.seen.update(self.children())
            ready, _, _ = select.select([self.fd], [], [], 0.01)
            if ready:
                try:
                    data = os.read(self.fd, 65536)
                except OSError:
                    break
                if not data:
                    break
                self.output.extend(data)
                self.screen.feed(data)
        return self.output.decode(errors="replace")

    def send(self, command):
        os.write(self.fd, command.encode() + b"\r")

    def close(self):
        os.kill(self.pid, signal.SIGKILL)
        os.waitpid(self.pid, 0)
        os.close(self.fd)


def main():
    probe = ROOT / "target" / f"prompt-worker-write-probe-{os.getpid()}"
    fast = fixture('return ok(value: {label: "worker-ok";});', 5000, probe)
    terminal = Terminal(fast)
    try:
        assert "worker-ok" in terminal.drain(3.0), terminal.output[-500:]
        first = terminal.children()
        assert len(first) == 1, first
        assert not probe.exists(), "isolated worker wrote to the host filesystem"
        terminal.send("prompt inspect test")
        inspection = re.sub(r"\x1b\[[0-9;?]*[A-Za-z]", "", terminal.drain(1.0))
        # `prompt inspect` is a record: `key │ value` rows.
        assert re.search(r"execution\s*│\s*isolated worker", inspection), inspection[-500:]
        assert re.search(r"deadline\s*│\s*5000 ms", inspection), inspection[-500:]
        assert "host writes: blocked" in inspection and "network: blocked" in inspection, inspection[-500:]
        terminal.send("echo reuse")
        assert "reuse" in terminal.drain(1.0)
        assert terminal.children() == first, "worker was not reused"
        killed = next(iter(first))
        os.kill(killed, signal.SIGKILL)
        terminal.send("echo after-crash")
        assert "after-crash" in terminal.drain(1.0)
        assert not Path(f"/proc/{killed}").exists(), "crashed worker was not reaped"
        terminal.send("echo recovered")
        assert "recovered" in terminal.drain(1.0)
        assert "worker-ok" in terminal.screen.text(), "worker did not restart"
    finally:
        terminal.close()
        probe.unlink(missing_ok=True)

    looping = fixture('while true {} return ok(value: {label: "never";});', 1000)
    terminal = Terminal(looping)
    try:
        assert "deadline exceeded" in terminal.drain(3.0)
        assert terminal.seen, "no worker process was observed"
        assert all(not Path(f"/proc/{pid}").exists() for pid in terminal.seen), "timed-out worker remained alive"
        terminal.send("echo after-timeout")
        assert "after-timeout" in terminal.drain(2.0)
    finally:
        terminal.close()
    print("isolated prompt PTY: output, reuse, host write denial, crash recovery, deadline, reaping passed")


if __name__ == "__main__":
    main()
