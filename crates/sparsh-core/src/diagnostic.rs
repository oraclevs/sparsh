//! One typed error for commands that report problems themselves (`config`,
//! `abbr`, `prompt`, `completions`). It is data: no color, no layout. The UI
//! draws it, scripts can read it as a record, and the exit status travels with it.
use std::ops::Range;

use spar::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    /// Stable dotted identifier, for example `config.rollback`.
    pub code: String,
    pub message: String,
    /// The command line that failed, when known; `span` indexes into it.
    pub command: Option<String>,
    /// Where or why, one line (a path, a generation, a profile name).
    pub context: Option<String>,
    /// What to try next.
    pub suggestion: Option<String>,
    pub span: Option<Range<usize>>,
    /// The underlying error text, kept apart from the message.
    pub cause: Option<String>,
    pub status: i32,
}

impl Diagnostic {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            command: None,
            context: None,
            suggestion: None,
            span: None,
            cause: None,
            status: 1,
        }
    }

    pub fn command(mut self, command: impl Into<String>) -> Self {
        self.command = Some(command.into());
        self
    }

    pub fn context(mut self, context: impl Into<String>) -> Self {
        self.context = Some(context.into());
        self
    }

    pub fn suggest(mut self, suggestion: impl Into<String>) -> Self {
        self.suggestion = Some(suggestion.into());
        self
    }

    pub fn span(mut self, span: Range<usize>) -> Self {
        self.span = Some(span);
        self
    }

    pub fn cause(mut self, cause: impl std::fmt::Display) -> Self {
        self.cause = Some(cause.to_string());
        self
    }

    pub fn status(mut self, status: i32) -> Self {
        self.status = status;
        self
    }

    /// The diagnostic as a record, for `|>` pipelines and script output.
    pub fn to_value(&self) -> Value {
        let text = |value: &Option<String>| {
            value
                .as_ref()
                .map_or(Value::Void, |v| Value::String(v.clone()))
        };
        let mut fields: indexmap::IndexMap<String, Value> = indexmap::IndexMap::new();
        fields.insert("code".into(), Value::String(self.code.clone()));
        fields.insert("message".into(), Value::String(self.message.clone()));
        fields.insert("command".into(), text(&self.command));
        fields.insert("context".into(), text(&self.context));
        fields.insert("suggestion".into(), text(&self.suggestion));
        fields.insert("cause".into(), text(&self.cause));
        fields.insert("status".into(), Value::Int(i64::from(self.status)));
        Value::Object(fields.into())
    }
}

impl std::fmt::Display for Diagnostic {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.message)?;
        if let Some(cause) = &self.cause {
            write!(formatter, ": {cause}")?;
        }
        Ok(())
    }
}

impl From<Diagnostic> for crate::ShellError {
    fn from(diagnostic: Diagnostic) -> Self {
        Self::Diagnostic(Box::new(diagnostic))
    }
}

impl From<crate::BuiltinError> for Diagnostic {
    fn from(error: crate::BuiltinError) -> Self {
        Diagnostic::new("builtin", error.message).status(error.status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builder_display_and_record_agree() {
        let diagnostic = Diagnostic::new("config.rollback", "generation 9 does not exist")
            .command("config rollback 9")
            .context("~/.sparsh/.compiled")
            .suggest("run `config generations`")
            .cause("no such file")
            .status(2);
        assert_eq!(
            diagnostic.to_string(),
            "generation 9 does not exist: no such file"
        );
        let Value::Object(fields) = diagnostic.to_value() else {
            panic!()
        };
        assert_eq!(
            fields.get("code"),
            Some(&Value::String("config.rollback".into()))
        );
        assert_eq!(fields.get("status"), Some(&Value::Int(2)));
        assert_eq!(
            fields.get("suggestion"),
            Some(&Value::String("run `config generations`".into()))
        );
        assert_eq!(crate::ShellError::from(diagnostic).status(), 2);
    }
}
