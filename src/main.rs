use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::time::Instant;

use sparsh_core::{SessionMode, ShellResult, ShellSession, StartupMode};
use sparsh_ui::{
    edit_buffer_file, render_command_diagnostic, render_error, render_outcome, render_result,
    run_interactive, run_noninteractive_loop, ColorPolicy, Theme,
};

const HELP: &str = "\
Sparsh — the Spar shell

usage:
  sparsh
  sparsh -c <input>
  sparsh theme [list | set NAME | import FILE | export FILE]
  sparsh doctor --timings
  sparsh --safe | --no-config [-c <input>]
  sparsh --login
  sparsh --remote-command <input>
  sparsh --help
  sparsh --version
";

fn version_string() -> String {
    format!("sparsh {}", env!("CARGO_PKG_VERSION"))
}

enum CliMode {
    Default,
    EditBuffer(PathBuf),
    Theme(Vec<String>),
    DoctorTimings,
    Startup(StartupMode),
    Help,
    Version,
    PromptWorker,
    CompletionWorker(PathBuf),
    CompletionSpecs(PathBuf),
    ConfigWorker { explicit: bool },
}

/// `--safe` / `--no-config` and `SPARSH_SAFE=1` select safe mode before any
/// configuration is read; they combine with the other modes.
fn split_safe_flag(arguments: Vec<String>) -> (bool, Vec<String>) {
    let safe_env =
        std::env::var_os("SPARSH_SAFE").is_some_and(|value| !value.is_empty() && value != "0");
    let safe = safe_env
        || arguments
            .iter()
            .any(|arg| arg == "--safe" || arg == "--no-config");
    (
        safe,
        arguments
            .into_iter()
            .filter(|arg| arg != "--safe" && arg != "--no-config")
            .collect(),
    )
}

fn parse_args(arguments: impl IntoIterator<Item = String>) -> Result<CliMode, String> {
    let arguments = arguments.into_iter().collect::<Vec<_>>();
    match arguments.as_slice() {
        [] => Ok(CliMode::Default),
        [name, args @ ..] if name == "theme" => Ok(CliMode::Theme(args.to_vec())),
        [name, flag] if name == "doctor" && flag == "--timings" => Ok(CliMode::DoctorTimings),
        [flag] if flag == "--help" => Ok(CliMode::Help),
        [flag] if flag == "--version" => Ok(CliMode::Version),
        [flag] if flag == "--prompt-worker" => Ok(CliMode::PromptWorker),
        [flag] if flag == "--config-worker" => Ok(CliMode::ConfigWorker { explicit: false }),
        [flag, option] if flag == "--config-worker" && option == "--explicit" => {
            Ok(CliMode::ConfigWorker { explicit: true })
        }
        [flag, path] if flag == "--completion-worker" => {
            Ok(CliMode::CompletionWorker(PathBuf::from(path)))
        }
        [flag, path] if flag == "--completion-specs" => {
            Ok(CliMode::CompletionSpecs(PathBuf::from(path)))
        }
        [flag] if flag == "--login" => Ok(CliMode::Startup(StartupMode::Login)),
        [flag, path] if flag == "--edit-buffer" => {
            Ok(CliMode::EditBuffer(PathBuf::from(path.as_str())))
        }
        [flag, input] if flag == "-c" => Ok(CliMode::Startup(StartupMode::Command(input.clone()))),
        [flag, input] if flag == "--remote-command" => {
            Ok(CliMode::Startup(StartupMode::RemoteCommand(input.clone())))
        }
        _ => Err("invalid arguments".into()),
    }
}

/// Lets the session restart this binary (load deadline) and start the compiling worker.
fn supervise(session: &mut ShellSession) {
    let mut args = std::env::args_os();
    let (Some(argv0), Ok(exe)) = (args.next(), std::env::current_exe()) else {
        return;
    };
    session.set_supervision(sparsh_core::Supervision {
        exe,
        args: args.collect(),
        argv0,
    });
}

/// `--config-worker`: compile the configuration and publish it; see `sparsh_core::config_worker`.
fn run_config_worker(explicit: bool) -> i32 {
    match ShellSession::try_new_for(&StartupMode::Command(String::new()), false, false) {
        Ok(mut session) => session.run_config_worker(explicit),
        Err(error) => {
            eprintln!("{error}");
            sparsh_core::config_worker::EXIT_USER_ERROR
        }
    }
}

