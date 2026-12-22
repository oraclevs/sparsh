use std::ffi::OsString;
use std::path::Path;

use spar_command::{CommandPlan, Join, PipelinePlan, ShellPlan, Step};

pub(crate) const CAPTURED_OUTPUT_PROGRAM: &str = "\0sparsh-captured-output";
pub(crate) const MAX_PIPELINE_BUFFER_BYTES: usize = 8 * 1024 * 1024;

pub(crate) fn check_pipeline_buffer(len: usize) -> Result<(), ShellError> {
    if len > MAX_PIPELINE_BUFFER_BYTES {
        return Err(ShellError::Process {
            message:
                "pipeline handoff exceeded 8 MiB; use a byte-only pipe or reduce the value stream"
                    .into(),
            status: 2,
        });
    }
    Ok(())
}

#[derive(Debug)]
pub(crate) struct FunctionOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub status: i32,
    pub prepend: bool,
}

pub(crate) fn shell_result_output(
    value: spar::InteractiveEvalResult,
) -> Result<FunctionOutput, ShellError> {
    let spar::InteractiveEvalResult::Value(spar::ConfigValue::Result(result)) = value else {
        return Err(ShellError::Process {
            message: "ShellResult function did not return ok or err".into(),
            status: 2,
        });
    };
    match result {
        Ok(value) => {
            let value = *value;
            let stdout =
                match value {
                    spar::ConfigValue::Str(text) => line_bytes(text),
                    _ => return Err(ShellError::Process {
                        message:
                            "structured ShellResult output needs `to FORMAT` before a byte stage"
                                .into(),
                        status: 2,
                    }),
                };
            check_pipeline_buffer(stdout.len())?;
            Ok(FunctionOutput {
                stdout,
                stderr: Vec::new(),
                status: 0,
                prepend: false,
            })
        }
        Err(error) => Ok(FunctionOutput {
            stdout: Vec::new(),
            stderr: line_bytes(spar::Value::from_config(*error).render_display()),
            status: 1,
            prepend: false,
        }),
    }
}

pub(crate) fn shell_result_runtime_output(
    value: spar::Value,
) -> Result<FunctionOutput, ShellError> {
    let spar::Value::Result(result) = value else {
        return Err(ShellError::Process {
            message: "ShellResult function did not return ok or err".into(),
            status: 2,
        });
    };
    match result {
        Ok(value) if value.quiet => Ok(FunctionOutput {
            stdout: Vec::new(),
            stderr: Vec::new(),
            status: 0,
            prepend: false,
        }),
        Ok(value) => {
            let stdout = match *value.value {
                spar::Value::String(text) => line_bytes(text),
                other => {
                    let bytes = spar::StructuredFormatRegistry::builtin()
                        .encode_values("json", &[other])
                        .map_err(|error| ShellError::Process {
                            message: format!("cannot encode ShellResult value: {error}"),
                            status: 2,
                        })?;
                    line_bytes(
                        String::from_utf8(bytes).map_err(|error| ShellError::Process {
                            message: error.to_string(),
                            status: 2,
                        })?,
                    )
                }
            };
            Ok(FunctionOutput {
                stdout,
                stderr: Vec::new(),
                status: 0,
                prepend: false,
            })
        }
        Err(error) => Ok(FunctionOutput {
            stdout: Vec::new(),
            stderr: line_bytes(error.value.render_display()),
            status: error.exit_code,
            prepend: false,
        }),
    }
}

fn line_bytes(mut value: String) -> Vec<u8> {
    if !value.ends_with('\n') {
        value.push('\n');
    }
    value.into_bytes()
}

fn encode_pipeline_value(format: &str, value: &spar::Value) -> Result<Vec<u8>, ShellError> {
    match value {
        spar::Value::String(text) => check_pipeline_buffer(text.len())?,
        spar::Value::Bytes(bytes) => check_pipeline_buffer(bytes.len())?,
        _ => {}
    }
    // shortcut: document codecs return one Vec; use a writer when the registry exposes one.
    let bytes = spar::StructuredFormatRegistry::builtin()
        .encode_values(format, std::slice::from_ref(value))
        .map_err(|error| ShellError::Process {
            message: format!("cannot encode {format}: {error}"),
            status: 2,
        })?;
    check_pipeline_buffer(bytes.len())?;
    Ok(bytes)
}

