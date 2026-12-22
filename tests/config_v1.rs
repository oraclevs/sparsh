//! V1 configuration runs against disposable XDG roots and the real shell loader.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use sparsh_core::{ColorSpec, PaletteKey, ShellResult, ShellSession, V1SegmentKind};

struct Home(tempfile::TempDir);

impl Home {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    fn config_root(&self) -> PathBuf {
        self.path().join("config/sparsh")
    }

    fn source(&self) -> PathBuf {
        self.config_root().join("config.spar")
    }

    fn run(&self, line: &str) -> Output {
        Command::new(env!("CARGO_BIN_EXE_sparsh"))
            .current_dir(self.path())
            .env("HOME", self.path())
            .env("XDG_CONFIG_HOME", self.path().join("config"))
            .env("XDG_CACHE_HOME", self.path().join("cache"))
            .env("XDG_STATE_HOME", self.path().join("state"))
            .env("XDG_DATA_HOME", self.path().join("data"))
            .env("NO_COLOR", "1")
            .env_remove("SPARSH_SAFE")
            .args(["-c", line])
            .output()
            .unwrap()
    }

    fn session(&self) -> ShellSession {
        let mut session = ShellSession::new();
        for (name, path) in [
            ("HOME", self.path().to_path_buf()),
            ("XDG_CONFIG_HOME", self.path().join("config")),
            ("XDG_CACHE_HOME", self.path().join("cache")),
            ("XDG_STATE_HOME", self.path().join("state")),
            ("XDG_DATA_HOME", self.path().join("data")),
        ] {
            session
                .submit(&format!("export {name}={}", path.display()))
                .unwrap();
        }
        session
    }
}

#[test]
fn fresh_start_seeds_one_typed_package_and_installs_offline() {
    let home = Home::new();
    let output = home.run("true");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let source = fs::read_to_string(home.source()).unwrap();
    assert!(source.contains("use pkg sparsh::ShellConfig"), "{source}");
    assert!(source.contains("fn configure() -> ShellConfig"), "{source}");
    let manifest = fs::read_to_string(home.config_root().join("SparManifest.spar")).unwrap();
    assert!(manifest.contains("sparsh: \"path:"), "{manifest}");
    assert_eq!(manifest.matches("path:").count(), 1, "{manifest}");
    assert!(home.config_root().join("SparLock.spar").is_file());
    assert!(!home.path().join(".sparsh").exists());

    let offline = home.run("pkg install --offline; pkg tree");
    assert!(
        offline.status.success(),
        "{}",
        String::from_utf8_lossy(&offline.stderr)
    );
    let out = String::from_utf8_lossy(&offline.stdout);
    assert!(out.contains("1 package(s) locked"), "{out}");
    assert!(out.contains("sparsh sparsh@1.0.0"), "{out}");
    assert!(
        !out.contains("sparsh-prompts")
            && !out.contains("sparsh-themes")
            && !out.contains("sparsh-detectors"),
        "{out}"
    );
}