/// Reports phase durations only; configuration values and history never enter output.
fn run_doctor_timings(safe: bool) -> i32 {
    let started = Instant::now();
    let startup = StartupMode::Command(String::new());
    let mut session = match ShellSession::try_new_for(&startup, false, false) {
        Ok(session) => session,
        Err(error) => {
            eprintln!("sparsh doctor: {error}");
            return error.status();
        }
    };
    let session_init = started.elapsed();
    session.set_safe_mode(safe);
    let config_started = Instant::now();
    let config = session.load_user_config();
    let config_load = config_started.elapsed();
    let finish_started = Instant::now();
    session.finish_startup();
    let startup_finish = finish_started.elapsed();
    let snapshot_started = Instant::now();
    let ui = session.ui_snapshot();
    let ui_snapshot = snapshot_started.elapsed();
    let completion_started = Instant::now();
    let _ = session.completion_snapshot();
    let completion_snapshot = completion_started.elapsed();
    let project_started = Instant::now();
    let _ = sparsh_ui::detect_projects(ui.cwd());
    let project_detection = project_started.elapsed();
    let git_started = Instant::now();
    let _ = sparsh_ui::GitProbe::new().state(ui.cwd());
    let git_detection = git_started.elapsed();
    println!("sparsh doctor timings (ms)");
    println!("session_init={:.3}", session_init.as_secs_f64() * 1000.0);
    println!("config_load={:.3}", config_load.as_secs_f64() * 1000.0);
    println!(
        "config_status={}",
        if config.error.is_some() {
            "error"
        } else {
            "ok"
        }
    );
    println!(
        "startup_finish={:.3}",
        startup_finish.as_secs_f64() * 1000.0
    );
    println!("ui_snapshot={:.3}", ui_snapshot.as_secs_f64() * 1000.0);
    println!(
        "completion_snapshot={:.3}",
        completion_snapshot.as_secs_f64() * 1000.0
    );
    println!(
        "project_detection={:.3}",
        project_detection.as_secs_f64() * 1000.0
    );
    println!("git_detection={:.3}", git_detection.as_secs_f64() * 1000.0);
    println!("total={:.3}", started.elapsed().as_secs_f64() * 1000.0);
    0
}

/// Loads configuration (or bypasses it) and reports what happened. The shell
/// is usable whatever the outcome; see `ShellSession::load_user_config`.
fn load_config_or_report(session: &mut ShellSession, err: &mut impl Write) {
    let report = session.load_user_config();
    if let Some(error) = &report.error {
        let _ = render_error(error, None, &Theme::plain(), err);
    }
    for notice in &report.notices {
        let _ = writeln!(err, "sparsh: {notice}");
    }
}

fn run_one_command(startup: StartupMode, input: String, safe: bool) -> i32 {
    let mut session = match ShellSession::try_new_for(&startup, false, false) {
        Ok(session) => session,
        Err(error) => {
            let _ = render_error(&error, None, &Theme::plain(), &mut io::stderr().lock());
            return error.status();
        }
    };
    session.set_safe_mode(safe);
    supervise(&mut session);
    let stdout = io::stdout();
    let stderr = io::stderr();
    let mut out = stdout.lock();
    // load with an unlocked handle: the config watchdog writes to stderr from another thread
    load_config_or_report(&mut session, &mut io::stderr());
    let mut err = stderr.lock();
    if let Err(error) = sparsh_ui::attach_noninteractive_history(&mut session) {
        let _ = writeln!(err, "sparsh: cannot open history: {error}");
    }
    session.finish_startup();
    if let Some(status) = sparsh_ui::run_prompt_command(&mut session, &input, &mut out, &mut err) {
        return status;
    }

    let mut stream_failed = false;
    let submitted = session.submit_script_streaming(&input, &mut |outcome| {
        if render_outcome(outcome, &Theme::plain(), false, &mut out, &mut err).is_err() {
            stream_failed = true;
        }
    });
    if stream_failed {
        return 1;
    }
    match submitted {
        Ok(result) => {
            let status = result_status(&result);
            if let ShellResult::Sequence(_) = &result {
                return status;
            }
            if let Err(error) = render_result(&result, &Theme::plain(), false, &mut out) {
                let _ = writeln!(err, "sparsh: {error}");
                return 1;
            }
            if let ShellResult::CommandStatus {
                diagnostic: Some(diagnostic),
                ..
            } = &result
            {
                if render_command_diagnostic(diagnostic, Some(&input), &Theme::plain(), &mut err)
                    .is_err()
                {
                    return 1;
                }
            }
            status
        }
        Err(error) => {
            let status = error.status();
            if render_error(&error, Some(&input), &Theme::plain(), &mut err).is_err() {
                return 1;
            }
            status
        }
    }
}

