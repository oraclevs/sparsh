#!/usr/bin/env python3
"""`prompt` without a terminal, using staged first-party packages in a disposable HOME."""
import json, os, shutil, subprocess, sys, tempfile
from pathlib import Path

BIN = os.path.abspath(os.environ.get("SPARSH_BIN", "sparsh"))
PACKAGE_ROOT = os.environ.get("SPARSH_PACKAGE_ROOT")
if not PACKAGE_ROOT or not Path(PACKAGE_ROOT, "sparsh-prompts", "src").is_dir():
    print("skipped: pass SPARSH_PACKAGE_ROOT with staged first-party packages")
    sys.exit(0)
home = tempfile.mkdtemp(prefix="sparsh-prompt-ni-")
config = Path(home, ".config", "sparsh")
config.mkdir(parents=True)
(config / "SparManifest.spar").write_text(f'''var sparConfig: Record = {{
    name: "prompt-probe";
    version: "0.1.0";
    kind: "config";
    entry: "config.spar";
    dependencies: {{
        sparsh: "path:{Path(PACKAGE_ROOT, "sparsh").resolve()}";
        sparshPrompts: "path:{Path(PACKAGE_ROOT, "sparsh-prompts").resolve()}";
    }};
}};''')
(config / "config.spar").write_text('''
use pkg sparsh::config::{ SparshConfig, PromptConfig };
use pkg sparsh::compile::{ compile };
use pkg sparshPrompts::{ promptProfiles, promptTheme, promptModules };

fn configure() -> SparshConfig {
    return SparshConfig(prompt: some<PromptConfig>(value: PromptConfig(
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
env = dict(os.environ, HOME=home, XDG_CACHE_HOME=f"{home}/.cache", XDG_DATA_HOME=f"{home}/.local/share", XDG_CONFIG_HOME=f"{home}/.config", XDG_STATE_HOME=f"{home}/.local/state", SPARSH_CONFIG_TIMEOUT_SECS="180")
env.pop("NO_COLOR", None)
env.pop("SPARSH_SAFE", None)
install = subprocess.run([os.environ.get("SPAR_BIN", "spar"), "install", "--offline"], cwd=config, env=env, capture_output=True, text=True, timeout=120)
if install.returncode:
    print("failed: offline install of staged packages", install.stderr)
    sys.exit(1)
results = []


def run(line, stdin=None):
    return subprocess.run([BIN, "-c", line], env=env, capture_output=True, text=True, timeout=190, stdin=stdin)


def check(label, ok, detail=""):
    results.append(ok)
    print(("ok   " if ok else "FAIL ") + label)
    if not ok:
        print(detail)


def rows(text):
    return [json.loads(line) for line in text.splitlines() if line.startswith("{")]


r = run("reload")  # compile once so the cases below measure the warm path
check("first-party configuration compiles", r.returncode == 0, repr(r))
r = run("prompt profile list")
profiles = rows(r.stdout)
check("prompt profile list: rows on stdout, status 0", r.returncode == 0 and len(profiles) > 0 and "name" in profiles[0], repr(r))
check("no escape codes without a tty", "\x1b" not in r.stdout and "\x1b" not in r.stderr, repr(r.stdout[:200]))
r = run("prompt profile list | where(predicate: |p| p.active.asBool()) | collect()")
check("pipeline over the profile table", r.returncode == 0 and r.stdout.startswith("["), repr(r))
r = run("prompt theme list")
check("prompt theme list", r.returncode == 0 and len(rows(r.stdout)) > 0, repr(r))
r = run("prompt module list")
check("prompt module list", r.returncode == 0 and len(rows(r.stdout)) > 0, repr(r))
r = run("prompt doctor")
check("prompt doctor record names the loaded configuration", r.returncode == 0 and '"native configuration"' in r.stdout and "loaded" in r.stdout, repr(r))
r = run("prompt profile preview nope")
check("preview is refused explicitly", r.returncode == 2 and "interactive shell" in r.stderr and r.stdout == "", repr(r))
r = run("prompt profile list | cat")
check("profile table requires an encoder before an external pipe", r.returncode == 2 and "to json" in r.stderr, repr(r))
r = run("prompt profile list | to json | cat")
check("encoded profile table flows through a shell pipe", r.returncode == 0 and "tokyo-night" in r.stdout, repr(r))
r = run("config status")
check("config status", r.returncode == 0 and "active generation" in r.stdout, repr(r))
r = run("help prompt")
check("help prompt", r.returncode == 0 and "usage" in r.stdout, repr(r))
r = subprocess.run([BIN, "-c", "prompt profile list"], env=env, capture_output=True, text=True, stdin=subprocess.DEVNULL, timeout=60)
check("no stdin at all", r.returncode == 0, repr(r))
shutil.rmtree(home, ignore_errors=True)
sys.exit(0 if all(results) else 1)
