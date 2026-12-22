#!/usr/bin/env python3
"""Real PTY acceptance checks for the first-party typed Sparsh prompts.

SPARSH_BIN=/tmp/sparsh-jetpack-dev-v2 python3 tests/tty/jetpack_v1.py
"""
import os
import re
import subprocess
import tempfile
from pathlib import Path

from smoke import run


SHELL = os.environ.get("SPARSH_BIN", "sparsh")
SPAR = os.environ.get("SPAR_BIN", "spar")
PACKAGE = Path(__file__).resolve().parents[2] / "packages/sparsh"


def active_line(screen):
    return next((line for line in reversed(screen.splitlines()) if line.startswith("◉") or line.startswith("❯")), "")


def config_source(layout, theme):
    return (
        "use pkg sparsh::{ ShellConfig, PromptConfig, PromptLayout, Theme };\n"
        "fn configure() -> ShellConfig { return ShellConfig.default()"
        f".withPrompt(prompt: PromptConfig(layout: PromptLayout.{layout}(), durationThresholdMs: 0))"
        f".withTheme(theme: Theme.{theme}()); }};\n"
    )


def main():
    with tempfile.TemporaryDirectory(prefix="sparsh-jetpack-pty-") as temporary:
        root = Path(temporary)
        config = root / ".config/sparsh"
        config.mkdir(parents=True)
        (config / "SparManifest.spar").write_text(
            'var sparConfig: Record = { name: "jetpack-proof"; version: "0.1.0"; '
            f'kind: "config"; entry: "config.spar"; dependencies: {{ sparsh: "path:{PACKAGE}"; }}; }};'
        )
        source = config / "config.spar"
        source.write_text(config_source("jetpack", "ocean"))
        xdg = {
            "XDG_CONFIG_HOME": str(root / ".config"),
            "XDG_CACHE_HOME": str(root / ".cache"),
            "XDG_STATE_HOME": str(root / ".local/state"),
            "XDG_DATA_HOME": str(root / ".local/share"),
        }
        env = dict(os.environ, HOME=str(Path.home()), **xdg)
        subprocess.run([SPAR, "install", "--offline"], cwd=config, env=env, check=True, capture_output=True)
        subprocess.run([SPAR, "check", "config.spar"], cwd=config, env=env, check=True, capture_output=True)

        projects = root / "projects"
        rust = projects / "rust-project"
        rust.mkdir(parents=True)
        (rust / "Cargo.toml").write_text('[package]\nname = "rust-project"\nversion = "0.1.0"\n')
        (rust / "SparMake.spar").write_text('')
        (rust / "rust-toolchain.toml").write_text('[toolchain]\nchannel = "1.74.1"\n')
        subprocess.run(["git", "init", "-q", "-b", "proof-branch"], cwd=rust, check=True)
        subprocess.run(["git", "add", "Cargo.toml", "rust-toolchain.toml"], cwd=rust, check=True)
        subprocess.run(["git", "-c", "user.name=Proof", "-c", "user.email=proof@example.invalid", "commit", "-qm", "fixture"], cwd=rust, check=True)
        (rust / "untracked.txt").write_text("dirty\n")
        for name, marker, value in [
            ("node-project", "package.json", '{"name":"node-project","version":"2.3.4"}'),
            ("python-project", "pyproject.toml", '[project]\nname="python-project"\nversion="3.4.5"\n'),
            ("flutter-project", "pubspec.yaml", 'name: flutter-project\nversion: 4.5.6\ndependencies:\n  flutter:\n    sdk: flutter\n'),
            ("go-project", "go.mod", 'module example.invalid/go-project\ngo 1.25\n'),
            ("spar-project", "SparManifest.spar", 'var sparConfig: Record = { name: "spar-project"; version: "5.6.7"; };'),
        ]:
            directory = projects / name
            directory.mkdir()
            (directory / marker).write_text(value)
            (directory / "SparMake.spar").write_text('')

        def command(source_text):
            return subprocess.run([SHELL, "-c", source_text], cwd=rust, env=env, text=True, capture_output=True, check=True).stdout

        assert '"layout":"jetpack"' in command("prompt status")
        assert '"theme":"ocean"' in command("prompt status")
        assert '"active":true' in command("prompt list")
        assert "* ocean" in command("theme list")
        for width in (40, 80, 120):
            shots = run(["false\r", "echo " + "x" * 100], str(rust), wait=0.4, rows=16, cols=width, home=Path.home(), env_overrides=xdg)
            initial = active_line(shots[0])
            failed = active_line(shots[1])
            typing = active_line(shots[2])
            assert initial.startswith("◉") and "rust-project" in initial, (width, initial)
            assert "✕ 1" in failed and re.search(r"\d+(?:µs|ms|s)", failed), (width, failed)
            assert "x" * min(20, width - 10) in typing and "rust-project" not in typing, (width, typing)
            print(f"jetpack {width} columns: {initial}")

        steps = [f"cd {projects / name}\r" for name in ("node-project", "python-project", "flutter-project", "go-project", "spar-project", "rust-project")]
        shots = run(steps, str(rust), wait=0.5, rows=18, cols=120, home=Path.home(), env_overrides=xdg)
        for name, shot in zip(("node-project", "python-project", "flutter-project", "go-project", "spar-project", "rust-project"), shots[1:]):
            assert name in active_line(shot), (name, active_line(shot))
        assert "rs " in active_line(shots[-1]) and "spar " not in active_line(shots[-1]), active_line(shots[-1])
        assert "flutter " in active_line(shots[3]) and "spar " not in active_line(shots[3]), active_line(shots[3])
        assert "proof-branch" in active_line(shots[-1])
        interrupted = run(["sleep 4\r", "\x03"], str(rust), wait=0.3, rows=16, cols=120, home=Path.home(), env_overrides=xdg)
        assert "signal 2" in active_line(interrupted[-1]), active_line(interrupted[-1])
        pipeline = run(["false | true\r"], str(rust), rows=16, cols=120, home=Path.home(), env_overrides=xdg)
        assert "✕ 1" in active_line(pipeline[-1]), active_line(pipeline[-1])
        plain, raw = run([], str(rust), rows=16, cols=120, home=Path.home(), env_overrides={**xdg, "NO_COLOR": "1"}, include_raw=True)
        assert "rust-project" in active_line(plain[0]) and b"\x1b[38;" not in raw[0]

        valid_source = source.read_text()
        rollback = run(
            [lambda _: source.write_text("fn configure() -> int { return 1; };\n"), "reload\r"],
            str(rust), rows=16, cols=120, home=Path.home(), env_overrides=xdg,
        )
        assert "rust-project" in active_line(rollback[-1]), active_line(rollback[-1])
        assert "◉" in active_line(rollback[-1]), rollback[-1]
        source.write_text(valid_source)
        command("reload")
        refused = subprocess.run([SHELL, "-c", "theme set graphite"], cwd=rust, env=env, text=True, capture_output=True)
        assert refused.returncode != 0 and "config.spar" in refused.stderr
        assert '"theme":"ocean"' in command("prompt status")

        for layout, theme, marker in [("powerline", "ocean", ""), ("pure", "graphite", "❯"), ("splitBar", "ember", "")]:
            source.write_text(config_source(layout, theme))
            command("reload")
            assert f'"layout":"{layout}"' in command("prompt status")
            assert f'"theme":"{theme}"' in command("prompt status")
            shot = run([], str(rust), rows=16, cols=120, home=Path.home(), env_overrides=xdg)[0]
            assert marker in shot and "rust-project" in shot, (layout, shot)
            print(f"{layout}/{theme}: " + " | ".join(shot.splitlines()[:2]))

        source.write_text(config_source("jetpack", "ocean"))
        command("reload")
        source.write_text(config_source("jetpack", "ocean").replace("jetpack()", "jetpack().withNerdFont(enabled: false)"))
        command("reload")
        fallback = run([], str(rust), rows=16, cols=120, home=Path.home(), env_overrides=xdg)[0]
        assert "rust-project" in active_line(fallback) and "" not in active_line(fallback), active_line(fallback)
        print("Jetpack PTY acceptance passed")


if __name__ == "__main__":
    main()
