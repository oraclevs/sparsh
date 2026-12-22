//! Public `|` pipelines preserve byte streams and require explicit type adapters.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

fn shell(home: &Path) -> Command {
    let mut command = configured_shell(home);
    command.arg("--safe");
    command
}

fn configured_shell(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_sparsh"));
    command
        .current_dir(home)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_STATE_HOME", home.join("state"));
    command
}

fn run(home: &Path, source: &str) -> Output {
    shell(home).args(["-c", source]).output().unwrap()
}

#[test]
fn native_listing_binds_the_implicit_source_of_typed_stages() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("pipeline-entry"), b"").unwrap();
    for output in [
        run(home.path(), "ls | select(fields:[\"name\"])"),
        configured_shell(home.path())
            .args(["-c", "ls | select(fields:[\"name\"])"])
            .output()
            .unwrap(),
    ] {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(stdout.contains("{\"name\":\"pipeline-entry\"}"), "{stdout}");
        assert!(!stdout.contains("\"type\""), "{stdout}");
    }
}

#[test]
fn byte_pipes_keep_binary_and_invalid_utf8_unmodified() {
    let home = tempfile::tempdir().unwrap();
    let input = (0u8..=255).cycle().take(512 * 1024).collect::<Vec<_>>();
    let mut child = shell(home.path())
        .args(["-c", "cat | cat"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&input).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, input);
}

#[test]
fn explicit_adapters_cross_byte_and_value_boundaries() {
    let home = tempfile::tempdir().unwrap();
    let output = run(
        home.path(),
        "printf 'name,age\\nAda,31\\n' | from csv | to json",
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"{\"name\":\"Ada\",\"age\":31}\n");

    let output = run(
        home.path(),
        "fn value() -> string { return \"alpha\"; }; value() | to json | cat",
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"\"alpha\"\n");

    let output = run(
        home.path(),
        "fn emit() -> __shell { return __shell { echo hi; }; }; emit() | from lines | to json",
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"\"hi\"\n");
}