fn run_theme_cli(args: Vec<String>, safe: bool) -> i32 {
    let startup = StartupMode::Command("theme".into());
    let mut session = match ShellSession::try_new_for(&startup, false, false) {
        Ok(session) => session,
        Err(error) => {
            let _ = render_error(&error, None, &Theme::plain(), &mut io::stderr().lock());
            return error.status();
        }
    };
    session.set_safe_mode(safe);
    supervise(&mut session);
    load_config_or_report(&mut session, &mut io::stderr());
    session.finish_startup();
    match session.run_theme_command(&args) {
        Ok(output) => {
            let _ = io::stdout().lock().write_all(&output.stdout);
            let _ = io::stderr().lock().write_all(&output.stderr);
            output.status
        }
        Err(error) => {
            let _ = render_error(&error, None, &Theme::plain(), &mut io::stderr().lock());
            error.status()
        }
    }
}

fn run_stream(startup: StartupMode, safe: bool) -> i32 {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let stderr = io::stderr();
    let stdin_is_tty = stdin.is_terminal();
    let stderr_is_tty = stderr.is_terminal();
    let session_mode = startup.session_mode(stdin_is_tty, stderr_is_tty);
    let interactive = session_mode == SessionMode::InteractiveTty;
    let color = ColorPolicy::for_environment(
        interactive && stdout.is_terminal(),
        std::env::var_os("NO_COLOR").is_some(),
    );

    let mut session = match ShellSession::try_new_for(&startup, stdin_is_tty, stderr_is_tty) {
        Ok(session) => session,
        Err(error) => {
            let mut err = stderr.lock();
            let _ = render_error(&error, None, &Theme::plain(), &mut err);
            return error.status();
        }
    };
    session.set_safe_mode(safe);
    supervise(&mut session);
    load_config_or_report(&mut session, &mut io::stderr());
    if !interactive {
        if let Err(error) = sparsh_ui::attach_noninteractive_history(&mut session) {
            let _ = writeln!(stderr.lock(), "sparsh: cannot open history: {error}");
        }
        session.finish_startup();
    }

    let result = if interactive {
        run_interactive(&mut session, color)
    } else {
        run_noninteractive_loop(
            &mut session,
            stdin.lock(),
            &mut stdout.lock(),
            &mut stderr.lock(),
        )
    };
    match result {
        Ok(status) => status,
        Err(error) => {
            let _ = writeln!(stderr.lock(), "sparsh: {error}");
            1
        }
    }
}

fn result_status(result: &ShellResult) -> i32 {
    match result {
        ShellResult::Empty
        | ShellResult::Value(_)
        | ShellResult::Structured(_)
        | ShellResult::Help(_)
        | ShellResult::EditorMode(_)
        | ShellResult::ReloadConfig
        | ShellResult::ReloadConfigWith(_)
        | ShellResult::ExecRequest { .. }
        | ShellResult::SourceRequest(_)
        | ShellResult::ThemeRequest(_) => 0,
        ShellResult::Builtin(output) => output.status,
        ShellResult::Process(outcome) => outcome.exit_code,
        ShellResult::WithStatus { status, .. } => *status,
        ShellResult::BackgroundJob { .. } => 0,
        ShellResult::CommandStatus { status, .. } => *status,
        ShellResult::Exit(status) => *status,
        ShellResult::Sequence(outcomes) => match outcomes.last().map(|outcome| &outcome.result) {
            Some(Ok(result)) => result_status(result),
            Some(Err(error)) => error.status(),
            None => 0,
        },
    }
}

