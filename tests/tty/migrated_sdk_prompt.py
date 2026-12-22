#!/usr/bin/env python3
"""Exercise a migrated first-party prompt package in a disposable interactive shell.

SPARSH_PACKAGE_ROOT=/path/to/migrated/packages SPAR_BIN=/path/to/spar \
SPARSH_BIN=/path/to/sparsh python3 tests/tty/migrated_sdk_prompt.py
"""
import os
import pty
import select
import subprocess
import tempfile
import time
from pathlib import Path

packages = Path(os.environ["SPARSH_PACKAGE_ROOT"]).resolve()
spar = os.environ.get("SPAR_BIN", "spar")
shell = os.environ.get("SPARSH_BIN", "sparsh")

with tempfile.TemporaryDirectory(prefix="sparsh-sdk-prompt-") as temp:
    home = Path(temp)
    config = home / ".config/sparsh"
    config.mkdir(parents=True)
    (config / "SparManifest.spar").write_text(f'''var sparConfig: Record = {{
        name: "prompt-probe";
        version: "0.1.0";
        kind: "config";
        entry: "config.spar";
        dependencies: {{
            sparsh: "path:{packages / "sparsh"}";
            sparshPrompts: "path:{packages / "sparsh-prompts"}";
        }};
    }};''')
    (config / "config.spar").write_text('''
use pkg sparsh::config::{ SparshConfig, PromptConfig, ShellSettings };
use pkg sparsh::compile::{ compile };
use pkg sparshPrompts::{ promptProfiles, promptTheme, promptModules };

fn configure() -> SparshConfig {
    return SparshConfig(shell: ShellSettings(confirmMultilinePaste: false),
        prompt: some<PromptConfig>(value: PromptConfig(
        modules: promptModules(),
        profiles: promptProfiles(),
        activeProfile: some<string>(value: "tokyo-night"),
        theme: promptTheme(name: "tokyo-night"),
    )));
};
fn sparshConfigWire(config: SparshConfig) -> Record {
    return compile(config: config);
};
''')
    env = dict(os.environ, HOME=str(home), TERM="xterm-256color",
               XDG_CONFIG_HOME=str(home / ".config"), XDG_CACHE_HOME=str(home / ".cache"),
               XDG_STATE_HOME=str(home / ".local/state"), XDG_DATA_HOME=str(home / ".local/share"),
               SPARSH_CONFIG_TIMEOUT_SECS="180")
    install = subprocess.run([spar, "install", "--offline"], cwd=config, env=env,
                             capture_output=True, text=True, timeout=120)
    assert install.returncode == 0, install.stderr
    check = subprocess.run([spar, "check", "config.spar"], cwd=config, env=env,
                           capture_output=True, text=True, timeout=120)
    assert check.returncode == 0, check.stderr
    # Interactive startup only loads an existing compiled generation.
    warm = subprocess.run([shell, "-c", "reload"], cwd=home, env=env,
                          capture_output=True, text=True, timeout=190)
    assert warm.returncode == 0, warm.stderr
    pid, fd = pty.fork()
    if pid == 0:
        os.chdir(home)
        os.execvpe(shell, [shell], env)

    def drain(seconds):
        output = bytearray()
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            ready, _, _ = select.select([fd], [], [], 0.1)
            if ready:
                try:
                    data = os.read(fd, 65536)
                except OSError:
                    break
                if not data:
                    break
                output.extend(data)
                if b"\x1b[6n" in data:
                    os.write(fd, b"\x1b[1;1R")
        return bytes(output)

    try:
        initial = drain(8)
        os.write(fd, b"prompt doctor\r")
        doctor = drain(3)
        os.write(fd, b"prompt current\r")
        current = drain(3)
        os.write(fd, b"prompt list\r")
        profiles = drain(3)
        os.write(fd, b"prompt theme current\r")
        theme = drain(3)
        os.write(fd, b"prompt module list\r")
        modules = drain(3)
        os.write(fd, b"echo SPARSH_SDK_READY\r")
        response = drain(3)
        os.write(fd, b"\x1b[200~echo PASTE_ONE\necho PASTE_TWO\x1b[201~\r")
        pasted = drain(3)
        os.write(fd, b"exit\r")
        drain(1)
        assert b"native configuration" in doctor and b"loaded" in doctor, doctor.decode("utf8", "replace")[-3000:]
        assert b"tokyo-night" in current, (initial + doctor + current).decode("utf8", "replace")[-10000:]
        assert b"pastel-powerline" in profiles and b"tokyo-night" in profiles, profiles.decode("utf8", "replace")[-3000:]
        assert b"tokyo-night" in theme, theme.decode("utf8", "replace")[-3000:]
        assert b"sparsh-prompts/dir" in modules and b"sparsh-prompts/lang" in modules, modules.decode("utf8", "replace")[-3000:]
        assert response.count(b"SPARSH_SDK_READY") >= 2, (initial + response).decode("utf8", "replace")[-3000:]
        assert b"PASTE_ONE" in pasted and b"PASTE_TWO" in pasted, pasted.decode("utf8", "replace")[-3000:]
        assert b"Sparsh paste review" not in pasted, pasted.decode("utf8", "replace")[-3000:]
        all_output = initial + doctor + current + profiles + theme + modules + response + pasted
        assert b"error[" not in all_output, all_output.decode("utf8", "replace")[-3000:]
        print("migrated SDK interactive prompt passed")
    finally:
        try:
            os.kill(pid, 9)
        except ProcessLookupError:
            pass
        os.waitpid(pid, 0)
        os.close(fd)
