#!/usr/bin/env python3
"""PTY test for imported native prompt modules and themes.

Set SPARSH_SDK_PATH, SPARSH_THEMES_PATH, and SPARSH_DETECTORS_PATH
to the three installed SPA package directories.
"""
import os
import re
import shutil
from pathlib import Path
import subprocess
import tempfile

from smoke import run

ROOT = Path(__file__).resolve().parents[2]
SPAR = os.environ.get("SPAR_BIN", "spar")
PACKAGES = {
    "sparsh": os.environ["SPARSH_SDK_PATH"],
    "sparshThemes": os.environ["SPARSH_THEMES_PATH"],
    "sparshDetectors": os.environ["SPARSH_DETECTORS_PATH"],
}


def cached(screen):
    """`prompt timings` is a table: a row whose `cached` and `matched` cells are both true."""
    return re.search(r"\d\.\d+\s*│\s*true\s*│\s*true", screen) is not None


def cell(screen, key, value):
    """A `key │ value` row of a record or table, however wide the columns are."""
    return re.search(re.escape(key) + r"\s*│\s*" + re.escape(value), screen) is not None


def fixture(extra_packages=None):
    home = Path(tempfile.mkdtemp())
    package = home / ".sparsh"
    (package / "src").mkdir(parents=True)
    (package / "src/config.spar").write_text(
        (ROOT / "examples/native-prompt.spar").read_text()
    )
    dependencies = "\n".join(
        f'    {alias}: str = "path:{path}";'
        for alias, path in {**PACKAGES, **(extra_packages or {})}.items()
    )
    (package / "spar.package.spar").write_text(
        'struct Package { name: str = "prompt-pty"; version: str = "0.1.0"; '
        'kind: str = "config"; entry: str = "src/config.spar"; };\n'
        f"struct Dependencies {{\n{dependencies}\n}};\n"
    )
    subprocess.run([SPAR, "install"], cwd=package, check=True, capture_output=True)
    project = Path(tempfile.mkdtemp())
    (project / "Cargo.toml").write_text(
        '[package]\nname = "prompt-test"\nversion = "0.1.0"\n'
    )
    binary_dir = Path(tempfile.mkdtemp())
    rustc = binary_dir / "rustc"
    rustc.write_text('#!/bin/sh\nprintf "rustc 1.98.1 (test)\\n"\n')
    rustc.chmod(0o755)
    return home, project, binary_dir


