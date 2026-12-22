#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Dispatch<'a> {
    Empty,
    SparFragment(&'a str),
    SparValue(&'a str),
    Command(&'a str),
}

pub(crate) fn classify<'a>(input: &'a str, session: &spar::Session) -> Dispatch<'a> {
    let input = input.trim();
    if input.is_empty() {
        return Dispatch::Empty;
    }
    let pipeline_head = crate::function_pipeline::split_top_level_pipeline(input)
        .into_iter()
        .next()
        .unwrap_or(input)
        .trim();
    if legacy_pipe_position(input).is_some()
        || is_explicit_spar_construct(input)
        || is_explicit_call(input)
        || (pipeline_head != input
            && (pipeline_head == "_"
                || is_explicit_call(pipeline_head)
                || is_previous_value_access(pipeline_head)
                || is_existing_value_access(pipeline_head, session)
                || (is_identifier(pipeline_head) && session.value(pipeline_head).is_some())))
        || is_previous_value_access(input)
        || is_existing_value_access(input, session)
        || input.starts_with("(await")
    {
        return Dispatch::SparFragment(input);
    }
    if let Some((left, right)) = input.split_once('=') {
        let name = left.trim();
        if !right.starts_with('=') && is_identifier(name) && session.value(name).is_some() {
            return Dispatch::SparFragment(input);
        }
    }
    if is_identifier(input) && session.value(input).is_some() {
        return Dispatch::SparValue(input);
    }
    Dispatch::Command(input)
}

/// Location of the retired value-pipe spelling in shell-level source. Quoted
/// arguments and nested command substitutions are left to their own parser.
pub(crate) fn legacy_pipe_position(input: &str) -> Option<usize> {
    let bytes = input.as_bytes();
    let (mut single, mut double, mut escaped, mut depth) = (false, false, false, 0usize);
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
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b'|' if depth == 0 && bytes.get(index + 1) == Some(&b'>') => return Some(index),
            _ => {}
        }
    }
    None
}

/// Recognize only the entry to a structured builtin pipeline. The stage
/// expression itself is checked by Spar; command-shaped stages remain on the
/// native byte-pipe path.
pub(crate) fn split_structured_source(input: &str) -> Option<(&str, &str)> {
    let stages = crate::function_pipeline::split_top_level_pipeline(input);
    if stages.len() < 2 {
        return None;
    }
    let first = stages[0];
    let next = stages[1].trim();
    if !(is_explicit_call(next) || next == "to" || next.starts_with("to ")) {
        return None;
    }
    let tail = input.get(first.len() + 1..)?.trim();
    (!tail.is_empty()).then_some((first.trim(), tail))
}

/// `_.field`, `_[0]`, `_.method()`: member access on the previous result.
fn is_previous_value_access(input: &str) -> bool {
    input
        .strip_prefix('_')
        .is_some_and(|rest| rest.starts_with(['.', '[']))
}

fn is_existing_value_access(input: &str, session: &spar::Session) -> bool {
    let Some(index) = input.find(['.', '[']) else {
        return false;
    };
    let name = &input[..index];
    is_identifier(name) && session.value(name).is_some()
}

fn is_explicit_spar_construct(input: &str) -> bool {
    const KEYWORDS: &[&str] = &[
        "var",
        "const",
        "fn",
        "function",
        "functionGroup",
        "struct",
        "trait",
        "impl",
        "enum",
        "import",
        "dynamic",
        "async",
        "if",
        "for",
        "while",
        "loop",
        "__shell",
        "await",
    ];
    if KEYWORDS
        .iter()
        .any(|keyword| begins_with_word(input, keyword))
    {
        return true;
    }
    if let Some(rest) = input.strip_prefix("use ") {
        if begins_with_word(rest, "pkg") || begins_with_word(rest, "mod") {
            return true;
        }
    }
    // `exec { ... }` / `exec shell { ... }` is Spar; `exec printf ok` is the
    // process-replacing builtin and stays a command.
    if begins_with_word(input, "exec") {
        let rest = input["exec".len()..].trim_start();
        if rest.starts_with('{') || begins_with_word(rest, "__shell") {
            return true;
        }
    }
    if let Some(rest) = input.strip_prefix("private") {
        if rest.starts_with(char::is_whitespace) {
            let rest = rest.trim_start();
            if ["fn", "function", "functionGroup", "struct", "trait"]
                .iter()
                .any(|keyword| begins_with_word(rest, keyword))
                || rest.starts_with('[')
            {
                return true;
            }
        }
    }

    let Some(rest) = input.strip_prefix("export") else {
        return false;
    };
    if rest.is_empty() || !rest.starts_with(char::is_whitespace) {
        return false;
    }
    let rest = rest.trim_start();
    ["var", "const", "fn", "function", "struct", "trait", "enum"]
        .iter()
        .any(|keyword| begins_with_word(rest, keyword))
}

