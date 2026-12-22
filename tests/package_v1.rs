use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn source_compiler() -> PathBuf {
    std::env::var_os("SPAR_V1_COMPILER")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .expect("Sparsh has a workspace parent")
                .join("spar/target/debug/spar")
        })
}

fn spar(compiler: &Path, root: &Path, command: &str, file: Option<&str>) -> Output {
    let mut process = Command::new(compiler);
    process
        .arg(command)
        .current_dir(root)
        .env("HOME", root)
        .env("XDG_DATA_HOME", root.join("xdg-data"))
        .env("XDG_CACHE_HOME", root.join("xdg-cache"))
        .env("XDG_CONFIG_HOME", root.join("xdg-config"))
        .env("XDG_STATE_HOME", root.join("xdg-state"));
    if let Some(file) = file {
        process.arg(file);
    }
    process.output().expect("run source-built Spar compiler")
}

#[test]
fn prompt_preset_matrix_imports_and_renders() {
    let compiler = source_compiler();
    assert!(
        compiler.is_file(),
        "missing Spar compiler at {}",
        compiler.display()
    );
    let root = tempfile::tempdir().unwrap();
    let package = Path::new(env!("CARGO_MANIFEST_DIR")).join("packages/sparsh");
    fs::create_dir(root.path().join("src")).unwrap();
    fs::write(root.path().join("SparManifest.spar"), format!(
        "var sparConfig: Record = {{ name: \"preset-matrix\"; version: \"0.1.0\"; kind: \"application\"; entry: \"src/main.spar\"; dependencies: {{ sparsh: \"path:{}\"; }}; }};",
        package.display(),
    )).unwrap();
    fs::write(
        root.path().join("src/main.spar"),
        include_str!("../packages/sparsh/tests/presets.spar"),
    )
    .unwrap();
    let installed = spar(&compiler, root.path(), "install", None);
    assert!(
        installed.status.success(),
        "{}",
        String::from_utf8_lossy(&installed.stderr)
    );
    let checked = spar(&compiler, root.path(), "check", Some("src/main.spar"));
    assert!(
        checked.status.success(),
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );
    let executed = spar(&compiler, root.path(), "exec", Some("src/main.spar"));
    assert!(
        executed.status.success(),
        "status {:?}: {}",
        executed.status.code(),
        String::from_utf8_lossy(&executed.stderr)
    );
}

