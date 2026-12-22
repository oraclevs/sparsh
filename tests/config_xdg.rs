//! Drives the public migration command with isolated XDG directories.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn run(home: &Path, command: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sparsh"))
        .current_dir(home)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_CACHE_HOME", home.join(".cache"))
        .env("XDG_STATE_HOME", home.join(".local/state"))
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .env("NO_COLOR", "1")
        .args(["-c", command])
        .output()
        .unwrap()
}

#[test]
fn explicit_migration_validates_then_activates_typed_config() {
    let home = tempfile::tempdir().unwrap();
    let old = home.path().join(".sparsh/src");
    fs::create_dir_all(&old).unwrap();
    let source =
        "struct SparshConfig {}; fn configure() -> SparshConfig { return SparshConfig(); };";
    fs::write(old.join("config.spar"), source).unwrap();

    let output = run(home.path(), "config migrate");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("migrated configuration"));
    let canonical = home.path().join(".config/sparsh");
    assert_eq!(
        fs::read_to_string(canonical.join("config.spar")).unwrap(),
        source
    );
    assert_eq!(fs::read_to_string(old.join("config.spar")).unwrap(), source);
    assert!(canonical.join("SparLock.spar").is_file());
    assert!(home.path().join(".cache/sparsh/.compiled").is_dir());

    let output = run(home.path(), "config status");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains(".config/sparsh"));

    for command in ["help config", "config --help"] {
        let output = run(home.path(), command);
        assert!(
            output.status.success(),
            "{command}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let help = String::from_utf8_lossy(&output.stdout);
        assert!(
            help.contains("configure() -> SparshConfig"),
            "{command}: {help}"
        );
        assert!(help.contains("XDG_CONFIG_HOME"), "{command}: {help}");
    }
}

#[test]
fn invalid_legacy_config_cannot_be_published() {
    let home = tempfile::tempdir().unwrap();
    let old = home.path().join(".sparsh/src");
    fs::create_dir_all(&old).unwrap();
    fs::write(old.join("config.spar"), "invalid {{{").unwrap();

    let output = run(home.path(), "config migrate");
    assert!(!output.status.success());
    assert!(!home.path().join(".config/sparsh").exists());
    assert_eq!(
        fs::read_to_string(old.join("config.spar")).unwrap(),
        "invalid {{{"
    );
}

#[test]
fn failed_final_reload_preserves_legacy_and_allows_retry() {
    let home = tempfile::tempdir().unwrap();
    let old = home.path().join(".sparsh/src/config.spar");
    fs::create_dir_all(old.parent().unwrap()).unwrap();
    let source =
        "struct SparshConfig {}; fn configure() -> SparshConfig { return SparshConfig(); };";
    fs::write(&old, source).unwrap();
    let state_theme = home.path().join(".local/state/sparsh/theme.generated.spar");
    fs::create_dir_all(state_theme.parent().unwrap()).unwrap();
    fs::write(&state_theme, "struct Theme {").unwrap();

    let output = run(home.path(), "config migrate");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("migrated configuration failed to reload"),
        "{stderr}"
    );
    assert!(!home.path().join(".config/sparsh").exists());
    assert_eq!(fs::read_to_string(&old).unwrap(), source);
    assert_eq!(fs::read_to_string(&state_theme).unwrap(), "struct Theme {");
    let recovered = fs::read_dir(home.path().join(".config"))
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with(".sparsh-migration-"))
        })
        .unwrap();
    assert_eq!(
        fs::read_to_string(recovered.join("sparsh/config.spar")).unwrap(),
        source
    );

    fs::remove_file(&state_theme).unwrap();
    let retry = run(home.path(), "config migrate");
    assert!(
        retry.status.success(),
        "{}",
        String::from_utf8_lossy(&retry.stderr)
    );
    assert!(home.path().join(".config/sparsh/config.spar").is_file());
}