pub(crate) const DECODER_PROGRAM: &str = "\0sparsh-decoder";

#[derive(Debug)]
pub(crate) struct ComposedFunctionPipeline {
    pub plan: ShellPlan,
    pub captured_outputs: Vec<FunctionOutput>,
}

/// An already evaluated structured source needs an explicit encoder before
/// it can feed byte-oriented commands or a file redirection.
pub(crate) fn compose_encoded_value_pipeline(
    value: &spar::Value,
    stages: &str,
    spar: &spar::Session,
    cwd: &Path,
    environment: &[(OsString, OsString)],
    last_status: i32,
) -> Result<Option<ComposedFunctionPipeline>, ShellError> {
    let stages = split_top_level_pipeline(stages);
    let Some(first) = stages.first() else {
        return Ok(None);
    };
    if !is_encoder_stage(first.trim()) {
        return Ok(None);
    }
    let (format, encoder) =
        parse_encoder_command(first.trim(), spar, cwd, environment, last_status)?;
    let mut commands = vec![encoder];
    if stages.len() == 1
        && commands[0].stdout.is_none()
        && commands[0].stderr.is_none()
        && commands[0].redirections.is_empty()
    {
        return Ok(None);
    }
    let bytes = encode_pipeline_value(&format, value)?;
    commands[0].program = CAPTURED_OUTPUT_PROGRAM.into();
    commands[0].args.clear();
    for (index, stage) in stages.iter().enumerate().skip(1) {
        if let Some(format) = stage.trim().strip_prefix("from ") {
            let format = format.trim();
            if format.is_empty() || format.contains(char::is_whitespace) {
                return Err(ShellError::Process {
                    message: "from expects one format name".into(),
                    status: 2,
                });
            }
            if index + 1 != stages.len() {
                return Err(ShellError::Process {
                    message: "from FORMAT must end a process pipeline; use `to FORMAT` before another byte command".into(),
                    status: 2,
                });
            }
            commands.push(virtual_command(DECODER_PROGRAM, vec![format.to_string()]));
            continue;
        }
        let plan = spar
            .eval_shell_plan_with_context(stage.trim(), cwd, environment, Some(last_status))
            .map_err(|errors| ShellError::from_spar(errors, stage.trim()))?;
        commands.extend(flatten_single_pipeline(plan)?);
    }
    Ok(Some(ComposedFunctionPipeline {
        plan: ShellPlan {
            steps: vec![(Join::Always, Step::Pipeline(PipelinePlan { commands }))],
        },
        captured_outputs: vec![FunctionOutput {
            stdout: bytes,
            stderr: Vec::new(),
            status: 0,
            prepend: false,
        }],
    }))
}

use crate::dispatch::is_explicit_call;
use crate::session::ShellError;

/// `f(args) &` or `f(args) & disown`: the call text and whether to disown.
pub(crate) fn split_background_call(input: &str) -> Option<(&str, bool)> {
    let input = input.trim();
    let input = input.strip_suffix(';').unwrap_or(input).trim_end();
    let (head, disown) = match input.strip_suffix("disown") {
        Some(rest) if rest.trim_end().ends_with('&') => (rest.trim_end(), true),
        _ => (input, false),
    };
    let call = head.strip_suffix('&')?.trim_end();
    if call.ends_with('&') || !is_explicit_call(call) || split_top_level_pipeline(call).len() > 1 {
        return None;
    }
    Some((call, disown))
}

pub(crate) fn mark_background(plan: &mut ShellPlan) {
    match plan.steps.last_mut() {
        Some((_, Step::Command(command))) => command.background = true,
        Some((_, Step::Pipeline(pipeline))) => {
            if let Some(last) = pipeline.commands.last_mut() {
                last.background = true;
            }
        }
        None => {}
    }
}

