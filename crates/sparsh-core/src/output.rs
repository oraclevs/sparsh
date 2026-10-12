//! The data model for builtin output. A builtin that has something to show
//! produces a `spar::Value` (a table, a record, a list or a scalar) and nothing
//! about how it looks: the terminal layer draws it with theme colors and the
//! current width, scripts get it as JSON, and `|>` pipelines receive the value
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

/// An ordered record: `name: value` pairs that stay in the order written.
pub fn record(fields: Vec<(&str, Value)>) -> Value {
    Value::Object(fields.into_iter().map(|(name, value)| (name.to_string(), value)).collect::<IndexMap<_, _>>().into())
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
        Self { title: title.into(), ..Self::default() }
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
        let width = self.fields.iter().map(|(label, _)| label.chars().count()).max().unwrap_or(0).max(16);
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
            fields.insert("notes".into(), Value::List(self.notes.iter().cloned().map(Value::String).collect::<Vec<_>>().into()));
        }
        Value::Object(fields.into())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn report_text_and_value_carry_the_same_facts() {
        let mut report = super::Report::new("doctor");
        report.field("binary", "/usr/bin/sparsh").field("matching", "prefix").note("hint: run update");
        let text = report.to_text();
        assert!(text.starts_with("doctor\n") && text.contains("binary") && text.contains("hint: run update"));
        let spar::Value::Object(fields) = report.to_value() else { panic!() };
        assert_eq!(fields.get("binary"), Some(&spar::Value::String("/usr/bin/sparsh".into())));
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
