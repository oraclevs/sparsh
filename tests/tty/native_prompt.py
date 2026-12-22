#!/usr/bin/env python3
"""Run the first-party native prompt through a PTY with a typed XDG configuration."""
import os
import subprocess
import tempfile
from pathlib import Path

from smoke import run


SPAR = os.environ.get("SPAR_BIN", "spar")
SHELL = os.environ.get("SPARSH_BIN", "sparsh")
PACKAGES = Path(os.environ["SPARSH_PACKAGE_ROOT"]).resolve()


def fixture():
    home = Path(tempfile.mkdtemp(prefix="sparsh-native-prompt-"))
    config = home / ".config/sparsh"
    config.mkdir(parents=True)
    (config / "SparManifest.spar").write_text(f'''var sparConfig: Record = {{
    name: "prompt-pty";
    version: "0.1.0";
    kind: "config";
    entry: "config.spar";
    dependencies: {{
        sparsh: "path:{PACKAGES / "sparsh"}";
        sparshPrompts: "path:{PACKAGES / "sparsh-prompts"}";
    }};
}};''')
    (config / "config.spar").write_text('''
use pkg sparsh::config::{ SparshConfig, PromptConfig };
use pkg sparsh::compile::{ compile };
use pkg sparsh::module::{ Module, Segment, Profile };
use pkg sparsh::context::{ PromptContext };
use pkg sparsh::layout::{ Layout };
use pkg sparshPrompts::{ promptProfiles, promptThemes, promptTheme, promptModules };

fn customRender(context: PromptContext, data: Record) -> List<Segment> {
    return [Segment(text: "CUSTOM", foreground: some<string>(value: "#ff0000"))];
};

fn modulesWithCustom() -> List<Module> {
    var mut modules: List<Module> = promptModules();
    modules.append(value: Module(id: "community/custom", render: customRender));
    return modules;
};

fn profilesWithCustom() -> List<Profile> {
    var mut profiles: List<Profile> = promptProfiles();
    profiles.append(value: Profile(
        name: "custom",
        enabled: ["community/custom"],
        layout: some<Layout>(value: Layout::Module(id: "community/custom")),
    ));
    profiles.append(value: Profile(
        name: "right-test",
        enabled: ["community/custom"],
        layout: some<Layout>(value: Layout::Right(children: [
            Layout::Module(id: "community/custom"),
        ])),
    ));
    return profiles;
};

fn configure() -> SparshConfig {
    return SparshConfig(
        themes: promptThemes(),
        prompt: some<PromptConfig>(value: PromptConfig(
            modules: modulesWithCustom(),
            profiles: profilesWithCustom(),
            activeProfile: some<string>(value: "tokyo-night"),
            theme: promptTheme(name: "tokyo-night"),
        )),
    );
};
fn sparshConfigWire(config: SparshConfig) -> Record {
    return compile(config: config);
};
''')
    env = dict(os.environ, HOME=str(home), XDG_CONFIG_HOME=str(home / ".config"),
               XDG_CACHE_HOME=str(home / ".cache"),
               XDG_STATE_HOME=str(home / ".local/state"),
               XDG_DATA_HOME=str(home / ".local/share"),
               SPARSH_CONFIG_TIMEOUT_SECS="180")
    for command in ([SPAR, "install", "--offline"], [SPAR, "check", "config.spar"]):
        result = subprocess.run(command, cwd=config, env=env, capture_output=True,
                                text=True, timeout=120)
        assert result.returncode == 0, result.stderr
    warm = subprocess.run([SHELL, "-c", "reload"], cwd=home, env=env,
                          capture_output=True, text=True, timeout=190)
    assert warm.returncode == 0, warm.stderr
    return home


def main():
    home = fixture()
    project = Path(tempfile.mkdtemp(prefix="sparsh-prompt-project-"))
    shots = run([
        "prompt profile current\r",
        "prompt profile list\r",
        "prompt theme current\r",
        "prompt theme list\r",
        "prompt module list\r",
        "prompt layout current\r",
        "prompt layout set compact\r",
        "prompt theme current\r",
        "prompt theme set lean\r",
        "prompt layout current\r",
        "prompt theme current\r",
        "prompt module disable sparsh-prompts/dir\r",
        "prompt module enable sparsh-prompts/dir\r",
        "prompt timings\r",
        "echo after-prompt\r",
    ], str(project), home=home, wait=0.8)
    assert "tokyo-night" in shots[1], shots[1]
    assert "pastel-powerline" in shots[2] and "glyph" in shots[2], shots[2]
    assert "tokyo-night" in shots[3], shots[3]
    assert "lean" in shots[4], shots[4]
    assert "sparsh-prompts/dir" in shots[5], shots[5]
    assert "compact" in shots[7], shots[7]
    assert "tokyo-night" in shots[8], shots[8]
    assert "lean" in shots[11], shots[11]
    assert "sparsh-prompts/dir" in shots[13], shots[13]
    assert "after-prompt" in shots[15], shots[15]
    assert "error[" not in shots[15], shots[15]

    # A newly selected module warms its callback worker asynchronously. The
    # editor stays usable immediately, and the module appears on a later draw.
    custom = run(["prompt profile set custom\r", "\r", "echo custom-prompt\r"],
                 str(project), home=home, wait=4.0)
    assert "CUSTOM" in custom[2], custom[2]
    assert "CUSTOM" in custom[3] and "custom-prompt" in custom[3], custom[3]

    wrapped = run(["prompt profile set right-test\r", "\r", "echo " + "wrap" * 35],
                  str(project), home=home, cols=72, wait=4.0)
    rows = wrapped[-1].splitlines()
    typed_row = next((index for index, row in enumerate(rows) if "echo wrap" in row), None)
    assert typed_row is not None and typed_row > 0, wrapped[-1]
    assert "CUSTOM" in rows[typed_row - 1], wrapped[-1]

    again = run(["prompt theme current\r", "prompt layout current\r"],
                str(project), home=home, wait=0.8)
    assert "lean" in again[1], again[1]
    assert "compact" in again[2], again[2]
    print("native prompt PTY: profiles, themes, modules, layout, diagnostics, persistence passed")


if __name__ == "__main__":
    main()