pub(crate) fn compose_function_pipeline(
    source: &str,
    spar: &spar::Session,
    previous_value: Option<&spar::Value>,
    cwd: &Path,
    environment: &[(OsString, OsString)],
    last_status: i32,
) -> Result<Option<ComposedFunctionPipeline>, ShellError> {
    let stages = split_top_level_pipeline(source);
    if stages.len() < 2
        || !stages
            .iter()
            .any(|stage| is_explicit_call(strip_await(stage.trim())))
    {
        return Ok(None);
    }

    // A complete Spar value pipe binds each stage's first parameter. Keep
    // shell-returning calls on the process-pipeline path below.
    let has_shell_call = stages.iter().any(|stage| {
        let call = strip_await(stage.trim());
        if !is_explicit_call(call) {
            return false;
        }
        let name = call.split_once('(').map_or(call, |(name, _)| name).trim();
        matches!(
            spar.function_return_type(name),
            Some(spar::ast::SparType::Shell)
        ) || matches!(spar.function_return_type(name),
                Some(spar::ast::SparType::Applied { name, arguments })
                    if name == "ShellResult" && arguments.len() == 2)
    });
    if !has_shell_call
        && (spar
            .check_interactive_fragment(source, previous_value)
            .is_ok()
            || stages
                .iter()
                .all(|stage| is_explicit_call(strip_await(stage.trim()))))
    {
        return Ok(None);
    }

    let mut commands = Vec::new();
    let mut captured_outputs = Vec::new();
    let mut pending_data = None::<spar::Value>;
    for (index, stage) in stages.iter().enumerate() {
        let stage = stage.trim();
        if is_explicit_call(strip_await(stage)) {
            let call = strip_await(stage);
            let name = call.split_once('(').map_or(call, |(name, _)| name).trim();
            let returns_data = !matches!(
                spar.function_return_type(name),
                None | Some(spar::ast::SparType::Shell)
            ) && !matches!(spar.function_return_type(name),
                Some(spar::ast::SparType::Applied { name, arguments }) if name == "ShellResult" && arguments.len() == 2);
            if returns_data {
                if index != 0 {
                    return Err(pipeline_type_mismatch(
                        index + 1,
                        "ByteStream",
                        "structured value",
                        "insert `from FORMAT` after the byte-producing stage",
                    ));
                }
                if !stages
                    .get(index + 1)
                    .is_some_and(|next| is_encoder_stage(next))
                {
                    return Err(pipeline_type_mismatch(
                        index + 2,
                        "structured value",
                        "ByteStream",
                        "insert `to FORMAT` before the external command",
                    ));
                }
                let (value, _) = spar
                    .eval_call_runtime_with_context(stage, cwd, environment)
                    .map_err(|errors| ShellError::from_spar(errors, stage))?;
                pending_data = Some(value);
                continue;
            }
            let stage = call;
            let shell_result = matches!(spar.function_return_type(name),
                Some(spar::ast::SparType::Applied { name, arguments }) if name == "ShellResult" && arguments.len() == 2);
            if shell_result {
                let value = spar
                    .eval_transient_with_context(stage, cwd, environment)
                    .map_err(|errors| ShellError::from_spar(errors, stage))?;
                if let spar::InteractiveEvalResult::Value(spar::ConfigValue::Result(Ok(data))) =
                    &value
                {
                    if !matches!(data.as_ref(), spar::ConfigValue::Str(_)) {
                        if !stages
                            .get(index + 1)
                            .is_some_and(|next| is_encoder_stage(next.trim()))
                        {
                            return Err(pipeline_type_mismatch(
                                index + 2,
                                "structured value",
                                "ByteStream",
                                "insert `to FORMAT` before the byte stage",
                            ));
                        }
                        pending_data = Some(spar::Value::from_config(data.as_ref().clone()));
                        continue;
                    }
                }
                captured_outputs.push(shell_result_output(value)?);
                commands.push(virtual_command(CAPTURED_OUTPUT_PROGRAM, Vec::new()));
                continue;
            }
            let (value, captured) = spar
                .eval_transient_capture_stdout_with_context(stage, cwd, environment)
                .map_err(|errors| ShellError::from_spar(errors, stage))?;
            let spar::InteractiveEvalResult::Value(spar::ConfigValue::Shell(plan)) = value else {
                return Err(ShellError::Process {
                    message: "pipeline stage must evaluate to shell".into(),
                    status: 2,
                });
            };
            commands.extend(flatten_single_pipeline(plan)?);
            if !captured.is_empty() {
                check_pipeline_buffer(captured.len())?;
                captured_outputs.push(FunctionOutput {
                    stdout: captured,
                    stderr: Vec::new(),
                    status: 0,
                    prepend: true,
                });
                commands.push(virtual_command(CAPTURED_OUTPUT_PROGRAM, Vec::new()));
            }
        } else if is_encoder_stage(stage) {
            let Some(value) = pending_data.take() else {
                return Err(pipeline_type_mismatch(index + 1, "ByteStream", "structured value", "`to FORMAT` needs a structured value; use `from FORMAT` after byte output first"));
            };
            let (format, mut encoder) =
                parse_encoder_command(stage, spar, cwd, environment, last_status)?;
            let value = unwrap_data_value(value)?;
            let bytes = encode_pipeline_value(&format, &value)?;
            captured_outputs.push(FunctionOutput {
                stdout: bytes,
                stderr: Vec::new(),
                status: 0,
                prepend: false,
            });
            encoder.program = CAPTURED_OUTPUT_PROGRAM.into();
            encoder.args.clear();
            commands.push(encoder);
        } else if let Some(format) = stage.strip_prefix("from ") {
            let format = format.trim();
            if format.is_empty() || format.contains(char::is_whitespace) {
                return Err(ShellError::Process {
                    message: "from expects one format name".into(),
                    status: 2,
                });
            }
            commands.push(virtual_command(DECODER_PROGRAM, vec![format.to_string()]));
        } else {
            let plan = spar
                .eval_shell_plan_with_context(stage, cwd, environment, Some(last_status))
                .map_err(|errors| ShellError::from_spar(errors, stage))?;
            commands.extend(flatten_single_pipeline(plan)?);
        }
    }
    if let Some(last) = commands.last_mut() {
        last.background = false;
    }
    Ok(Some(ComposedFunctionPipeline {
        plan: ShellPlan {
            steps: vec![(Join::Always, Step::Pipeline(PipelinePlan { commands }))],
        },
        captured_outputs,
    }))
}