fn begins_with_word(input: &str, word: &str) -> bool {
    input == word
        || input
            .strip_prefix(word)
            .is_some_and(|rest| rest.starts_with(char::is_whitespace))
}

pub(crate) fn is_explicit_call(input: &str) -> bool {
    let input = input.strip_suffix(';').unwrap_or(input).trim_end();
    let Some(open) = input.find('(') else {
        return false;
    };
    if !input.ends_with(')') {
        return false;
    }
    let name = input[..open].trim();
    let name = name.split_once('<').map_or(name, |(base, _)| base);
    !name.is_empty()
        && name
            .split("::")
            .all(|part| part.split('.').all(is_identifier))
}

/// A real shell byte pipe feeding Spar's explicit decoder (`... | from FORMAT`).
/// Quoted `| from` text is ignored so ordinary command arguments cannot be
/// misclassified as mixed pipelines.
pub(crate) fn is_mixed_byte_pipeline(input: &str) -> bool {
    let input = input.trim();
    if begins_with_word(input, "__shell") {
        return false;
    }

    let bytes = input.as_bytes();
    let mut quote = None::<u8>;
    let mut escaped = false;
    let mut index = 0usize;

    while index < bytes.len() {
        let byte = bytes[index];
        if escaped {
            escaped = false;
            index += 1;
            continue;
        }

        if let Some(active_quote) = quote {
            if active_quote == b'"' && byte == b'\\' {
                escaped = true;
            } else if byte == active_quote {
                quote = None;
            }
            index += 1;
            continue;
        }

        match byte {
            b'\'' | b'"' => {
                quote = Some(byte);
                index += 1;
            }
            b'\\' => {
                escaped = true;
                index += 1;
            }
            b'|' => {
                let previous_is_pipe = index > 0 && bytes[index - 1] == b'|';
                let next = bytes.get(index + 1).copied();
                if previous_is_pipe || matches!(next, Some(b'|' | b'>')) {
                    index += 1;
                    continue;
                }

                let mut cursor = index + 1;
                while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
                    cursor += 1;
                }
                let from_end = cursor.saturating_add(4);
                if bytes.get(cursor..from_end) == Some(&b"from"[..])
                    && bytes.get(from_end).is_none_or(u8::is_ascii_whitespace)
                {
                    return true;
                }
                index += 1;
            }
            _ => index += 1,
        }
    }

    false
}

pub(crate) fn is_bare_identifier(value: &str) -> bool {
    is_identifier(value)
}

fn is_identifier(value: &str) -> bool {
    let mut characters = value.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    (first == '_' || first.is_alphabetic())
        && characters.all(|character| character == '_' || character.is_alphanumeric())
}

#[cfg(test)]
mod tests {
    use super::{classify, Dispatch};

    #[test]
    fn known_bare_variable_is_a_value_but_unknown_bare_word_is_a_command() {
        let mut session = spar::Engine::default().session();
        session.eval("var project: string = \"spar\";").unwrap();

        assert_eq!(
            classify("project", &session),
            Dispatch::SparValue("project")
        );
        assert_eq!(classify("build", &session), Dispatch::Command("build"));
    }

    #[test]
    fn declarations_and_explicit_calls_are_spar() {
        let session = spar::Engine::default().session();

        for input in [
            "var project: string = \"spar\";",
            "function build() -> int { return 0; };",
            "fn build() -> int { return 0; };",
            "private fn hidden() -> int { return 0; };",
            "export fn public() -> int { return 0; };",
            "private function hidden() -> int { return 0; };",
            "functionGroup Rust {}",
            "struct Human { name: string = \"OCC\"; };",
            "export struct Human { name: string = \"OCC\"; };",
            "impl Human { fn greet(self) -> string { return self.name; }; };",
            "person.greet()",
            "response.json<Record>()",
            "trait Describable { fn describe(self) -> string; };",
            "export trait Describable { fn describe(self) -> string; };",
            "private trait Describable { fn describe(self) -> string; };",
            "fn identity<T>(value: T) -> T { return value; };",
            "enum Mode { Fast, Slow };",
            "use mod tools::{ answer };",
            "use pkg std::path::join;",
            "export var public: int = 1;",
            "const LIMIT: int = 4 % 3;",
            "export const LIMIT: int = 4;",
            "while count < 3 { count = count + 1; }",
            "loop { break; }",
            "build()",
            "Rust::build();",
            "__shell { echo hello; }",
            "exec { printf hello; }",
            "await get(url: \"http://localhost\")",
            "(await get(url: \"http://localhost\")).json()",
            "_.status",
            "_[0]",
        ] {
            assert_eq!(classify(input, &session), Dispatch::SparFragment(input));
        }
    }

