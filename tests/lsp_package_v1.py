#!/usr/bin/env python3
"""Exercise the V1 package through the source-built Spar language server."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT.parent / "spar-ls/tests"))
from config_ide_protocol import LspClient, position  # noqa: E402

SPAR = ROOT.parent / "spar/target/debug/spar"
LS = ROOT.parent / "spar-ls/target/debug/spar-ls"
PACKAGE = ROOT / "packages/sparsh"
SOURCE = """use pkg sparsh::{ ShellConfig, Theme, Color, ShellSettings, PastePolicy };
fn configure() -> ShellConfig {
    return ShellConfig().withTheme(theme: Theme().withAccent(accent: Color.rgb(red: 1, green: 2, blue: 3).unwrap()))
        .withSettings(settings: ShellSettings(pastePolicy: PastePolicy::NeverConfirm));
};
fn main() -> int {
    var config: ShellConfig = configure();
    var recolored: ShellConfig = config.withTheme(theme: Theme());
    return recolored.theme.prompt.accent.red();
};
"""


def items(result):
    return result if isinstance(result, list) else result.get("items", [])


def main():
    with tempfile.TemporaryDirectory(prefix="sparsh-v1-lsp-") as temp:
        project = Path(temp)
        (project / "src").mkdir()
        (project / "SparManifest.spar").write_text(
            'var sparConfig: Record = { name: "sparsh-v1-lsp"; version: "0.1.0"; '
            'kind: "application"; entry: "src/main.spar"; '
            f'dependencies: {{ sparsh: "path:{PACKAGE}"; }}; }};'
        )
        entry = project / "src/main.spar"
        entry.write_text(SOURCE)
        env = dict(os.environ, HOME=temp, XDG_CONFIG_HOME=str(project / "config"),
                   XDG_CACHE_HOME=str(project / "cache"),
                   XDG_STATE_HOME=str(project / "state"),
                   XDG_DATA_HOME=str(project / "data"))
        installed = subprocess.run([str(SPAR), "install", "--offline"], cwd=project,
                                   env=env, capture_output=True, text=True, timeout=30)
        assert installed.returncode == 0, installed.stderr
        client = LspClient(LS, env)
        try:
            client.request("initialize", {"processId": None, "rootUri": project.as_uri(),
                       "capabilities": {"textDocument": {"completion": {"completionItem":
                       {"snippetSupport": True}}}}})
            client.notify("initialized", {})
            client.notify("textDocument/didOpen", {"textDocument": {
                "uri": entry.as_uri(), "languageId": "spar", "version": 1, "text": SOURCE}})
            diagnostics = client.diagnostics(entry.as_uri(), 1)
            assert not any(item.get("severity") == 1 for item in diagnostics), diagnostics

            def completion(marker):
                result = client.request("textDocument/completion", {
                    "textDocument": {"uri": entry.as_uri()},
                    "position": position(SOURCE, marker, True)})
                return {item["label"] for item in items(result)}

            signature = client.request("textDocument/signatureHelp", {
                "textDocument": {"uri": entry.as_uri()},
                "position": position(SOURCE, "config.withTheme(", True)})
            assert signature and any("theme: Theme" in item["label"] for item in signature["signatures"]), signature
            assert "theme:" in completion("config.withTheme(")
            import_labels = completion("sparsh::{")
            assert "PromptLayout" in import_labels and "ShellConfig" not in import_labels, import_labels
            assert "prompt:" in completion("ShellConfig(")
            assert "NeverConfirm" in completion("PastePolicy::"), completion("PastePolicy::")
            assert "red" in completion("accent."), completion("accent.")
            hover = client.request("textDocument/hover", {"textDocument": {"uri": entry.as_uri()},
                                   "position": position(SOURCE, "ShellConfig", False)})
            assert hover, "ShellConfig hover missing"

            invalid = SOURCE.replace("theme: Theme().withAccent(accent: Color.rgb(red: 1, green: 2, blue: 3).unwrap())", 'theme: "red"')
            client.notify("textDocument/didChange", {"textDocument": {
                "uri": entry.as_uri(), "version": 2}, "contentChanges": [{"text": invalid}]})
            diagnostics = client.diagnostics(entry.as_uri(), 2)
            assert any("Theme" in item["message"] for item in diagnostics), diagnostics
        finally:
            client.close()
    print("V1 package LSP completion, hover and diagnostics: PASS")


if __name__ == "__main__":
    main()