def main():
    home, project, binary_dir = fixture()
    env = {"PATH": f"{binary_dir}:{os.environ.get('PATH', '')}"}

    def use_powerline(home_path):
        config = Path(home_path) / ".sparsh/src/config.spar"
        config.write_text(config.read_text().replace("promptMinimal", "promptPowerline"))

    screens = run(
        ["prompt timings\r", "prompt timings\r", use_powerline, "reload\r", "echo after\r", "prompt timings\r"],
        str(project), home=home, env_overrides=env, wait=1.2,
    )
    assert "🦀 1.98.1>" in screens[0], screens[0]
    assert cached(screens[2]), screens[2]
    assert "🦀 1.98.1❯" in screens[-1], screens[-1]
    assert cached(screens[-1]), screens[-1]

    diagnostics = run(
        ["prompt modules\r", "prompt inspect sparsh-detectors/rust\r",
         "prompt doctor\r", "prompt cache clear\r", "prompt help\r"],
        str(project), home=home, env_overrides=env,
    )
    assert cell(diagnostics[1], "sparsh-detectors/rust", "true"), diagnostics[1]
    assert cell(diagnostics[2], "cache", "5000 ms"), diagnostics[2]
    assert cell(diagnostics[3], "backend", "native"), diagnostics[3]
    assert "prompt: cache cleared" in diagnostics[4], diagnostics[4]
    assert "prompt profile list|current" in diagnostics[5], diagnostics[5]

    layout_home, layout_project, layout_binary_dir = fixture()
    layout_config = layout_home / ".sparsh/src/config.spar"
    layout_source = layout_config.read_text()
    layout_source = layout_source.replace(
        "SparshPrompt }",
        "SparshPrompt, SparshPromptModule, SparshPromptSegment, "
        "SparshPromptContext, SparshPromptTheme }",
    )
    layout_source = layout_source.replace(
        "fn configuration()",
        "fn rightRender(context: SparshPromptContext, data: Record) "
        "-> List<SparshPromptSegment> { "
        'return [SparshPromptSegment(text: "RIGHT")]; };\n\nfn configuration()',
    )
    layout_source = layout_source.replace(
        "modules: [rustModule()]",
        'modules: [rustModule(), SparshPromptModule(id: "right", render: rightRender)]',
    )
    layout_source = layout_source.replace(
        'enabled: ["sparsh-detectors/rust"]',
        'enabled: ["sparsh-detectors/rust", "right"]',
    )
    layout_source = layout_source.replace(
        "theme: promptMinimal",
        'theme: SparshPromptTheme(name: "layout", rightModules: ["right"], multiline: true)',
    )
    layout_config.write_text(layout_source)
    subprocess.run(
        [SPAR, "check", "src/config.spar"],
        cwd=layout_home / ".sparsh", check=True, capture_output=True,
    )
    layout_screen = run(
        [], str(layout_project), home=layout_home,
        env_overrides={"PATH": f"{layout_binary_dir}:{os.environ.get('PATH', '')}"},
    )[0]
    assert "🦀 1.98.1" in layout_screen, layout_screen
    assert "RIGHT\n❯" in layout_screen, layout_screen

    fill_home, fill_project, _ = fixture()
    fill_config = fill_home / ".sparsh/src/config.spar"
    fill_source = fill_config.read_text()
    fill_source = fill_source.replace(
        "SparshPrompt }", "SparshPrompt, SparshPromptTheme, SparshPromptLayoutNode }"
    ).replace("modules: [rustModule()]", "modules: []").replace(
        'enabled: ["sparsh-detectors/rust"]', "enabled: []"
    ).replace(
        "theme: promptMinimal,",
        'theme: SparshPromptTheme(name: "fill", marker: ">", layout: ['
        'SparshPromptLayoutNode(kind: "text", value: "A"), '
        'SparshPromptLayoutNode(kind: "fill", value: "."), '
        'SparshPromptLayoutNode(kind: "text", value: "B"), '
        'SparshPromptLayoutNode(kind: "row", children: [0, 1, 2])]),',
    )
    fill_config.write_text(fill_source)
    subprocess.run([SPAR, "check", "src/config.spar"], cwd=fill_home / ".sparsh", check=True, capture_output=True)
    for width in (20, 60):
        screen = run([], str(fill_project), home=fill_home, cols=width)[0]
        assert f"A{'.' * (width - 3)}B>" in screen, screen

    cloud_home, cloud_project, _ = fixture()
    (cloud_project / "main.tf").write_text("terraform {}\n")
    cloud_config = cloud_home / ".sparsh/src/config.spar"
    cloud_source = cloud_config.read_text().replace(
        "{ rustModule }", "{ awsModule, terraformWorkspaceModule }"
    ).replace(
        "modules: [rustModule()]", "modules: [awsModule(), terraformWorkspaceModule()]"
    ).replace(
        'enabled: ["sparsh-detectors/rust"]',
        'enabled: ["sparsh-detectors/aws", "sparsh-detectors/terraform-workspace"]',
    )
    cloud_config.write_text(cloud_source)
    subprocess.run([SPAR, "check", "src/config.spar"], cwd=cloud_home / ".sparsh", check=True, capture_output=True)
    cloud_screen = run([], str(cloud_project), home=cloud_home, env_overrides={
        "AWS_PROFILE": "dev", "AWS_REGION": "eu-west-1", "TF_WORKSPACE": "staging",
        "AWS_SECRET_ACCESS_KEY": "do-not-show",
    })[0]
    assert "dev (eu-west-1)" in cloud_screen and "staging" in cloud_screen, cloud_screen
    assert "do-not-show" not in cloud_screen, cloud_screen

    inherit_home, inherit_project, inherit_binary_dir = fixture()
    inherit_config = inherit_home / ".sparsh/src/config.spar"
    inherit_source = inherit_config.read_text()
    inherit_source = inherit_source.replace(
        "import pkg { promptMinimal } from \"sparshThemes\";",
        "import pkg { promptMinimal, promptCatppuccin } from \"sparshThemes\";",
    )
    inherit_source = inherit_source.replace(
        "theme: promptMinimal,",
        "theme: promptCatppuccin, themes: [promptMinimal],",
    )
    inherit_config.write_text(inherit_source)
    subprocess.run([SPAR, "check", "src/config.spar"], cwd=inherit_home / ".sparsh", check=True, capture_output=True)
    inherit_screen = run(
        [], str(inherit_project), home=inherit_home,
        env_overrides={"PATH": f"{inherit_binary_dir}:{os.environ.get('PATH', '')}"},
    )[0]
    assert "🦀 1.98.1❯" in inherit_screen, inherit_screen

    community = Path(tempfile.mkdtemp())
    (community / "src").mkdir()
    shutil.copy(ROOT / "examples/community-detector/src/lib.spar", community / "src/lib.spar")
    (community / "spar.package.spar").write_text(
        'struct Package { name: str = "community-example"; version: str = "0.1.0"; '
        'kind: str = "library"; entry: str = "src/lib.spar"; };\n'
        f'struct Dependencies {{ sparsh: str = "path:{PACKAGES["sparsh"]}"; }};\n'
    )
    subprocess.run([SPAR, "install"], cwd=community, check=True, capture_output=True)
    community_home, community_project, community_binary_dir = fixture({"communityDetector": community})
    (community_project / "justfile").write_text("default:\n    echo ready\n")
    community_config = community_home / ".sparsh/src/config.spar"
    community_config.write_text((ROOT / "examples/native-prompt-phase2.spar").read_text())
    subprocess.run([SPAR, "check", "src/config.spar"], cwd=community_home / ".sparsh", check=True, capture_output=True)
    community_screens, community_raw = run(
        ["prompt theme list\r", "prompt theme current\r",
         "prompt theme preview gruvbox\r", "prompt theme current\r",
         "prompt theme use gruvbox\r", "prompt theme current\r",
         "prompt status\r", "prompt reload\r", "prompt theme current\r"],
        str(community_project), home=community_home,
        env_overrides={"PATH": f"{community_binary_dir}:{os.environ.get('PATH', '')}"},
        wait=2.0, include_raw=True,
    )
    community_screen = community_screens[-1]
    assert "just" in community_screen, (community_screen, community_raw[-1][-1000:])
    assert "gruvbox" in community_screens[1], community_screens[1]
    assert "catppuccin" in community_screens[2], community_screens[2]
    assert "sample data (not live)" in community_screens[3], community_screens[3]
    assert "catppuccin" in community_screens[4], community_screens[4]
    assert "theme gruvbox selected" in community_screens[5], community_screens[5]
    assert "gruvbox" in community_screens[6], community_screens[6]
    assert cell(community_screens[7], "active backend", "native"), community_screens[7]
    assert "configuration reloaded" in community_screens[8], community_screens[8]
    assert "catppuccin" in community_screens[9], community_screens[9]

    # Exercise the actual prompt while another process changes Git state.
    subprocess.run(["git", "init", "-q", str(community_project)], check=True)
    subprocess.run(["git", "-C", str(community_project), "config", "user.name", "Prompt Test"], check=True)
    subprocess.run(["git", "-C", str(community_project), "config", "user.email", "prompt@example.invalid"], check=True)
    tracked = community_project / "tracked.txt"
    tracked.write_text("base\n")
    subprocess.run(["git", "-C", str(community_project), "add", "tracked.txt"], check=True)
    subprocess.run(["git", "-C", str(community_project), "commit", "-qm", "base"], check=True)
    branch = subprocess.run(
        ["git", "-C", str(community_project), "branch", "--show-current"],
        check=True, capture_output=True, text=True,
    ).stdout.strip()

    def git_action(*args):
        return lambda _: subprocess.run(
            ["git", "-C", str(community_project), *args], check=True, capture_output=True,
        )

    git_screens, git_raw = run(
        [lambda _: tracked.write_text("changed\n"), "echo modified\r",
         git_action("add", "tracked.txt"), "echo staged\r",
         git_action("commit", "-qm", "changed"), "echo committed\r",
         git_action("checkout", "-qb", "feature"), "echo switched\r",
         git_action("checkout", "--detach", "-q"), "echo detached\r"],
        str(community_project), home=community_home,
        env_overrides={"PATH": f"{community_binary_dir}:{os.environ.get('PATH', '')}"},
        wait=1.2, include_raw=True,
    )
    def newest_output(index):
        return git_raw[index].decode(errors="replace")

    assert branch in newest_output(0), newest_output(0)[-500:]
    assert "~1" in newest_output(2), newest_output(2)[-500:]
    assert "+1" in newest_output(4), newest_output(4)[-500:]
    assert "feature" in newest_output(8), newest_output(8)[-500:]
    detached_hash = subprocess.run(
        ["git", "-C", str(community_project), "rev-parse", "--short=7", "HEAD"],
        check=True, capture_output=True, text=True,
    ).stdout.strip()
    assert detached_hash in newest_output(10), newest_output(10)[-500:]

    no_project = Path(tempfile.mkdtemp())
    hidden = run([], str(no_project), home=home, env_overrides=env)[0]
    assert "🦀" not in hidden, hidden

    no_rust_path = Path(tempfile.mkdtemp())
    missing = run([], str(project), home=home, env_overrides={"PATH": str(no_rust_path)})[0]
    assert "detector error" in missing and "🦀" not in missing, missing
    print("native prompt PTY: detector, cache, themes, Git states, inheritance, community package, reload, layout, hide, failure passed")


if __name__ == "__main__":
    main()