    #[test]
    fn byte_pipe_into_from_is_a_mixed_shell_pipeline() {
        assert!(super::is_mixed_byte_pipeline("printf x | from jsonl"));
        assert!(super::is_mixed_byte_pipeline(
            "printf x | from jsonl | take(1) | to jsonl"
        ));
        assert!(!super::is_mixed_byte_pipeline("users | take(2)"));
        assert!(!super::is_mixed_byte_pipeline("printf x | cat"));
        assert!(!super::is_mixed_byte_pipeline("printf '%s\n' '| from csv'"));
        assert!(!super::is_mixed_byte_pipeline("printf \"| from csv\""));
        assert!(!super::is_mixed_byte_pipeline("printf x || from csv"));
        assert!(super::is_mixed_byte_pipeline("printf 'a|b' | from csv"));
        assert!(super::is_mixed_byte_pipeline(
            "shellcheck report.txt | from lines"
        ));
        assert!(!super::is_mixed_byte_pipeline(
            "__shell { printf x | from jsonl | to jsonl; }"
        ));
    }

    #[test]
    fn structured_value_pipelines_are_dispatched_to_spar() {
        let mut session = spar::Engine::default().session();
        session.eval("var users: [int] = [1, 2];").unwrap();

        assert_eq!(
            classify("users | take(2)", &session),
            Dispatch::SparFragment("users | take(2)")
        );
        assert_eq!(
            classify("_ | inspect()", &session),
            Dispatch::SparFragment("_ | inspect()")
        );
    }

    #[test]
    fn assignment_is_spar_only_when_the_left_identifier_already_exists() {
        let mut session = spar::Engine::default().session();
        session.eval("var mut count: int = 0;").unwrap();

        assert_eq!(
            classify("count = count + 1;", &session),
            Dispatch::SparFragment("count = count + 1;")
        );
        assert_eq!(
            classify("MISSING=value", &session),
            Dispatch::Command("MISSING=value")
        );
        assert_eq!(
            classify("count == 1", &session),
            Dispatch::Command("count == 1")
        );
    }

    #[test]
    fn ordinary_command_lines_remain_commands() {
        let session = spar::Engine::default().session();

        assert_eq!(
            classify("git status", &session),
            Dispatch::Command("git status")
        );
        assert_eq!(
            classify(" echo project ", &session),
            Dispatch::Command("echo project")
        );
        assert_eq!(classify("   ", &session), Dispatch::Empty);
        assert_eq!(classify("type ls", &session), Dispatch::Command("type ls"));
        assert_eq!(
            classify("ls | cat", &session),
            Dispatch::Command("ls | cat")
        );
        assert_eq!(
            classify("echo '|>'", &session),
            Dispatch::Command("echo '|>'")
        );
    }

    #[test]
    fn structured_builtin_entry_is_distinct_from_byte_pipes() {
        assert_eq!(
            super::split_structured_source(
                "ls -l | where(predicate: fn(r) => r.size > 0) | to json"
            ),
            Some(("ls -l", "where(predicate: fn(r) => r.size > 0) | to json"))
        );
        assert_eq!(
            super::split_structured_source("pwd | to json"),
            Some(("pwd", "to json"))
        );
        assert_eq!(super::split_structured_source("ls | cat"), None);
        assert_eq!(super::split_structured_source("ls | from json"), None);
        assert_eq!(super::split_structured_source("echo 'a | b' | cat"), None);
        assert_eq!(super::legacy_pipe_position("ls |> to json"), Some(3));
        assert_eq!(super::legacy_pipe_position("echo '|>'"), None);
    }
}

