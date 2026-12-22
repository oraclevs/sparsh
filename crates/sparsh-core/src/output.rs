//! The data model for builtin output. A builtin that has something to show
//! produces a `spar::Value` (a table, a record, a list or a scalar) and nothing
//! about how it looks: the terminal layer draws it with theme colors and the
//! current width, scripts get it as JSON, and typed `|` pipelines receive the value
//! itself. Timestamps are stored ISO 8601 and drawn human-readable by the UI.

use indexmap::IndexMap;
use spar::{TableValue, Value};

pub type Row = Vec<(&'static str, Value)>;

pub fn text(value: impl Into<String>) -> Value {
    Value::String(value.into())
}

pub fn optional_text(value: &str) -> Value {
    if value.is_empty() {
        Value::Void
    } else {
        Value::String(value.to_string())
    }
}

pub fn number(value: usize) -> Value {
    Value::Int(i64::try_from(value).unwrap_or(i64::MAX))
}

/// ISO 8601 for a stored unix time; `0` means unknown.
pub fn when(seconds: u64) -> Value {
    if seconds == 0 {
        Value::Void
    } else {
        Value::String(crate::listing::format_iso8601(seconds as i64))
    }
}

/// A table whose columns keep the order the rows were written in.
pub fn table(rows: Vec<Row>, columns: &[&str]) -> Result<Value, String> {
    let rows: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            let mut fields = IndexMap::new();
            for (name, value) in row {
                fields.insert(name.to_string(), value);
            }
            Value::Object(fields.into())
        })
        .collect();
    if rows.is_empty() {
        return Ok(Value::Table(
            TableValue::with_schema(Vec::new(), spar::Schema::default()).into(),
        ));
    }
    let mut schema = spar::Schema::infer_records(&rows)
        .map_err(|error| format!("cannot build table: {error:?}"))?;
    let rank = |name: &str| {
        columns
            .iter()
            .position(|column| *column == name)
            .unwrap_or(columns.len())
    };
    schema.fields.sort_by_key(|field| rank(&field.name));
    Ok(Value::Table(TableValue::with_schema(rows, schema).into()))
}

/// What one builtin produces, written down so the audit cannot rot: a test
/// checks that every registered builtin has exactly one row and that each
/// `probe` really feeds a typed `|` pipeline.
pub struct OutputContract {
    pub name: &'static str,
    /// The data it produces: `table`, `record`, `scalar`, `text`, `empty` (effect only),
    /// `stream` (bytes written as they arrive) or `control` (changes the session).
    pub shape: &'static str,
    /// A command line that is a typed `|` source, or "" when it is not one.
    pub probe: &'static str,
    /// How a failure is reported: `diagnostic` (typed, with code and help) or `text` (`name: message`, status).
    pub error: &'static str,
    /// What a script or `-c` run prints when the command stands alone.
    pub script: &'static str,
}

const fn c(
    name: &'static str,
    shape: &'static str,
    probe: &'static str,
    error: &'static str,
    script: &'static str,
) -> OutputContract {
    OutputContract {
        name,
        shape,
        probe,
        error,
        script,
    }
}

pub const BUILTIN_OUTPUT: &[OutputContract] = &[
    c(
        "cd",
        "table for --list, text for -s",
        "cd --list",
        "text",
        "text for --list and -s; navigation prints nothing",
    ),
    c("repl", "control", "", "text", "terminal only"),
    c("pwd", "scalar", "pwd", "text", "the path"),
    c("pushd", "text", "", "text", "the stack"),
    c("popd", "text", "", "text", "the stack"),
    c("dirs", "table", "dirs", "text", "text lines"),
    c("alias", "table", "alias", "text", "text lines"),
    c("unalias", "empty", "", "text", "nothing"),
    c("export", "table", "export", "text", "text lines"),
    c("unset", "empty", "", "text", "nothing"),
    c("path", "table", "path", "text", "text lines"),
    c("hash", "table", "hash", "text", "text lines"),
    c("type", "record", "type ls", "text", "text lines"),
    c("which", "record", "which sh", "text", "the path"),
    c("command", "stream", "", "text", "the program's bytes"),
    c("builtin", "stream", "", "text", "the builtin's output"),
    c("jobs", "table", "jobs", "text", "text lines"),
    c("fg", "control", "", "text", "the job's bytes"),
    c("bg", "empty", "", "text", "nothing"),
    c("wait", "empty", "", "text", "nothing"),
    c("disown", "empty", "", "text", "nothing"),
    c("kill", "empty", "", "text", "nothing"),
    c("history", "table", "history", "text", "text lines"),
    c("stealth", "scalar", "", "text", "the mode"),
    c("echo", "stream", "", "text", "bytes as given"),
    c("ls", "table", "ls", "text", "the external ls (bytes)"),
    c("ll", "table", "ll", "text", "the external ls (bytes)"),
    c("printf", "stream", "", "text", "bytes as given"),
    c("read", "control", "", "text", "nothing"),
    c("umask", "scalar", "", "text", "the mask"),
    c("ulimit", "text", "", "text", "text lines"),
    c(
        "help",
        "table",
        "help",
        "text",
        "a table (no name) or a page",
    ),
    c("source", "control", "", "text", "the sourced file's output"),
    c(
        "exec",
        "control",
        "",
        "text",
        "the program replaces the shell",
    ),
    c("logout", "control", "", "text", "nothing"),
    c("deactivate", "empty", "", "text", "nothing"),
    c("srepl", "control", "", "text", "terminal only"),
    c("pkg", "text", "", "text", "text lines"),
    c(
        "completions",
        "record",
        "completions doctor",
        "text",
        "a record as JSON",
    ),
    c(
        "completion",
        "record",
        "completion doctor",
        "text",
        "a record as JSON",
    ),
    c("abbr", "table", "abbr", "text", "text lines"),
    c("theme", "table", "theme", "text", "text lines"),
    c(
        "config",
        "table",
        "config status",
        "diagnostic",
        "a table as JSON lines",
    ),
    c("reload", "empty", "", "text", "nothing"),
    c("exit", "control", "", "text", "nothing"),
];

