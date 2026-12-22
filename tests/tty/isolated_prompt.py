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


def fixture(body, deadline, probe=None, trusted=False):
    home = Path(tempfile.mkdtemp())
    package = home / ".config/sparsh"
    package.mkdir(parents=True)
    (package / "SparManifest.spar").write_text(
        'var sparConfig: Record = { name: "worker-test"; version: "0.1.0"; '
        'kind: "config"; entry: "config.spar";\n'
        f'dependencies: {{ sparsh: "path:{SDK}"; }}; }};\n'
    )
    command_import = 'use pkg std::command::{run, CommandOutput, CommandError};\n' if probe else ""
    if probe:
        body = (
            'var ignored: ShellResult<CommandOutput, CommandError> = run('
            f'program: "sh", args: ["-c", "printf blocked > {probe}"], '
            'cwd: context.cwd, stdout: "capture", stderr: "capture", '
            'check: false, timeoutMs: 500); '
        ) + body
    execution = ("Execution::Trusted" if trusted else
                 f"Execution::Isolated(deadlineMs: {deadline}, "
                 "allowHostRead: true, allowedEnvironment: [])")
    (package / "config.spar").write_text(
        command_import
        + 'use pkg sparsh::config::{ SparshConfig, PromptConfig };\n'
        'use pkg sparsh::compile::{ compile };\n'
        'use pkg sparsh::module::{ Module, Segment, Detector, Execution };\n'
        'use pkg sparsh::context::{ PromptContext };\n'
        'use pkg sparsh::outcome::{ DetectorOutcome };\n'
        f'fn detect(context: PromptContext) -> DetectorOutcome {{ {body} }};\n'
        'fn show(context: PromptContext, data: Record) -> List<Segment> '
        '{ return [Segment(text: data.label.asStr())]; };\n'
        'fn configure() -> SparshConfig { return SparshConfig(prompt: some<PromptConfig>(value: PromptConfig('
        'modules: [Module(id: "test", '
        'detector: Detector(run: some<fn(context: PromptContext) -> DetectorOutcome>(value: detect)), '
        f'render: show, execution: {execution})], enabled: ["test"]))); }};\n'
        'fn sparshConfigWire(config: SparshConfig) -> Record { return compile(config: config); };\n'
    )
    env = dict(os.environ, HOME=str(home), XDG_CONFIG_HOME=str(home / ".config"),
               XDG_CACHE_HOME=str(home / ".cache"), XDG_STATE_HOME=str(home / ".local/state"),
               XDG_DATA_HOME=str(home / ".local/share"), SPARSH_CONFIG_TIMEOUT_SECS="180")
    subprocess.run([SPAR, "install", "--offline"], cwd=package, env=env, check=True, capture_output=True)
    subprocess.run([SPAR, "check", "config.spar"], cwd=package, env=env, check=True, capture_output=True)
    subprocess.run([BIN, "-c", "reload"], cwd=home, env=env, check=True, capture_output=True, timeout=190)
    return home


class Terminal:
    def __init__(self, home):
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            os.chdir(tempfile.gettempdir())
            os.execve(BIN, ["sparsh"], dict(os.environ, HOME=str(home), TERM="xterm-256color",
                                           XDG_CONFIG_HOME=str(home / ".config"),
                                           XDG_CACHE_HOME=str(home / ".cache"),
                                           XDG_STATE_HOME=str(home / ".local/state"),
                                           XDG_DATA_HOME=str(home / ".local/share")))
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

    def wait_for_prompt(self, timeout=8.0):
        end = time.monotonic() + timeout
        while time.monotonic() < end and "❯" not in self.screen.text():
            self.drain(0.05)
        assert "❯" in self.screen.text(), self.output[-500:]

    def close(self):
        os.kill(self.pid, signal.SIGKILL)
        os.waitpid(self.pid, 0)
        os.close(self.fd)


def main():
    probe = ROOT / "target" / f"prompt-worker-write-probe-{os.getpid()}"
    fast = fixture('return DetectorOutcome::Detected(data: {label: "worker-ok";});', 5000, probe)
    terminal = Terminal(fast)
    try:
        # The first prompt stays editable while the config worker warms.
        terminal.drain(5.0)
        terminal.send("")
        assert "worker-ok" in terminal.drain(1.0), terminal.output[-500:]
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
        # The first failed write enters module backoff. The first prompt after
        # backoff starts a fresh worker, which warms without blocking input.
        terminal.drain(5.0)
        terminal.send("")
        terminal.drain(5.0)
        before = len(terminal.output)
        terminal.send("")
        terminal.drain(1.0)
        assert b"worker-ok" in terminal.output[before:], (
            "worker did not restart: " + terminal.output[-1500:].decode(errors="replace")
        )
    finally:
        terminal.close()
        probe.unlink(missing_ok=True)

    looping = fixture('while true {} return DetectorOutcome::Detected(data: {label: "never";});', 1000)
    terminal = Terminal(looping)
    try:
        terminal.drain(5.0)
        terminal.send("")
        assert "deadline exceeded" in terminal.drain(1.5)
        assert terminal.seen, "no worker process was observed"
        assert all(not Path(f"/proc/{pid}").exists() for pid in terminal.seen), "timed-out worker remained alive"
        terminal.send("echo after-timeout")
        assert "after-timeout" in terminal.drain(2.0)
    finally:
        terminal.close()

    trusted_loop = fixture(
        'while true {} return DetectorOutcome::Detected(data: {label: "never";});',
        1500, trusted=True,
    )
    terminal = Terminal(trusted_loop)
    try:
        terminal.wait_for_prompt()
        started = time.monotonic()
        terminal.send("echo during-worker-warmup")
        assert "during-worker-warmup" in terminal.drain(0.8)
        assert time.monotonic() - started < 1.0, "worker startup blocked input"
        terminal.drain(3.0)
        timed_out_workers = terminal.seen.copy()
        assert timed_out_workers, "no trusted worker process was observed"
        started = time.monotonic()
        terminal.send("")
        output = terminal.drain(1.5)
        assert "deadline exceeded" in output, output[-1000:]
        assert time.monotonic() - started < 2.0, "trusted callback stalled the editor"
        # The next prompt may start a replacement worker; only the workers
        # present before this deadline must have exited.
        reaping_deadline = time.monotonic() + 2.0
        while any(Path(f"/proc/{pid}").exists() for pid in timed_out_workers) and time.monotonic() < reaping_deadline:
            time.sleep(0.01)
        assert all(not Path(f"/proc/{pid}").exists() for pid in timed_out_workers), "timed-out trusted worker remained alive"
        terminal.send("echo after-trusted-timeout")
        assert "after-trusted-timeout" in terminal.drain(2.0)
    finally:
        terminal.close()
    print("prompt worker PTY: isolation, trusted deadline, recovery, and reaping passed")


if __name__ == "__main__":
    main()