#[test]
fn structured_source_can_decode_after_encoding_and_continue_as_a_value() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("pipeline-entry"), b"").unwrap();
    for source in [
        "pwd | to json | from json",
        "pwd | to json | from json | to json",
        "pwd | to json | cat | from json",
    ] {
        let output = run(home.path(), source);
        assert!(
            output.status.success(),
            "{source}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains(&home.path().display().to_string()),
            "{source}: {}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
    for source in [
        "ls | to json | from json | select(fields:[\"name\"])",
        "ls | to json | cat | from json | select(fields:[\"name\"])",
    ] {
        let output = run(home.path(), source);
        assert!(
            output.status.success(),
            "{source}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("pipeline-entry"), "{source}: {stdout}");
        assert!(!stdout.contains("type"), "{source}: {stdout}");
    }
}

#[test]
fn decoded_chains_keep_data_and_nonzero_process_status() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("pipeline-entry"), b"").unwrap();
    for source in [
        "pwd | to json | sh -c 'cat; exit 7' | from json",
        "pwd | to json | sh -c 'cat; exit 7' | from json | to json",
        "pwd | to json | sh -c 'cat; exit 7' | from json | to json | cat",
        "fn emit() -> __shell { return __shell { echo hi; }; }; emit() | sh -c 'cat; exit 7' | from lines | to json",
    ] {
        let output = run(home.path(), source);
        assert_eq!(
            output.status.code(),
            Some(7),
            "{source}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let expected = if source.starts_with("fn emit") {
            "hi".to_string()
        } else {
            home.path().display().to_string()
        };
        assert!(
            String::from_utf8_lossy(&output.stdout).contains(&expected),
            "{source}: {}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
    let output = run(
        home.path(),
        "ls | to json | sh -c 'cat; exit 7' | from json | select(fields:[\"name\"])",
    );
    assert_eq!(output.status.code(), Some(7));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("pipeline-entry"), "{stdout}");
    assert!(!stdout.contains("\"type\""), "{stdout}");
    let output = run(
        home.path(),
        "pwd | to json | sh -c 'cat; exit 7' | from json | to json | sh -c 'cat; exit 9'",
    );
    assert_eq!(output.status.code(), Some(9));

    let output = run(
        home.path(),
        "fn emit() -> __shell { return __shell { echo good; }; }; emit() | sh -c 'cat; printf warning >&2; exit 7' | from lines",
    );
    assert_eq!(output.status.code(), Some(7));
    assert_eq!(output.stdout, b"\"good\"\n");
    assert!(output.stderr.ends_with(b"warning"), "{:?}", output.stderr);
}

#[test]
fn data_function_encoder_honors_output_redirection() {
    let home = tempfile::tempdir().unwrap();
    let output = run(
        home.path(),
        "fn value() -> string { return \"alpha\"; }; value() | to json > encoded.json",
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.is_empty());
    assert_eq!(
        std::fs::read(home.path().join("encoded.json")).unwrap(),
        b"\"alpha\"\n"
    );
}

#[test]
fn shell_result_data_needs_an_explicit_encoder_before_bytes() {
    let home = tempfile::tempdir().unwrap();
    let declaration = "export struct Data { name: string = \"OCC\"; }; fn value() -> ShellResult<Data, string> { return ok(value: Data()); };";
    for stage in ["cat", "from json"] {
        let output = run(home.path(), &format!("{declaration} value() | {stage}"));
        assert_eq!(output.status.code(), Some(2), "{stage}");
        assert!(output.stdout.is_empty(), "{stage}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("to FORMAT"),
            "{stage}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let output = run(
        home.path(),
        &format!("{declaration} value() | to json | cat"),
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"{\"name\":\"OCC\"}\n");
}

#[test]
fn invalid_decoder_does_not_launch_a_function_pipeline() {
    let home = tempfile::tempdir().unwrap();
    let output = run(
        home.path(),
        "fn sideEffect() -> __shell { return __shell { touch launched; }; }; sideEffect() | from missing-format",
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(!home.path().join("launched").exists());
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot decode"));
}

#[test]
fn malformed_streaming_decoder_cancels_its_producer() {
    let home = tempfile::tempdir().unwrap();
    let mut child = shell(home.path())
        .args([
            "-c",
            "fn endless() -> __shell { return __shell { yes invalid-json; }; }; endless() | from jsonl",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let started = Instant::now();
    while child.try_wait().unwrap().is_none() && started.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(20));
    }
    if child.try_wait().unwrap().is_none() {
        child.kill().unwrap();
        panic!("invalid streaming input did not cancel its producer");
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot decode"));
}

#[test]
fn infinite_mixed_producer_hits_the_handoff_limit_and_stops() {
    let home = tempfile::tempdir().unwrap();
    let mut child = shell(home.path())
        .args([
            "-c",
            "fn endless() -> __shell { return __shell { yes; }; }; endless() | pwd",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let started = Instant::now();
    while child.try_wait().unwrap().is_none() && started.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(20));
    }
    if child.try_wait().unwrap().is_none() {
        child.kill().unwrap();
        panic!("mixed pipeline did not stop at the bounded handoff");
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("pipeline handoff exceeded 8 MiB"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn large_mixed_producer_is_rejected_before_the_builtin_runs() {
    let home = tempfile::tempdir().unwrap();
    let output = run(
        home.path(),
        "fn large() -> __shell { return __shell { head -c 9000000 /dev/zero; }; }; large() | pwd",
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("pipeline handoff exceeded 8 MiB"));
}

#[test]
fn function_println_precedes_its_returned_shell_command() {
    let home = tempfile::tempdir().unwrap();
    let output = run(
        home.path(),
        "fn emit() -> __shell { println(value: \"first\"); return __shell { echo second; }; }; emit() | cat",
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"first\nsecond\n");
}

#[test]
fn saved_value_can_feed_an_encoder_and_command_in_script_mode() {
    let home = tempfile::tempdir().unwrap();
    let output = run(home.path(), "pwd | to json; _ | to json | cat");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expected = format!("\"{}\"\n", home.path().display());
    assert_eq!(output.stdout, expected.repeat(2).as_bytes());
}

#[test]
fn structured_builtin_encoder_can_feed_a_command_and_redirection() {
    let home = tempfile::tempdir().unwrap();
    let expected = format!("\"{}\"\n", home.path().display());
    let output = run(home.path(), "pwd | to json | cat");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, expected.as_bytes());

    let output = run(home.path(), "pwd | to json > encoded.json");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.is_empty());
    assert_eq!(
        std::fs::read(home.path().join("encoded.json")).unwrap(),
        expected.as_bytes()
    );

    let output = run(home.path(), "pwd | to json | cat > piped.json");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.is_empty());
    assert_eq!(
        std::fs::read(home.path().join("piped.json")).unwrap(),
        expected.as_bytes()
    );
}

#[test]
fn byte_to_value_mismatch_is_rejected_before_launch() {
    let home = tempfile::tempdir().unwrap();
    let effect = home.path().join("must-not-exist");
    let output = run(
        home.path(),
        &format!("touch {} | to json", effect.display()),
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(!effect.exists());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("pipeline type mismatch at stage 2"),
        "{stderr}"
    );
    assert!(
        stderr.contains("ByteStream") && stderr.contains("from FORMAT"),
        "{stderr}"
    );
}

#[test]
fn retired_pipe_spelling_has_migration_guidance_without_affecting_literals() {
    let home = tempfile::tempdir().unwrap();
    let output = run(home.path(), "pwd |> to json");
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("use `|`"));
    let literal = run(home.path(), "echo '|>'");
    assert!(literal.status.success());
    assert_eq!(literal.stdout, b"|>\n");
}

#[test]
fn an_unbounded_producer_exits_after_the_consumer_stops() {
    let home = tempfile::tempdir().unwrap();
    let mut child = shell(home.path())
        .args(["-c", "yes | head -n 1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let started = Instant::now();
    while child.try_wait().unwrap().is_none() && started.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(20));
    }
    if child.try_wait().unwrap().is_none() {
        child.kill().unwrap();
        panic!("pipeline did not stop after downstream early exit");
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.stdout, b"y\n");
}

#[test]
fn process_failure_status_and_stderr_survive_a_byte_pipeline() {
    let home = tempfile::tempdir().unwrap();
    let output = run(home.path(), "sh -c 'printf pipe-error >&2; exit 7' | cat");
    assert_eq!(output.status.code(), Some(7));
    assert!(output.stdout.is_empty());
    assert!(output.stderr.ends_with(b"pipe-error"));
}