fn is_encoder_stage(stage: &str) -> bool {
    stage.split_whitespace().next() == Some("to")
}

fn parse_encoder_command(
    stage: &str,
    spar: &spar::Session,
    cwd: &Path,
    environment: &[(OsString, OsString)],
    last_status: i32,
) -> Result<(String, CommandPlan), ShellError> {
    let plan = spar
        .eval_shell_plan_with_context(stage, cwd, environment, Some(last_status))
        .map_err(|errors| ShellError::from_spar(errors, stage))?;
    let mut commands = flatten_single_pipeline(plan)?;
    if commands.len() != 1 || commands[0].program != "to" || commands[0].args.len() != 1 {
        return Err(ShellError::Process {
            message: "to expects exactly one format name before redirections".into(),
            status: 2,
        });
    }
    let encoder = commands.pop().unwrap();
    if encoder.stdin.is_some() {
        return Err(ShellError::Process {
            message: "to FORMAT does not accept input redirection; it encodes the preceding value"
                .into(),
            status: 2,
        });
    }
    Ok((encoder.args[0].clone(), encoder))
}

fn pipeline_type_mismatch(
    stage: usize,
    actual: &str,
    expected: &str,
    guidance: &str,
) -> ShellError {
    ShellError::Process {
        message: format!(
            "pipeline type mismatch at stage {stage}: previous stage produces {actual}; this stage requires {expected}; {guidance}"
        ),
        status: 2,
    }
}