fn run() -> i32 {
    // sshd starts a login shell as `-sparsh` with no arguments.
    let login_name = std::env::args().next().is_some_and(|name| {
        std::path::Path::new(&name)
            .file_name()
            .is_some_and(|base| base.to_string_lossy().starts_with('-'))
    });
    let (safe, arguments) = split_safe_flag(std::env::args().skip(1).collect());
    match parse_args(arguments) {
        Ok(CliMode::Default) => {
            let startup = if io::stdin().is_terminal() && io::stderr().is_terminal() {
                if login_name {
                    StartupMode::Login
                } else {
                    StartupMode::Interactive
                }
            } else {
                StartupMode::Stdin
            };
            run_stream(startup, safe)
        }
        Ok(CliMode::Theme(args)) => run_theme_cli(args, safe),
        Ok(CliMode::DoctorTimings) => run_doctor_timings(safe),
        Ok(CliMode::EditBuffer(path)) => match edit_buffer_file(&path) {
            Ok(()) => 0,
            Err(error) => {
                eprintln!("sparsh editor: {error}");
                1
            }
        },
        Ok(CliMode::Startup(StartupMode::Command(input))) => {
            run_one_command(StartupMode::Command(input.clone()), input, safe)
        }
        Ok(CliMode::Startup(StartupMode::RemoteCommand(input))) => {
            run_one_command(StartupMode::RemoteCommand(input.clone()), input, safe)
        }
        Ok(CliMode::Startup(mode @ StartupMode::Login)) => run_stream(mode, safe),
        Ok(CliMode::Startup(mode @ StartupMode::Interactive)) => run_stream(mode, safe),
        Ok(CliMode::Startup(mode @ StartupMode::Stdin)) => run_stream(mode, safe),
        Ok(CliMode::Help) => {
            print!("{HELP}");
            0
        }
        Ok(CliMode::ConfigWorker { explicit }) => run_config_worker(explicit),
        Ok(CliMode::PromptWorker) => sparsh_core::prompt_worker::serve(),
        Ok(CliMode::CompletionWorker(path)) => sparsh_core::serve_completion_worker(&path),
        Ok(CliMode::CompletionSpecs(path)) => sparsh_core::serve_completion_specs(&path),
        Ok(CliMode::Version) => {
            println!("{}", version_string());
            0
        }
        Err(message) => {
            eprintln!("sparsh: {message}\n\n{HELP}");
            2
        }
    }
}

fn main() {
    std::process::exit(run());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_parser_accepts_hidden_sparsh_buffer_editor_mode() {
        let mode = parse_args([
            "--edit-buffer".to_string(),
            "/tmp/sparsh-buffer.spar".to_string(),
        ])
        .unwrap();

        assert!(matches!(
            mode,
            CliMode::EditBuffer(path) if path.as_path() == std::path::Path::new("/tmp/sparsh-buffer.spar")
        ));
    }

    #[test]
    fn cli_parser_distinguishes_login_remote_and_command_modes() {
        assert!(matches!(
            parse_args(Vec::<String>::new()).unwrap(),
            CliMode::Default
        ));
        assert!(matches!(
            parse_args(["--login".to_string()]).unwrap(),
            CliMode::Startup(StartupMode::Login)
        ));
        assert!(matches!(
            parse_args(["-c".to_string(), "true".to_string()]).unwrap(),
            CliMode::Startup(StartupMode::Command(command)) if command == "true"
        ));
        assert!(matches!(
            parse_args(["--remote-command".to_string(), "true".to_string()]).unwrap(),
            CliMode::Startup(StartupMode::RemoteCommand(command)) if command == "true"
        ));
    }

    #[test]
    fn version_matches_package() {
        assert_eq!(
            version_string(),
            format!("sparsh {}", env!("CARGO_PKG_VERSION"))
        );
    }

    #[test]
    fn cli_parser_accepts_doctor_timings() {
        assert!(matches!(
            parse_args(["doctor".to_string(), "--timings".to_string()]).unwrap(),
            CliMode::DoctorTimings
        ));
    }
}