/// An ordered record: `name: value` pairs that stay in the order written.
pub fn record(fields: Vec<(&str, Value)>) -> Value {
    Value::Object(
        fields
            .into_iter()
            .map(|(name, value)| (name.to_string(), value))
            .collect::<IndexMap<_, _>>()
            .into(),
    )
}

/// A titled list of labelled facts, such as `completions doctor`. The same
/// data renders as aligned text for pipes and `-c` (`to_text`) and as a record
/// for terminals and pipelines (`to_value`), so the two cannot drift.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub title: String,
    pub fields: Vec<(String, String)>,
    /// Free-standing lines after the fields: warnings, hints, candidate lists.
    pub notes: Vec<String>,
}

impl Report {
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            ..Self::default()
        }
    }

    pub fn field(&mut self, label: impl Into<String>, value: impl Into<String>) -> &mut Self {
        self.fields.push((label.into(), value.into()));
        self
    }

    pub fn note(&mut self, line: impl Into<String>) -> &mut Self {
        self.notes.push(line.into());
        self
    }

    pub fn to_text(&self) -> String {
        let width = self
            .fields
            .iter()
            .map(|(label, _)| label.chars().count())
            .max()
            .unwrap_or(0)
            .max(16);
        let mut out = format!("{}\n", self.title);
        for (label, value) in &self.fields {
            out.push_str(&format!("  {label:<width$}  {value}\n"));
        }
        for note in &self.notes {
            out.push_str(&format!("  {note}\n"));
        }
        out
    }

    pub fn to_value(&self) -> Value {
        let mut fields: IndexMap<String, Value> = IndexMap::new();
        fields.insert("report".into(), Value::String(self.title.clone()));
        for (label, value) in &self.fields {
            fields.insert(label.clone(), Value::String(value.clone()));
        }
        if !self.notes.is_empty() {
            fields.insert(
                "notes".into(),
                Value::List(
                    self.notes
                        .iter()
                        .cloned()
                        .map(Value::String)
                        .collect::<Vec<_>>()
                        .into(),
                ),
            );
        }
        Value::Object(fields.into())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn report_text_and_value_carry_the_same_facts() {
        let mut report = super::Report::new("doctor");
        report
            .field("binary", "/usr/bin/sparsh")
            .field("matching", "prefix")
            .note("hint: run update");
        let text = report.to_text();
        assert!(
            text.starts_with("doctor\n")
                && text.contains("binary")
                && text.contains("hint: run update")
        );
        let spar::Value::Object(fields) = report.to_value() else {
            panic!()
        };
        assert_eq!(
            fields.get("binary"),
            Some(&spar::Value::String("/usr/bin/sparsh".into()))
        );
        assert!(fields.get("notes").is_some());
    }

    use super::*;

    #[test]
    fn columns_follow_the_requested_order_and_empty_tables_are_valid() {
        let rows = vec![vec![("b", text("x")), ("a", number(1))]];
        let Value::Table(table_value) = table(rows, &["a", "b"]).unwrap() else {
            panic!()
        };
        let names: Vec<_> = table_value
            .schema()
            .fields
            .iter()
            .map(|f| f.name.clone())
            .collect();
        assert_eq!(names, ["a", "b"]);
        assert!(table(Vec::new(), &["a"]).is_ok());
    }
}