#[test]
fn rejected_v1_candidate_keeps_alias_theme_prompt_detectors_and_settings() {
    let home = Home::new();
    let mut session = home.session();
    session.reload_config().unwrap();
    fs::write(
        home.source(),
        r##"
use pkg sparsh::{ ShellConfig, ShellSettings, Alias, EnvironmentVariable, Theme, Color, PromptConfig, PromptLayout, PromptRow, PromptSegment, PromptSegmentKind, DetectorConfig, GitDetectorConfig, EditorSettings, CompletionSettings, PastePolicy };
fn configure() -> ShellConfig {
    return ShellConfig(
        prompt: PromptConfig(layout: PromptLayout(
            rows: [PromptRow(segments: [PromptSegment(kind: PromptSegmentKind::Literal, text: "ready")])],
            promptSymbol: ">>"
        )),
        theme: Theme().withAccent(accent: Color.fromHex(value: "#aabbcc").unwrap()),
        detectors: DetectorConfig(git: GitDetectorConfig(enabled: false)),
        settings: ShellSettings(
            aliases: [Alias(name: "v1probe", command: "echo", args: ["kept"])],
            environment: [EnvironmentVariable(name: "SPARSH_V1_PROBE", value: "kept")],
            editor: EditorSettings(syntaxHighlighting: false),
            completion: CompletionSettings(maxItems: 7),
            pastePolicy: PastePolicy::AlwaysConfirm
        )
    );
};
"##,
    )
    .unwrap();
    session.reload_config().unwrap();
    let generation = session.config_generation();
    let prompt = session.prompt_config().clone();
    let theme = session.config_theme_layer().clone();
    let settings = session.shell_settings().clone();
    let completion = session.completion_config().clone();
    let environment = session.environment_snapshot();
    assert_eq!(prompt.v1_layout.as_ref().unwrap().prompt_symbol, ">>");
    assert_eq!(
        prompt.v1_layout.as_ref().unwrap().rows[0].segments[0].kind,
        V1SegmentKind::Literal
    );
    assert!(!prompt.v1_detectors.unwrap().git.enabled);
    assert_eq!(
        theme.palette[&PaletteKey::Accent],
        ColorSpec::Rgb(0xaa, 0xbb, 0xcc)
    );
    assert!(!settings.syntax_highlighting);
    assert!(settings.confirm_all_paste);
    assert_eq!(completion.max_items, 7);
    assert!(environment
        .iter()
        .any(|(name, value)| name == "SPARSH_V1_PROBE" && value == "kept"));

    fs::write(
        home.source(),
        "use pkg sparsh::{ ShellConfig, ShellSettings, CompletionSettings };\nfn configure() -> ShellConfig { return ShellConfig(settings: ShellSettings(completion: CompletionSettings(maxItems: 0))); };\n",
    )
    .unwrap();
    let error = session.reload_config().unwrap_err().to_string();
    assert!(error.contains("maxItems"), "{error}");
    assert_eq!(session.config_generation(), generation);
    assert_eq!(session.prompt_config(), &prompt);
    assert_eq!(session.config_theme_layer(), &theme);
    assert_eq!(session.shell_settings(), &settings);
    assert_eq!(session.completion_config(), &completion);
    assert_eq!(session.environment_snapshot(), environment);
    let alias = session.submit("v1probe").unwrap();
    assert!(
        matches!(&alias, ShellResult::Builtin(output) if output.stdout == b"kept\n" && output.status == 0),
        "{alias:?}"
    );

    // This candidate passes type checking and value validation. Applying its second
    // environment entry fails after aliases and the first entry were prepared.
    fs::write(
        home.source(),
        r#"
use pkg sparsh::{ ShellConfig, ShellSettings, Alias, EnvironmentVariable, PromptConfig, PromptLayout };
fn configure() -> ShellConfig {
    return ShellConfig(
        prompt: PromptConfig(layout: PromptLayout(promptSymbol: "changed")),
        settings: ShellSettings(
            aliases: [Alias(name: "partialprobe", command: "echo", args: ["partial"])],
            environment: [
                EnvironmentVariable(name: "SPARSH_PARTIAL_PROBE", value: "partial"),
                EnvironmentVariable(name: "SPARSH_FAILED_EXPANSION", value: "$SPARSH_V1_UNDEFINED_REFERENCE")
            ]
        )
    );
};
"#,
    )
    .unwrap();
    let error = session.reload_config().unwrap_err().to_string();
    assert!(error.contains("SPARSH_V1_UNDEFINED_REFERENCE"), "{error}");
    assert_eq!(session.config_generation(), generation);
    assert_eq!(session.prompt_config(), &prompt);
    assert_eq!(session.config_theme_layer(), &theme);
    assert_eq!(session.shell_settings(), &settings);
    assert_eq!(session.completion_config(), &completion);
    assert_eq!(session.environment_snapshot(), environment);
    assert!(!session
        .environment_snapshot()
        .iter()
        .any(|(name, _)| name == "SPARSH_PARTIAL_PROBE"));
    let alias = session.submit("v1probe").unwrap();
    assert!(
        matches!(&alias, ShellResult::Builtin(output) if output.stdout == b"kept\n" && output.status == 0),
        "{alias:?}"
    );
}

#[test]
fn existing_xdg_sparshconfig_loads_without_rewriting_source() {
    let home = Home::new();
    fs::create_dir_all(home.config_root()).unwrap();
    let source = "struct SparshConfig { aliases: List<Record> = [{ name: \"legacyprobe\"; command: [\"echo\", \"legacy\"]; }]; };\nfn configure() -> SparshConfig { return SparshConfig(); };\n";
    fs::write(home.source(), source).unwrap();
    let output = home.run("legacyprobe");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"legacy\n");
    assert_eq!(fs::read_to_string(home.source()).unwrap(), source);
    assert!(home.config_root().join("SparLock.spar").is_file());
}