#[test]
fn canonical_package_import_defaults_methods_and_visibility() {
    let compiler = source_compiler();
    assert!(
        compiler.is_file(),
        "build the source compiler at {} or set SPAR_V1_COMPILER",
        compiler.display()
    );
    let root = tempfile::tempdir().unwrap();
    let package = Path::new(env!("CARGO_MANIFEST_DIR")).join("packages/sparsh");
    fs::create_dir(root.path().join("src")).unwrap();
    fs::write(
        root.path().join("SparManifest.spar"),
        format!(
            "var sparConfig: Record = {{ name: \"sparsh-v1-consumer\"; version: \"0.1.0\"; kind: \"application\"; entry: \"src/main.spar\"; dependencies: {{ sparsh: \"path:{}\"; }}; }};",
            package.display()
        ),
    )
    .unwrap();
    let installed = spar(&compiler, root.path(), "install", None);
    assert!(
        installed.status.success(),
        "{}",
        String::from_utf8_lossy(&installed.stderr)
    );

    let entry = root.path().join("src/main.spar");
    fs::write(
        &entry,
        r##"
use pkg sparsh::{ ShellConfig, Theme, PromptConfig, PromptLayout, PromptRow, PromptRenderer, PromptContext, Color, ColorDepth, ColorRole, StyledText, TerminalCapabilities, GitState, ProjectInfo, ProjectKind, DetectorContext, DetectorAvailability, DetectorError, DetectorErrorKind, isFresh, PastePolicy, ShellSettings, Alias, Abbreviation, EnvironmentVariable, Key, KeyChord, KeyBinding, EditorAction };

fn columns(text: string) -> int {
    return text.replace(from: "界", to: "界界").length();
};

fn configure() -> ShellConfig {
    return ShellConfig.default()
        .withTheme(theme: Theme().withAccent(accent: Color.fromHex(value: "#aabbcc").unwrap()))
        .withPrompt(prompt: PromptConfig().withLayout(layout: PromptLayout.compact()))
        .withSettings(settings: ShellSettings(
            aliases: [Alias(name: "ll", command: "ls", args: ["-l"])],
            abbreviations: [Abbreviation(trigger: "gco", expansion: "git checkout")],
            environment: [EnvironmentVariable(name: "EDITOR", value: "vi")],
            pastePolicy: PastePolicy::AlwaysConfirm
        ));
};

fn main() -> int {
    var plain: ShellConfig = ShellConfig();
    var config: ShellConfig = configure();
    var color: Color = Color.fromHex(value: "#aabbcc").unwrap();
    if plain.settings.pastePolicy != PastePolicy::ConfirmMultiline { return 1; }
    if config.prompt.layout.spacing != 0 { return 2; }
    if config.theme.prompt.accent.red() != 170 { return 3; }
    if !config.validate().isOk() { return 13; }
    if !ShellConfig(prompt: PromptConfig(layout: PromptLayout(spacing: -1))).validate().isErr() { return 14; }
    if plain.withTheme(theme: config.theme).prompt.layout.promptSymbol != plain.prompt.layout.promptSymbol { return 15; }
    if config.withPrompt(prompt: PromptConfig()).theme.prompt.accent.red() != 170 { return 16; }
    if config.settings.aliases[0].args[0] != "-l" { return 4; }
    if config.settings.abbreviations[0].trigger != "gco" { return 5; }
    if color.green() != 187 || color.blue() != 204 { return 6; }
    if !Color.fromHex(value: "invalid").isErr() { return 7; }
    if !Color.rgb(red: 256, green: 0, blue: 0).isErr() { return 8; }
    if color.lighten(percent: 100).red() != 255 { return 9; }
    if color.darken(percent: 100).red() != 0 { return 10; }
    if !isFresh(snapshot: GitState(context: DetectorContext(workingDirectory: "/repo", generation: 4)), workingDirectory: "/repo", generation: 4) { return 11; }
    if isFresh(snapshot: ProjectInfo(context: DetectorContext(workingDirectory: "/repo", generation: 3)), workingDirectory: "/repo", generation: 4) { return 12; }
    var project: ProjectInfo = ProjectInfo(kind: ProjectKind::Rust, error: some<DetectorError>(value: DetectorError(kind: DetectorErrorKind::TimedOut)));
    if project.kind != ProjectKind::Rust || project.error.isNone() { return 17; }
    if StyledText(text: "x", role: ColorRole::Accent).resolve(theme: Theme(), capabilities: TerminalCapabilities(colorDepth: ColorDepth::Ansi256, noColor: true)).color.depth != ColorDepth::NoColor { return 18; }
    var liveTerminal: TerminalCapabilities = TerminalCapabilities.current();
    if !liveTerminal.noColor || liveTerminal.colorDepth != ColorDepth::NoColor || liveTerminal.size.columns <= 0 || liveTerminal.size.rows <= 0 { return 39; }
    if StyledText(text: "x", role: ColorRole::Accent).resolve(theme: Theme(), capabilities: TerminalCapabilities(colorDepth: ColorDepth::Ansi256)).color.index < 16 { return 19; }
    if color.forDepth(depth: ColorDepth::TrueColor).red != 170 { return 20; }
    if color.forDepth(depth: ColorDepth::Ansi16).index < 0 { return 21; }
    var context: PromptContext = PromptContext(workingDirectory: "/home/me/repo", homeDirectory: "/home/me", generation: 4, git: GitState(availability: DetectorAvailability::Available, context: DetectorContext(workingDirectory: "/home/me/repo", generation: 4), branch: "main"));
    var prompt = PromptRenderer.render(prompt: PromptConfig(layout: PromptLayout.twoLine()), context: context, maxColumns: 40, measureColumns: columns);
    if prompt.plainText() != "~/repo main\n❯" { return 22; }
    var narrow = PromptRenderer.render(prompt: PromptConfig(), context: PromptContext(workingDirectory: "界界界"), maxColumns: 4, measureColumns: columns);
    if narrow.plainText() != "… ❯" { return 23; }
    var stale = PromptRenderer.render(prompt: PromptConfig(layout: PromptLayout.twoLine()), context: PromptContext(workingDirectory: "/repo", generation: 4, git: GitState(availability: DetectorAvailability::Available, context: DetectorContext(workingDirectory: "/repo", generation: 3), branch: "stale")), maxColumns: 40, measureColumns: columns);
    if stale.plainText().contains(needle: "stale") { return 24; }
    if !ShellConfig(prompt: PromptConfig(layout: PromptLayout(rows: []))).validate().isErr() { return 25; }
    if !ShellConfig(prompt: PromptConfig(layout: PromptLayout(rows: [PromptRow(segments: [])]))).validate().isErr() { return 26; }
    if !ShellConfig(prompt: PromptConfig(layout: PromptLayout(promptSymbol: ""))).validate().isErr() { return 27; }
    if !ShellConfig(settings: ShellSettings(environment: [EnvironmentVariable(name: "A=B", value: "secret")])).validate().isErr() { return 28; }
    var environmentError = ShellConfig(settings: ShellSettings(environment: [EnvironmentVariable(name: "A=B", value: "secret")])).validate().unwrapErr();
    if environmentError.field != "settings.environment" || environmentError.message.contains(needle: "secret") { return 36; }
    if !ShellConfig(settings: ShellSettings(environment: [EnvironmentVariable(name: "", value: "secret")])).validate().isErr() { return 29; }
    if !ShellConfig(settings: ShellSettings(environment: [EnvironmentVariable(name: "2BAD", value: "secret")])).validate().isErr() { return 30; }
    if !ShellConfig(settings: ShellSettings(environment: [EnvironmentVariable(name: "EDITOR", value: "a"), EnvironmentVariable(name: "EDITOR", value: "b")])).validate().isErr() { return 31; }
    if !ShellConfig(settings: ShellSettings(aliases: [Alias(name: "bad name", command: "ls")])).validate().isErr() { return 32; }
    if !ShellConfig(settings: ShellSettings(aliases: [Alias(name: "ll", command: "ls"), Alias(name: "ll", command: "ls")])).validate().isErr() { return 33; }
    if !ShellConfig(settings: ShellSettings(keybindings: [KeyBinding(chord: KeyChord(key: Key::Tab), action: EditorAction::Complete), KeyBinding(chord: KeyChord(key: Key::Tab), action: EditorAction::AcceptLine)])).validate().isErr() { return 34; }
    if !ShellConfig(settings: ShellSettings(keybindings: [KeyBinding(chord: KeyChord(key: Key::Character), action: EditorAction::Complete)])).validate().isErr() { return 35; }
    if !ShellConfig(settings: ShellSettings(environment: [EnvironmentVariable(name: "_EDITOR9", value: "")], aliases: [Alias(name: "ll", command: "/path with space/ls")])).validate().isOk() { return 37; }
    if !ShellConfig(settings: ShellSettings(keybindings: [KeyBinding(chord: KeyChord(key: Key::Tab), action: EditorAction::Complete), KeyBinding(chord: KeyChord(key: Key::Tab, ctrl: true), action: EditorAction::AcceptLine)])).validate().isOk() { return 38; }
    return 0;
};
"##,
    )
    .unwrap();
    let checked = spar(&compiler, root.path(), "check", Some("src/main.spar"));
    assert!(
        checked.status.success(),
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );
    let executed = spar(&compiler, root.path(), "exec", Some("src/main.spar"));
    assert!(
        executed.status.success(),
        "status {:?}: {}",
        executed.status.code(),
        String::from_utf8_lossy(&executed.stderr)
    );

    fs::write(
        &entry,
        r#"
use pkg sparsh::{ ShellConfig, Color };
fn main() -> int {
    var config: ShellConfig = ShellConfig(theme: "red");
    var color: Color = Color(red: 3);
    return 0;
};
"#,
    )
    .unwrap();
    let rejected = spar(&compiler, root.path(), "check", Some("src/main.spar"));
    let diagnostics = String::from_utf8_lossy(&rejected.stderr);
    assert!(!rejected.status.success(), "invalid consumer was accepted");
    assert!(
        diagnostics.contains("expects Theme but got string"),
        "{diagnostics}"
    );
    assert!(diagnostics.contains("private fields"), "{diagnostics}");
}