fn strip_await(stage: &str) -> &str {
    stage.strip_prefix("await ").map_or(stage, str::trim_start)
}

/// Extract the data payload without choosing a serialization format.
fn unwrap_data_value(value: spar::Value) -> Result<spar::Value, ShellError> {
    let value = match value {
        spar::Value::Result(Ok(ok)) => *ok.value,
        spar::Value::Result(Err(error)) => {
            return Err(ShellError::Process {
                message: error.value.render_display(),
                status: error.exit_code,
            })
        }
        other => other,
    };
    Ok(value)
}

fn virtual_command(program: &str, args: Vec<String>) -> CommandPlan {
    CommandPlan {
        program: program.to_string(),
        args,
        env: Vec::new(),
        cwd: None,
        stdin: None,
        stdout: None,
        stderr: None,
        redirections: Vec::new(),
        background: false,
        glob_args: Vec::new(),
    }
}

fn flatten_single_pipeline(plan: ShellPlan) -> Result<Vec<spar_command::CommandPlan>, ShellError> {
    if plan.steps.len() != 1 {
        return Err(ShellError::Process {
            message: "pipeline function stage must contain exactly one command or pipeline (no &&, ||, or sequential steps)".into(),
            status: 2,
        });
    }
    let (join, step) = plan.steps.into_iter().next().unwrap();
    if join != Join::Always {
        return Err(ShellError::Process {
            message: "conditional shell plans cannot be embedded as a pipeline stage".into(),
            status: 2,
        });
    }
    let commands = match step {
        Step::Command(command) => vec![command],
        Step::Pipeline(pipeline) => pipeline.commands,
    };
    if commands.iter().any(|command| command.background) {
        return Err(ShellError::Process {
            message: "background shell plans cannot be embedded as a pipeline stage".into(),
            status: 2,
        });
    }
    Ok(commands)
}