/// Splits a command line at its top-level `;`, `&&` and `||` into segments, each tagged with how it
/// is joined to the one before it. Quotes, escapes, `$(..)`, `${..}` and `(..)` hide operators.
/// A line that uses anything this scanner does not model (backticks, here-documents, `|>`,
/// unbalanced quoting) is returned as `None`, and the caller runs it as one plan.
pub(crate) fn split_command_list(text: &str) -> Option<Vec<(spar_command::Join, String)>> {
    use spar_command::Join;
    let bytes = text.as_bytes();
    let mut segments: Vec<(Join, String)> = Vec::new();
    let (mut single, mut double, mut depth) = (false, false, 0usize);
    let mut join = Join::Always;
    let mut start = 0usize;
    let mut index = 0usize;
    let push = |segments: &mut Vec<(Join, String)>, join: Join, from: usize, to: usize| -> bool {
        let piece = text[from..to].trim();
        if piece.is_empty() {
            return false;
        }
        segments.push((join, piece.to_string()));
        true
    };
    while index < bytes.len() {
        let byte = bytes[index];
        if single {
            single = byte != b'\'';
            index += 1;
            continue;
        }
        match byte {
            b'\\' => index += 1,
            b'\'' if !double => single = true,
            b'"' => double = !double,
            b'`' => return None,
            b'<' if !double && bytes.get(index + 1) == Some(&b'<') => return None,
            b'|' if !double && depth == 0 && bytes.get(index + 1) == Some(&b'>') => return None,
            b'(' if !double || (index > 0 && bytes[index - 1] == b'$') => depth += 1,
            b')' if !double || depth > 0 => depth = depth.checked_sub(1)?,
            b'{' if index > 0 && bytes[index - 1] == b'$' => depth += 1,
            b'}' if depth > 0 && !double => depth -= 1,
            b';' | b'&' | b'|' if !double && depth == 0 => {
                let doubled = bytes.get(index + 1) == Some(&byte);
                let next = match (byte, doubled) {
                    (b';', false) => Some(Join::Always),
                    (b'&', true) => Some(Join::OnSuccess),
                    (b'|', true) => Some(Join::OnFailure),
                    (b';', true) => return None,
                    _ => None,
                };
                if let Some(next) = next {
                    // `>&`, `&>` and a lone `|` or `&` belong to the segment (redirection, pipe, background).
                    if !push(&mut segments, join, start, index)
                        && !(segments.is_empty() && byte == b';')
                    {
                        return None;
                    }
                    join = next;
                    index += usize::from(doubled);
                    start = index + 1;
                }
            }
            _ => {}
        }
        index += 1;
    }
    if single || double || depth != 0 {
        return None;
    }
    if !push(&mut segments, join, start, bytes.len()) && join != Join::Always {
        return None;
    }
    (segments.len() > 1).then_some(segments)
}

#[cfg(test)]
mod list_tests {
    use super::split_command_list;
    use spar_command::Join;

    fn split(text: &str) -> Option<Vec<(Join, String)>> {
        split_command_list(text)
    }

    #[test]
    fn splits_at_top_level_operators_only() {
        let parts = split("export A=1; echo $A && ls | wc -l || echo no").unwrap();
        let texts: Vec<&str> = parts.iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(texts, ["export A=1", "echo $A", "ls | wc -l", "echo no"]);
        assert_eq!(parts[0].0, Join::Always);
        assert_eq!(parts[1].0, Join::Always);
        assert_eq!(parts[2].0, Join::OnSuccess);
        assert_eq!(parts[3].0, Join::OnFailure);
    }

    #[test]
    fn quotes_escapes_and_substitutions_hide_operators() {
        assert!(
            split("echo 'a; b' \"c && d\" e\\; f").is_none(),
            "every operator is hidden"
        );
        assert!(split("echo 'a; b' \"c && d\"; echo $?").is_some_and(|p| p.len() == 2));
        assert!(
            split("echo $(a; b) ${x} done").is_none(),
            "no operator at top level"
        );
        assert!(split("echo $(a; b); echo $?")
            .is_some_and(|p| p.len() == 2 && p[0].1 == "echo $(a; b)"));
        assert!(split("echo \"$(a && b)\"; echo $?").is_some_and(|p| p.len() == 2));
    }

    #[test]
    fn redirections_background_and_pipes_stay_inside_a_segment() {
        let parts = split("cmd 2>&1 | tee x &> y; echo $?").unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].1, "cmd 2>&1 | tee x &> y");
        let parts = split("sleep 1 & echo $!").is_none();
        assert!(parts);
    }

    #[test]
    fn unsupported_shapes_fall_back_to_one_plan() {
        assert!(split("echo `a`; b").is_none());
        assert!(split("cat <<EOF; echo $?").is_none());
        assert!(split("ls |> take(count: 1); echo $?").is_none());
        assert!(split("echo 'unterminated; echo $?").is_none());
        assert!(split("a;; b").is_none());
        assert!(split("echo $?").is_none(), "a single segment is not a list");
    }

    #[test]
    fn a_trailing_semicolon_is_not_an_empty_segment() {
        assert_eq!(split("false; echo $?;").unwrap().len(), 2);
        assert!(split("; echo $?").is_some_and(|p| p.len() == 1) || split("; echo $?").is_none());
    }
}