#[test]
fn migrated_four_package_configuration_keeps_legacy_imports() {
    let home = Home::new();
    let legacy = home.path().join(".sparsh");
    fs::create_dir_all(legacy.join("src")).unwrap();
    let packages = legacy.join("packages");
    for (directory, name, function, value) in [
        ("sparsh-prompts", "sparsh-prompts", "promptLabel", "P"),
        ("sparsh-themes", "sparsh-themes", "themeLabel", "T"),
        ("sparsh-detectors", "sparsh-detectors", "detectorLabel", "D"),
    ] {
        let root = packages.join(directory);
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join("SparManifest.spar"),
            format!("var sparConfig: Record = {{ name: \"{name}\"; version: \"1.0.0\"; kind: \"library\"; entry: \"src/lib.spar\"; }};"),
        )
        .unwrap();
        fs::write(
            root.join("src/lib.spar"),
            format!("export fn {function}() -> string {{ return \"{value}\"; }};"),
        )
        .unwrap();
    }
    let root = packages.join("sparsh");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("SparManifest.spar"),
        "var sparConfig: Record = { name: \"sparsh\"; version: \"0.9.0\"; kind: \"library\"; entry: \"src/lib.spar\"; };",
    )
    .unwrap();
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/sparsh_types.spar"),
        root.join("src/lib.spar"),
    )
    .unwrap();
    fs::write(
        legacy.join("SparManifest.spar"),
        r#"var sparConfig: Record = {
    name: "legacy-config"; version: "0.9.0"; kind: "config"; entry: "src/config.spar";
    dependencies: {
        sparsh: "path:packages/sparsh";
        sparshPrompts: "path:packages/sparsh-prompts";
        sparshThemes: "path:packages/sparsh-themes";
        sparshDetectors: "path:packages/sparsh-detectors";
    };
};"#,
    )
    .unwrap();
    let source = r#"
use pkg sparsh::{ SparshConfig, SparshAlias };
use pkg sparshPrompts::promptLabel;
use pkg sparshThemes::themeLabel;
use pkg sparshDetectors::detectorLabel;
fn configure() -> SparshConfig {
    return SparshConfig(aliases: [SparshAlias(name: "oldfour", command: ["echo", promptLabel() + themeLabel() + detectorLabel()])]);
};
"#;
    fs::write(legacy.join("src/config.spar"), source).unwrap();

    let migrated = home.run("config migrate");
    assert!(
        migrated.status.success(),
        "{}",
        String::from_utf8_lossy(&migrated.stderr)
    );
    assert_eq!(fs::read_to_string(home.source()).unwrap(), source);
    assert_eq!(
        fs::read_to_string(legacy.join("src/config.spar")).unwrap(),
        source
    );
    let manifest = fs::read_to_string(home.config_root().join("SparManifest.spar")).unwrap();
    for package in ["sparshPrompts", "sparshThemes", "sparshDetectors", "sparsh"] {
        assert!(manifest.contains(package), "{manifest}");
    }
    let output = home.run("oldfour");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"PTD\n");
}

#[test]
fn invalid_environment_diagnostics_do_not_reveal_values() {
    let home = Home::new();
    assert!(home.run("true").status.success());
    let secret = "SPARSH_PRIVATE_SENTINEL_7c42";
    fs::write(
        home.source(),
        format!(
            "use pkg sparsh::{{ ShellConfig, ShellSettings, EnvironmentVariable }};\nfn configure() -> ShellConfig {{ return ShellConfig(settings: ShellSettings(environment: [EnvironmentVariable(name: \"BAD NAME\", value: \"{secret}\")])); }};\n"
        ),
    )
    .unwrap();
    for line in ["reload", "config doctor --compile"] {
        let output = home.run(line);
        let visible = [output.stdout, output.stderr].concat();
        let visible = String::from_utf8_lossy(&visible);
        assert!(
            !visible.contains(secret),
            "{line} leaked an environment value: {visible}"
        );
    }
}