pub(crate) fn split_top_level_pipeline(source: &str) -> Vec<&str> {
    let bytes = source.as_bytes();
    let mut result = Vec::new();
    let mut start = 0usize;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    let mut single = false;
    let mut double = false;
    let mut escaped = false;

    for (index, byte) in bytes.iter().copied().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        if byte == b'\\' && !single {
            escaped = true;
            continue;
        }
        if byte == b'\'' && !double {
            single = !single;
            continue;
        }
        if byte == b'"' && !single {
            double = !double;
            continue;
        }
        if single || double {
            continue;
        }
        match byte {
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'{' => brace += 1,
            b'}' => brace = brace.saturating_sub(1),
            b'|' if paren == 0 && bracket == 0 && brace == 0 => {
                let previous_pipe = index > 0 && bytes[index - 1] == b'|';
                let next_pipe = bytes.get(index + 1) == Some(&b'|');
                // Retired `|>` remains intact here for the migration diagnostic.
                let spar_pipe = bytes.get(index + 1) == Some(&b'>');
                if !previous_pipe && !next_pipe && !spar_pipe {
                    result.push(&source[start..index]);
                    start = index + 1;
                }
            }
            _ => {}
        }
    }
    result.push(&source[start..]);
    result
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::Path;

    use spar_command::Step;

    use super::{
        compose_function_pipeline, encode_pipeline_value, split_top_level_pipeline,
        MAX_PIPELINE_BUFFER_BYTES,
    };

    #[test]
    fn retired_value_pipeline_spelling_is_not_treated_as_a_byte_pipe() {
        assert_eq!(
            split_top_level_pipeline("f(a: 1) |> select(fields: [\"x\"]) | grep y"),
            ["f(a: 1) |> select(fields: [\"x\"]) ", " grep y"]
        );
    }

    #[test]
    fn splits_only_top_level_single_pipes() {
        assert_eq!(
            split_top_level_pipeline("emit(name: \"a|b\") | grep a || echo no"),
            ["emit(name: \"a|b\") ", " grep a || echo no"]
        );
    }

    #[test]
    fn named_argument_shell_function_can_be_a_pipeline_stage() {
        let engine = spar::Engine::default();
        let mut session = engine.session();
        session
            .eval(
                r#"function emit(value: string) -> __shell {
                    return __shell { printf "%s\n" ${value}; };
                };"#,
            )
            .unwrap();
        let environment: Vec<(OsString, OsString)> = Vec::new();

        let plan = compose_function_pipeline(
            r#"emit(value: "alpha") | grep alpha"#,
            &session,
            None,
            Path::new("/"),
            &environment,
            0,
        )
        .unwrap()
        .expect("explicit Spar call should trigger mixed-pipeline composition");

        let [(join, Step::Pipeline(pipeline))] = plan.plan.steps.as_slice() else {
            panic!("expected one composed pipeline");
        };
        assert_eq!(*join, spar_command::Join::Always);
        assert_eq!(pipeline.commands.len(), 2);
        assert_eq!(pipeline.commands[0].program, "printf");
        assert_eq!(pipeline.commands[1].program, "grep");
    }

    #[test]
    fn data_function_requires_an_explicit_encoder_before_a_byte_stage() {
        let engine = spar::Engine::default();
        let mut session = engine.session();
        session
            .eval(r#"function value(name: string) -> string { return name; };"#)
            .unwrap();
        let environment: Vec<(OsString, OsString)> = Vec::new();

        let error = compose_function_pipeline(
            r#"value(name: "alpha") | grep alpha"#,
            &session,
            None,
            Path::new("/"),
            &environment,
            0,
        )
        .unwrap_err();
        assert!(error.to_string().contains("pipeline type mismatch"));
        assert!(error.to_string().contains("to FORMAT"));

        let composed = compose_function_pipeline(
            r#"value(name: "alpha") | to json | grep alpha"#,
            &session,
            None,
            Path::new("/"),
            &environment,
            0,
        )
        .unwrap()
        .unwrap();
        assert_eq!(composed.captured_outputs[0].stdout, b"\"alpha\"\n");
    }

    #[test]
    fn value_to_byte_handoff_rejects_an_oversized_value() {
        let value = spar::Value::String("x".repeat(MAX_PIPELINE_BUFFER_BYTES + 1));
        let error = encode_pipeline_value("json", &value).unwrap_err();
        assert_eq!(error.status(), 2);
        assert!(error
            .to_string()
            .contains("pipeline handoff exceeded 8 MiB"));
    }

    #[test]
    fn joined_shell_plan_is_rejected_as_a_single_pipeline_stage() {
        let engine = spar::Engine::default();
        let mut session = engine.session();
        session
            .eval(
                r#"function emit() -> __shell {
                    return __shell { printf one; printf two; };
                };"#,
            )
            .unwrap();
        let environment: Vec<(OsString, OsString)> = Vec::new();

        let error = compose_function_pipeline(
            "emit() | cat",
            &session,
            None,
            Path::new("/"),
            &environment,
            0,
        )
        .unwrap_err();

        assert_eq!(error.status(), 2);
        assert!(error
            .to_string()
            .contains("must contain exactly one command or pipeline"));
    }

    #[test]
    fn valid_value_pipes_keep_their_piped_source() {
        let mut session = spar::Engine::default().session();
        session
            .eval(
                "use pkg std::data::{ collectTable, take }; \
                 struct User { name: string = \"\"; age: int = 0; }; \
                 var people: [User] = [User(name: \"Obi\", age: 24), User(name: \"Ada\", age: 31)];",
            )
            .unwrap();
        let environment = Vec::new();
        assert!(compose_function_pipeline(
            "people | collectTable() | take(count: 1)",
            &session,
            None,
            Path::new("/"),
            &environment,
            0,
        )
        .unwrap()
        .is_none());

        let previous = spar::Value::from_config(session.value("people").unwrap().clone());
        assert!(compose_function_pipeline(
            "_ | take(count: 1)",
            &session,
            Some(&previous),
            Path::new("/"),
            &environment,
            0,
        )
        .unwrap()
        .is_none());
    }
}
