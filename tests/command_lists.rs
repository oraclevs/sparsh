//! Commands after `reload`, `source`, `theme` and a failed `exec` in one list must still run,
//! in order, honouring `&&`/`||`/`;`. Every test drives the real binary with a disposable HOME.
use std::fs;
use std::path::Path;
use std::process::Command;

const VALID: &str =
    "struct SparshConfig {};\nfn configure() -> SparshConfig { return SparshConfig(); };\n";

struct Home(tempfile::TempDir);

impl Home {
    fn new() -> Self {
        let home = Home(tempfile::tempdir().unwrap());
        fs::create_dir_all(home.0.path().join(".config/sparsh")).unwrap();
        fs::write(home.0.path().join(".config/sparsh/config.spar"), VALID).unwrap();
        fs::write(home.0.path().join("ok.sh"), "echo from-sh\n").unwrap();
        fs::write(home.0.path().join("ok.spar"), "var sourced: int = 4;\n").unwrap();
        fs::write(home.0.path().join("bad.spar"), "var broken: int = ;;;\n").unwrap();
        home
    }

    fn sh(&self, line: &str) -> (String, String, i32) {
        let output = Command::new(env!("CARGO_BIN_EXE_sparsh"))
            .current_dir(self.0.path())
            .env("HOME", self.0.path())
            .env("XDG_CONFIG_HOME", self.0.path().join(".config"))
            .env("XDG_CACHE_HOME", self.0.path().join(".cache"))
            .env("XDG_DATA_HOME", self.0.path().join(".local/share"))
            .env_remove("SPARSH_SAFE")
            .env("NO_COLOR", "1")
            .args(["-c", line])
            .output()
            .unwrap();
        (
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
            output.status.code().unwrap_or(-1),
        )
    }

    #[allow(dead_code)]
    fn path(&self) -> &Path {
        self.0.path()
    }
}

#[test]
fn reload_then_more_commands_runs_everything_in_order() {
    let (out, _, code) = Home::new().sh("echo a; reload; echo b; echo c");
    assert_eq!(out, "a\nb\nc\n");
    assert_eq!(code, 0);
}

#[test]
fn reload_status_feeds_the_conditionals() {
    let home = Home::new();
    assert_eq!(home.sh("reload && echo yes").0, "yes\n");
    assert_eq!(home.sh("reload || echo no").0, "");
    let (out, _, code) = home.sh("reload; false");
    assert_eq!((out.as_str(), code), ("", 1));
}

#[test]
fn source_then_builtin_and_external() {
    let home = Home::new();
    assert_eq!(
        home.sh("source ok.spar; echo after-source").0,
        "after-source\n"
    );
    assert_eq!(home.sh("source ok.sh; /bin/echo external").0, "external\n");
}

#[test]
fn failed_source_reports_and_the_list_goes_on_per_its_joins() {
    let home = Home::new();
    let (out, err, code) = home.sh("source bad.spar; echo after");
    assert_eq!(out, "after\n");
    assert!(!err.is_empty(), "{err}");
    assert_eq!(code, 0);
    let (out, err, code) = home.sh("source bad.spar && echo skipped");
    assert_eq!(out, "");
    assert!(!err.is_empty());
    assert_ne!(code, 0);
    assert_eq!(
        home.sh("source bad.spar || echo recovered").0,
        "recovered\n"
    );
}

#[test]
fn theme_change_then_commands() {
    let home = Home::new();
    let (out, _, code) = home.sh("theme list; echo after-theme");
    assert!(
        out.contains("default") && out.ends_with("after-theme\n"),
        "{out}"
    );
    assert_eq!(code, 0);
    assert!(home
        .sh("theme set default; echo done")
        .0
        .ends_with("done\n"));
}

#[test]
fn failed_theme_then_conditionals() {
    let home = Home::new();
    let (out, err, _) = home.sh("theme set nosuchtheme || echo fallback");
    assert_eq!(out, "fallback\n");
    assert!(!err.is_empty());
}

#[test]
fn failed_exec_reports_and_the_list_goes_on() {
    let home = Home::new();
    let (out, err, code) = home.sh("exec nosuchprog_xyz || echo fallback");
    assert_eq!(out, "fallback\n");
    assert!(err.contains("nosuchprog_xyz"), "{err}");
    assert_eq!(code, 0);
    let (out, _, code) = home.sh("exec nosuchprog_xyz; echo after");
    assert_eq!(out, "after\n");
    assert_eq!(code, 0);
}

#[test]
fn successful_exec_replaces_the_process_so_nothing_after_it_runs() {
    let (out, _, code) = Home::new().sh("echo before; exec /bin/echo replaced; echo never");
    assert_eq!(out, "before\nreplaced\n");
    assert_eq!(code, 0);
}

#[test]
fn exit_still_stops_the_list() {
    let (out, _, code) = Home::new().sh("echo a; exit 3; echo never");
    assert_eq!(out, "a\n");
    assert_eq!(code, 3);
}

#[test]
fn several_requests_in_one_list() {
    let (out, _, _) = Home::new().sh("reload; source ok.spar; theme set default; reload; echo end");
    assert!(out.ends_with("end\n"), "{out}");
}

#[test]
fn pipelines_and_requests_mix() {
    let (out, _, _) = Home::new().sh("echo x | cat; reload; echo y | cat");
    assert_eq!(out, "x\ny\n");
}

#[test]
fn rollback_then_commands() {
    let home = Home::new();
    home.sh("reload");
    let (out, _, _) = home.sh("config rollback; echo after-rollback");
    assert!(out.ends_with("after-rollback\n"), "{out}");
}

#[test]
fn output_before_a_failing_reload_is_not_lost() {
    let home = Home::new();
    home.sh("true");
    fs::write(
        home.path().join(".config/sparsh/config.spar"),
        "this is not spar {{{\n",
    )
    .unwrap();
    let (out, err, _) = home.sh("echo a; reload; echo b");
    assert_eq!(out, "a\nb\n", "{err}");
    assert!(err.contains("error"), "{err}");
    let (out, _, _) = home.sh("echo a; reload; echo $?");
    assert_eq!(out, "a\n1\n");
}

#[test]
fn later_commands_see_the_state_earlier_ones_left() {
    let home = Home::new();
    for (line, expected) in [
        ("false; echo $?", "1\n"),
        ("export SPARSH_T=1; echo $SPARSH_T", "1\n"),
        ("cd /usr && echo $PWD", "/usr\n"),
        ("false && echo no || echo $?", "1\n"),
        ("true; echo $?; false; echo $?", "0\n1\n"),
        ("echo \"x;y\"; echo $?", "x;y\n0\n"),
        ("echo a; /bin/sh -c 'exit 3'; echo $?", "a\n3\n"),
    ] {
        let (out, err, code) = home.sh(line);
        assert_eq!(out, expected, "{line}: {err}");
        assert_eq!(code, 0, "{line}");
    }
}

#[test]
fn the_exit_status_of_a_list_with_expansions_is_the_last_command_that_ran() {
    let home = Home::new();
    assert_eq!(home.sh("echo $HOME > /dev/null; false").2, 1);
    assert_eq!(home.sh("false || echo $HOME > /dev/null").2, 0);
    assert_eq!(home.sh("true && false; echo $? > /dev/null && exit 4").2, 4);
}
