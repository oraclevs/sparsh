//! SPA completion callbacks end to end: a real `sparsh --completion-worker` process runs
//! functions from a real `completions.spar`.

use std::time::{Duration, Instant};

use sparsh_core::{complete, prewarm_user_completions, CompletionRequest, CompletionSnapshot};

const SDK: &str = include_str!("../examples/sparsh_types.spar");

const USER: &str = r##"
fn targets(context: SparshCompletionContext) -> List<SparshCandidate> {
    return [
        SparshCandidate(text: "${context.command}-alpha", description: "from ${context.cwd}"),
        SparshCandidate(text: "${context.command}-beta", label: "Beta", category: SparshCandidateKind::Branch),
        SparshCandidate(text: "unrelated"),
    ];
};

fn slow(context: SparshCompletionContext) -> List<SparshCandidate> {
    var mut spin: int = 0;
    while spin < 2000000000 { spin = spin + 1; }
    return [SparshCandidate(text: "late")];
};

fn broken(context: SparshCompletionContext) -> List<SparshCandidate> {
    return [SparshCandidate(text: "x")];
};

var completions: Record = {
    mytool: SparshCommandCompletion(
        options: [
            SparshCompletionOption(name: "--target", takesValue: true, kind: SparshValueKind::Callback, callback: SparshCallback(name: "targets", cacheSeconds: 0)),
            SparshCompletionOption(name: "--slow", takesValue: true, kind: SparshValueKind::Callback, callback: SparshCallback(name: "slow", timeoutMs: 300)),
            SparshCompletionOption(name: "--missing", takesValue: true, kind: SparshValueKind::Callback, callback: SparshCallback(name: "nope")),
        ],
        subcommands: [SparshSubcommand(name: "deploy", description: "Ship it")],
        positionals: [SparshCompletionArgument(kind: SparshValueKind::Callback, callback: SparshCallback(name: "targets", cacheSeconds: 0))],
    );
};
var sparOutput: Record = { completions: completions; };
"##;

fn names(snapshot: &CompletionSnapshot, line: &str) -> Vec<String> {
    complete(
        snapshot,
        CompletionRequest {
            line,
            cursor: line.len(),
        },
    )
    .into_iter()
    .map(|i| i.replacement)
    .collect()
}

#[test]
fn spa_callbacks_supply_candidates_with_deadlines_and_errors() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join(".config/sparsh")).unwrap();
    let source = home.path().join(".config/sparsh/completions.spar");
    std::fs::write(&source, format!("{SDK}\n{USER}")).unwrap();
    // SAFETY: this is the only test in this binary, so nothing else reads the environment concurrently.
    unsafe {
        std::env::set_var("HOME", home.path());
        std::env::set_var("XDG_CONFIG_HOME", home.path().join(".config"));
        std::env::set_var("XDG_CACHE_HOME", home.path().join(".cache"));
        std::env::set_var("XDG_STATE_HOME", home.path().join(".local/state"));
        std::env::set_var("XDG_DATA_HOME", home.path().join(".local/share"));
        std::env::set_var("SPARSH_COMPLETION_WORKER_EXE", env!("CARGO_BIN_EXE_sparsh"));
        std::env::set_var("SPARSH_COMPLETION_SPECS_EXE", env!("CARGO_BIN_EXE_sparsh"));
    }
    let worker = std::process::Command::new(env!("CARGO_BIN_EXE_sparsh"))
        .arg("--completion-specs")
        .arg(&source)
        .output()
        .unwrap();
    assert!(worker.status.success());
    let response: serde_json::Value = serde_json::from_slice(&worker.stdout).unwrap();
    assert!(response["ok"]["completions"]["mytool"].is_object());
    let malformed = home.path().join(".config/sparsh/malformed.spar");
    std::fs::write(&malformed, "invalid {{{").unwrap();
    let worker = std::process::Command::new(env!("CARGO_BIN_EXE_sparsh"))
        .arg("--completion-specs")
        .arg(malformed)
        .output()
        .unwrap();
    let response: serde_json::Value = serde_json::from_slice(&worker.stdout).unwrap();
    assert!(response["error"]
        .as_str()
        .is_some_and(|error| !error.is_empty()));
    let work = tempfile::tempdir().unwrap();
    std::fs::write(work.path().join("zzfile.txt"), "").unwrap();
    let snapshot = CompletionSnapshot::for_session(work.path().to_path_buf(), "", &[]);
    prewarm_user_completions();
    let ready_by = Instant::now() + Duration::from_secs(3);
    while !names(&snapshot, "mytool depl").contains(&"deploy".to_string()) {
        assert!(
            Instant::now() < ready_by,
            "user completion source did not load"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    // Option value: computed from the typed context, filtered and ranked by the shell.
    let started = Instant::now();
    let found = complete(
        &snapshot,
        CompletionRequest {
            line: "mytool --target ",
            cursor: 17,
        },
    );
    eprintln!(
        "first callback (includes worker start): {:?}",
        started.elapsed()
    );
    let texts: Vec<_> = found.iter().map(|i| i.replacement.as_str()).collect();
    assert_eq!(texts, ["mytool-alpha", "mytool-beta", "unrelated"]);
    assert!(found[0]
        .description
        .as_deref()
        .unwrap()
        .starts_with("from /"));
    assert_eq!(found[1].description.as_deref(), Some("Beta"));
    assert_eq!(
        names(&snapshot, "mytool --target mytool-b"),
        ["mytool-beta"],
        "the shell filters what the callback returns"
    );
    assert!(
        !names(&snapshot, "mytool --target ").contains(&"zzfile.txt".to_string()),
        "no file fallback"
    );

    // A warm call reuses the worker: no start-up cost.
    let warm = Instant::now();
    names(&snapshot, "mytool --target m");
    eprintln!("warm callback: {:?}", warm.elapsed());
    assert!(warm.elapsed() < Duration::from_millis(250));

    // Positional callback, and static parts of the same specification.
    assert_eq!(names(&snapshot, "mytool depl"), ["deploy"]);
    assert_eq!(
        names(&snapshot, "mytool mytool-a")[0],
        "mytool-alpha",
        "best match first"
    );

    // A callback that never returns is killed at its deadline; the next request recovers.
    let slow = Instant::now();
    assert!(names(&snapshot, "mytool --slow ").is_empty());
    assert!(
        slow.elapsed() < Duration::from_secs(2),
        "deadline respected: {:?}",
        slow.elapsed()
    );
    assert_eq!(
        names(&snapshot, "mytool --target mytool-a")[0],
        "mytool-alpha",
        "worker restarted after the kill"
    );

    // An unknown function degrades to no candidates (and no files) with a reason in the trace.
    assert!(names(&snapshot, "mytool --missing ").is_empty());
    let report = sparsh_core::completion_debug(&snapshot, "mytool --missing ", None).to_text();
    assert!(report.contains("defines no function `nope`"), "{report}");
    let report = sparsh_core::completion_debug(&snapshot, "mytool --target ", None).to_text();
    assert!(
        report.contains("SPA callback targets()") && report.contains("3 before matching"),
        "{report}"
    );
}
