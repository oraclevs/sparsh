//! Nushell-style rendering of structured values: bordered tables with an index
//! column, key/value views for records, nested cells, and terminal-width fitting.

use std::collections::BTreeSet;

use spar::{TableValue, Value};

use crate::styled::{join_lines, sanitize, Line, Role};
use crate::{SemanticRole, Theme};

/// Columns narrower than this are never squeezed further; extra columns are
/// hidden behind a `…` column instead.
const MIN_COLUMN: usize = 8;
/// A single table cell shows at most this many lines.
const MAX_CELL_LINES: usize = 6;
/// Nested records/lists deeper than this collapse into a one-line summary.
const MAX_DEPTH: usize = 3;
/// Lists of scalars up to this many items are written on one line.
const MAX_INLINE_ITEMS: usize = 8;
const MAX_INLINE_WIDTH: usize = 48;

pub(crate) const DEFAULT_MAX_ROWS: usize = 50;
pub(crate) const DEFAULT_MAX_LINES: usize = 80;

#[derive(Clone, Copy, Debug)]
pub(crate) struct RenderOptions {
    /// Terminal width in columns.
    pub width: usize,
    /// Table rows / record fields shown before the "more rows" footer.
    pub max_rows: usize,
    /// Lines of encoded text (JSON, YAML, ...) shown before the footer.
    pub max_lines: usize,
}

impl RenderOptions {
    pub(crate) fn new(width: usize) -> Self {
        Self {
            width: width.max(20),
            max_rows: DEFAULT_MAX_ROWS,
            max_lines: DEFAULT_MAX_LINES,
        }
    }

    /// No row, line or width limits: what the pager scrolls through.
    pub(crate) fn unbounded() -> Self {
        Self {
            width: 1_000_000,
            max_rows: usize::MAX,
            max_lines: usize::MAX,
        }
    }

    /// The current terminal width, with `SPARSH_MAX_ROWS` / `SPARSH_MAX_LINES`
    /// overriding the preview limits.
    pub(crate) fn for_terminal() -> Self {
        let mut options = Self::new(crate::editor::terminal_width());
        if let Some(rows) = env_limit("SPARSH_MAX_ROWS") {
            options.max_rows = rows;
        }
        if let Some(lines) = env_limit("SPARSH_MAX_LINES") {
            options.max_lines = lines;
        }
        options
    }
}

fn env_limit(name: &str) -> Option<usize> {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .filter(|limit| *limit > 0)
}

// ── Values as cell lines ─────────────────────────────────────────────────────

/// Scalars that fit on one line. `None` for containers and multi-line text.
fn leaf(value: &Value) -> Option<Line> {
    let number = Some(SemanticRole::DataNumber);
    let null = Some(SemanticRole::DataNull);
    Some(match value {
        Value::Void => Line::of(null, "null"),
        Value::Int(value) => Line::of(number, value.to_string()),
        Value::UInt(value) => Line::of(number, value.to_string()),
        Value::Fixed(value) => Line::of(number, value.display()),
        Value::Float(value) => Line::of(number, value.to_string()),
        Value::Bool(value) => Line::of(Some(SemanticRole::DataBool), value.to_string()),
        Value::String(value) if value.contains('\n') => return None,
        Value::String(value) => Line::of(Some(SemanticRole::DataString), sanitize(value)),
        Value::Bytes(value) => Line::of(null, format!("bytes[{}]", value.len())),
        Value::Option(None) => Line::of(null, "null"),
        Value::Option(Some(inner)) => return leaf(inner),
        Value::Result(Ok(inner)) => return leaf(inner),
        Value::Result(Err(inner)) => Line::of(
            Some(SemanticRole::Error),
            format!("Err({})", crate::structured::plain_text(inner)),
        ),
        Value::Error(error) => Line::of(
            Some(SemanticRole::Error),
            sanitize(&format!(
                "error[{}:{}] {}",
                error.kind, error.code, error.message
            )),
        ),
        Value::Object(_) | Value::List(_) | Value::Map(_) | Value::Table(_) => return None,
        other => Line::of(null, sanitize(&crate::structured::plain_text(other))),
    })
}

fn summary(text: String) -> Line {
    Line::of(Some(SemanticRole::DataNull), text)
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

fn indent(line: Line, by: usize) -> Line {
    let mut out = Line::of(None, " ".repeat(by));
    out.extend(line);
    out
}

/// `[1, 2, 3]` for short lists of scalars.
fn inline_list(items: &[Value]) -> Option<Line> {
    if items.len() > MAX_INLINE_ITEMS {
        return None;
    }
    let mut line = Line::of(Some(SemanticRole::DataPunct), "[");
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            line.push(Some(SemanticRole::DataPunct), ", ");
        }
        line.extend(leaf(item)?);
    }
    line.push(Some(SemanticRole::DataPunct), "]");
    (line.width() <= MAX_INLINE_WIDTH).then_some(line)
}

fn inline_value(value: &Value) -> Option<Line> {
    match value {
        Value::List(items) if items.is_empty() => Some(summary("[]".into())),
        Value::List(items) => inline_list(items),
        Value::Object(fields) if fields.is_empty() => Some(summary("{}".into())),
        other => leaf(other),
    }
}

fn labelled(key: &str, value: Line) -> Line {
    let mut line = Line::of(Some(SemanticRole::DataKey), sanitize(key));
    line.push(Some(SemanticRole::DataPunct), ": ");
    line.extend(value);
    line
}

/// A value as the lines of one cell (or of a record's value column).
fn value_lines(value: &Value, depth: usize) -> Vec<Line> {
    match value {
        Value::String(text) if text.contains('\n') => text
            .lines()
            .map(|line| Line::of(Some(SemanticRole::DataString), sanitize(line)))
            .collect(),
        Value::Object(fields) => {
            if fields.is_empty() {
                return vec![summary("{}".into())];
            }
            if depth >= MAX_DEPTH {
                return vec![summary(format!(
                    "{{{}}}",
                    plural(fields.len(), "field", "fields")
                ))];
            }
            let mut entries = fields.iter().collect::<Vec<_>>();
            entries.sort_by_key(|(name, _)| *name);
            entries_lines(
                entries
                    .into_iter()
                    .map(|(key, value)| (key.to_string(), value)),
                depth,
            )
        }
        Value::Map(entries) => {
            if depth >= MAX_DEPTH {
                return vec![summary(format!(
                    "{{{}}}",
                    plural(entries.len(), "entry", "entries")
                ))];
            }
            entries_lines(
                entries
                    .iter()
                    .map(|(key, value)| (crate::structured::plain_text(&key), value)),
                depth,
            )
        }
        Value::List(items) => list_lines(items, depth),
        Value::Table(table) => list_lines(table.rows(), depth),
        other => vec![leaf(other).unwrap_or_default()],
    }
}

fn entries_lines<'a>(
    entries: impl Iterator<Item = (String, &'a Value)>,
    depth: usize,
) -> Vec<Line> {
    let mut out = Vec::new();
    for (key, value) in entries {
        if let Some(inline) = inline_value(value) {
            out.push(labelled(&key, inline));
            continue;
        }
        out.push(labelled(&key, Line::new()));
        out.extend(
            value_lines(value, depth + 1)
                .into_iter()
                .map(|line| indent(line, 2)),
        );
    }
    out
}

fn list_lines(items: &[Value], depth: usize) -> Vec<Line> {
    if items.is_empty() {
        return vec![summary("[]".into())];
    }
    if depth >= MAX_DEPTH {
        return vec![summary(format!(
            "[{}]",
            plural(items.len(), "item", "items")
        ))];
    }
    if let Some(inline) = inline_list(items) {
        return vec![inline];
    }
    let marker = Some(SemanticRole::DataPunct);
    let mut out = Vec::new();
    for item in items {
        let mut nested = value_lines(item, depth + 1).into_iter();
        let mut first = Line::of(marker, "- ");
        first.extend(nested.next().unwrap_or_default());
        out.push(first);
        out.extend(nested.map(|line| indent(line, 2)));
    }
    out
}

// ── Grid ─────────────────────────────────────────────────────────────────────

struct Cell {
    lines: Vec<Line>,
    numeric: bool,
}

impl Cell {
    fn of(value: &Value) -> Self {
        // Stored timestamps are ISO 8601; people see `9 October 2026, 10:54 AM`.
        if let Value::String(stamp) = value {
            if let Some(then) = sparsh_core::listing::parse_iso8601(stamp) {
                return Self::text(
                    Some(SemanticRole::DataString),
                    sparsh_core::listing::human_datetime(then),
                );
            }
        }
        Self::from_lines(value_lines(value, 0))
    }

    fn text(role: Role, text: impl Into<String>) -> Self {
        Self::from_lines(vec![Line::of(role, sanitize(&text.into()))])
    }

    fn from_lines(lines: Vec<Line>) -> Self {
        let numeric = matches!(lines.as_slice(), [line] if line.sole_role() == Some(SemanticRole::DataNumber));
        Self { lines, numeric }
    }

    fn empty() -> Self {
        Self::from_lines(vec![Line::new()])
    }

    fn width(&self) -> usize {
        self.lines.iter().map(Line::width).max().unwrap_or(0)
    }
}

struct Column {
    header: Option<Line>,
    cells: Vec<Cell>,
    /// The `#` column: never squeezed, right-aligned.
    index: bool,
}

impl Column {
    fn natural_width(&self) -> usize {
        let header = self.header.as_ref().map_or(0, Line::width);
        self.cells
            .iter()
            .map(Cell::width)
            .max()
            .unwrap_or(0)
            .max(header)
            .max(1)
    }

    /// Numbers line up on the right, like Nushell.
    fn right_aligned(&self) -> bool {
        self.index
            || (self.cells.iter().any(|cell| cell.numeric)
                && self
                    .cells
                    .iter()
                    .all(|cell| cell.numeric || cell.width() == 0))
    }
}

fn border(left: char, middle: char, right: char, widths: &[usize]) -> Line {
    let role = Some(SemanticRole::TableBorder);
    let mut text = String::new();
    text.push(left);
    for (index, width) in widths.iter().enumerate() {
        text.push_str(&"─".repeat(width + 2));
        text.push(if index + 1 == widths.len() {
            right
        } else {
            middle
        });
    }
    Line::of(role, text)
}

fn pad(mut line: Line, width: usize, right: bool) -> Line {
    let fill = " ".repeat(width.saturating_sub(line.width()));
    if right {
        let mut out = Line::of(None, fill);
        out.extend(line);
        out
    } else {
        line.push(None, fill);
        line
    }
}

fn wrap_cell(lines: &[Line], width: usize) -> Vec<Line> {
    let mut wrapped = lines
        .iter()
        .flat_map(|line| line.wrap(width))
        .collect::<Vec<_>>();
    if wrapped.len() > MAX_CELL_LINES {
        wrapped.truncate(MAX_CELL_LINES);
        if let Some(last) = wrapped.pop() {
            wrapped.push(last.ellipsize(width, true));
        }
    }
    wrapped
}

fn row_line(pieces: Vec<Line>) -> Line {
    let bar = Some(SemanticRole::TableBorder);
    let mut line = Line::of(bar, "│");
    for piece in pieces {
        line.push(None, " ");
        line.extend(piece);
        line.push(None, " ");
        line.push(bar, "│");
    }
    line
}

/// Lays `columns` out within `width` columns. Returns the lines and how many
/// trailing columns had to be hidden.
fn draw_grid(mut columns: Vec<Column>, rows: usize, width: usize) -> (Vec<Line>, usize) {
    let total = columns.len();
    let natural = columns
        .iter()
        .map(Column::natural_width)
        .collect::<Vec<_>>();
    let mins = columns
        .iter()
        .zip(&natural)
        .map(|(column, natural)| {
            if column.index {
                *natural
            } else {
                (*natural).min(MIN_COLUMN)
            }
        })
        .collect::<Vec<_>>();

    // Keep as many leading columns as fit at their minimum width, reserving
    // room for a `…` column when some are dropped.
    let overhead = |count: usize| 3 * count + 1;
    let first_data = usize::from(columns.first().is_some_and(|column| column.index));
    let mut keep = total;
    while keep > first_data + 1 {
        let extra = if keep < total { 1 + 3 } else { 0 };
        if mins[..keep].iter().sum::<usize>() + overhead(keep) + extra <= width {
            break;
        }
        keep -= 1;
    }
    let hidden = total - keep;
    let mut widths = natural[..keep].to_vec();
    let mut mins = mins[..keep].to_vec();
    columns.truncate(keep);
    if hidden > 0 {
        columns.push(Column {
            header: Some(Line::of(Some(SemanticRole::DataNull), "…")),
            cells: (0..rows)
                .map(|_| Cell::text(Some(SemanticRole::DataNull), "…"))
                .collect(),
            index: false,
        });
        widths.push(1);
        mins.push(1);
    }

    let mut used = widths.iter().sum::<usize>() + overhead(widths.len());
    while used > width {
        let Some(widest) = (0..widths.len())
            .filter(|index| widths[*index] > mins[*index])
            .max_by_key(|index| widths[*index])
        else {
            break;
        };
        widths[widest] -= 1;
        used -= 1;
    }

    let has_header = columns.iter().any(|column| column.header.is_some());
    let mut lines = vec![border('╭', '┬', '╮', &widths)];
    if has_header {
        let header_pieces = columns
            .iter()
            .zip(&widths)
            .map(|(column, width)| {
                let header = column.header.clone().unwrap_or_default();
                let header = paint_header(header).ellipsize(*width, false);
                pad(header, *width, column.right_aligned())
            })
            .collect();
        lines.push(row_line(header_pieces));
        lines.push(border('├', '┼', '┤', &widths));
    }
    let aligned = columns
        .iter()
        .map(Column::right_aligned)
        .collect::<Vec<_>>();
    for row in 0..rows {
        let wrapped = columns
            .iter()
            .zip(&widths)
            .map(|(column, width)| wrap_cell(&column.cells[row].lines, *width))
            .collect::<Vec<_>>();
        let height = wrapped.iter().map(Vec::len).max().unwrap_or(1).max(1);
        for physical in 0..height {
            let pieces = wrapped
                .iter()
                .zip(&widths)
                .zip(&aligned)
                .map(|((cell, width), right)| {
                    pad(
                        cell.get(physical).cloned().unwrap_or_default(),
                        *width,
                        *right,
                    )
                })
                .collect();
            lines.push(row_line(pieces));
        }
    }
    lines.push(border('╰', '┴', '╯', &widths));
    (lines, hidden)
}

/// Header text carries the header role; already-styled headers are kept.
fn paint_header(header: Line) -> Line {
    if header.sole_role().is_some() {
        return header;
    }
    Line::of(Some(SemanticRole::TableHeader), header.plain())
}

fn index_column(rows: usize, offset: usize) -> Column {
    Column {
        header: Some(Line::of(Some(SemanticRole::TableHeader), "#")),
        cells: (0..rows)
            .map(|row| {
                Cell::text(
                    Some(SemanticRole::TableIndex),
                    (offset + row + 1).to_string(),
                )
            })
            .collect(),
        index: true,
    }
}

fn header(name: &str) -> Option<Line> {
    Some(Line::of(Some(SemanticRole::TableHeader), sanitize(name)))
}

// ── Footers ──────────────────────────────────────────────────────────────────

fn dim(theme: &Theme, text: &str) -> String {
    theme.paint(SemanticRole::Secondary, text)
}

fn finish(
    mut lines: Vec<String>,
    theme: &Theme,
    count: usize,
    shown: usize,
    unit: (&str, &str),
    hidden_columns: usize,
) -> String {
    if hidden_columns > 0 {
        lines.push(dim(
            theme,
            &format!(
                "… {} hidden: widen the terminal, type `view` to scroll sideways, or pick columns with select([...])",
                plural(hidden_columns, "column", "columns")
            ),
        ));
    }
    if shown < count {
        lines.push(dim(
            theme,
            &format!(
                "… {} more {} ({} total), type `view` to page through all of them",
                count - shown,
                if count - shown == 1 { unit.0 } else { unit.1 },
                count
            ),
        ));
    } else {
        lines.push(dim(theme, &plural(count, unit.0, unit.1)));
    }
    lines.join("\n")
}

fn paint_all(lines: &[Line], theme: &Theme) -> Vec<String> {
    lines.iter().map(|line| line.paint(theme)).collect()
}

// ── Views ────────────────────────────────────────────────────────────────────

pub(crate) fn render_table(table: &TableValue, theme: &Theme, options: &RenderOptions) -> String {
    let names = table
        .schema()
        .fields
        .iter()
        .map(|field| field.name.clone())
        .collect::<Vec<_>>();
    if names.is_empty() {
        return if table.is_empty() {
            theme.paint(SemanticRole::Secondary, "(empty table)")
        } else {
            format!("{} rows", table.len())
        };
    }
    records_view(table.rows(), &names, theme, options)
}

/// A table of `rows` (records, or scalars when a row is not a record) with the
/// given column order.
fn records_view(
    rows: &[Value],
    names: &[String],
    theme: &Theme,
    options: &RenderOptions,
) -> String {
    let shown = rows.len().min(options.max_rows);
    let listing = is_listing(names, rows);
    let mut columns = vec![index_column(shown, 0)];
    for name in names {
        columns.push(Column {
            header: header(name),
            cells: rows[..shown]
                .iter()
                .map(|row| match row {
                    Value::Object(fields) if listing => listing_cell(name, fields)
                        .unwrap_or_else(|| fields.get(name).map_or_else(Cell::empty, Cell::of)),
                    Value::Object(fields) => fields.get(name).map_or_else(Cell::empty, Cell::of),
                    other if names.first() == Some(name) => Cell::of(other),
                    _ => Cell::empty(),
                })
                .collect(),
            index: false,
        });
    }
    let (lines, hidden) = draw_grid(columns, shown, options.width);
    finish(
        paint_all(&lines, theme),
        theme,
        rows.len(),
        shown,
        ("row", "rows"),
        hidden,
    )
}

// ── Directory listings ───────────────────────────────────────────────────────

const LISTING_KINDS: [&str; 8] = [
    "dir", "file", "exe", "symlink", "fifo", "socket", "block", "char",
];

/// A table shaped like the output of the native `ls`: `name` and `type`
/// columns whose `type` values are file kinds.
fn is_listing(names: &[String], rows: &[Value]) -> bool {
    ["name", "type"]
        .iter()
        .all(|required| names.iter().any(|name| name == required))
        && !rows.is_empty()
        && rows.iter().all(|row| {
            matches!(
                row,
                Value::Object(fields)
                    if matches!(fields.get("type"), Some(Value::String(kind)) if LISTING_KINDS.contains(&kind.as_str()))
            )
        })
}

fn kind_role(kind: &str) -> Role {
    match kind {
        "dir" => Some(SemanticRole::FileDirectory),
        "exe" => Some(SemanticRole::FileExecutable),
        "symlink" => Some(SemanticRole::FileSymlink),
        "fifo" | "socket" | "block" | "char" => Some(SemanticRole::FileSpecial),
        _ => None,
    }
}

/// A Nerd Font glyph for a listing row, `eza --icons`-style: the file name
/// (or, for a handful of exact dotfile/lockfile names, the whole name) wins
/// over the entry kind, so an executable script still shows its language
/// rather than a bare gear.
fn file_icon(name: &str, kind: &str) -> char {
    if let Some(icon) = name_icon(name) {
        return icon;
    }
    match kind {
        "dir" => '\u{f07b}',                                // nf-fa-folder
        "symlink" => '\u{f0c1}',                            // nf-fa-link
        "exe" => '\u{f013}',                                // nf-fa-cog
        "fifo" | "socket" | "block" | "char" => '\u{f1e6}', // nf-fa-plug
        _ => '\u{f016}',                                    // nf-fa-file-o
    }
}

fn name_icon(name: &str) -> Option<char> {
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        ".gitignore" | ".gitattributes" | ".gitmodules" | ".git" => return Some('\u{f1d3}'), // nf-fa-git
        "cargo.lock" | "package-lock.json" | "yarn.lock" | "pnpm-lock.yaml" => {
            return Some('\u{f023}'); // nf-fa-lock
        }
        _ => {}
    }
    let extension = lower.rsplit_once('.').map(|(_, extension)| extension)?;
    Some(match extension {
        "rs" => '\u{e7a8}',                                                 // nf-dev-rust
        "py" => '\u{e73c}',                                                 // nf-dev-python
        "go" => '\u{e627}',                                                 // nf-dev-go
        "dart" => '\u{e798}',                                               // nf-dev-dart
        "js" | "mjs" | "cjs" | "jsx" | "ts" | "tsx" | "json" => '\u{e718}', // nf-dev-nodejs
        "spar" => '\u{f1c9}',                                               // nf-fa-file-code-o
        "md" | "markdown" | "txt" => '\u{f0f6}',                            // nf-fa-file-text-o
        "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" | "bmp" | "ico" => '\u{f1c5}', // nf-fa-file-image-o
        "zip" | "tar" | "gz" | "xz" | "7z" | "bz2" | "rar" => '\u{f1c6}', // nf-fa-file-archive-o
        "toml" | "yaml" | "yml" | "ini" | "env" | "cfg" | "conf" => '\u{f085}', // nf-fa-cogs
        "lock" => '\u{f023}',                                             // nf-fa-lock
        "sh" | "bash" | "zsh" | "fish" => '\u{f120}',                     // nf-fa-terminal
        _ => return None,
    })
}

/// Decimal units, like `ls -l --si`: 4096 bytes is "4.1 KB".
fn human_size(bytes: i64) -> String {
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = "B";
    for next in UNITS {
        if value < 1000.0 {
            break;
        }
        value /= 1000.0;
        unit = next;
    }
    format!("{value:.1} {unit}")
}

/// Type-aware cell for a directory-listing column, or `None` to render the
/// stored value as-is.
fn listing_cell(column: &str, fields: &spar::Record) -> Option<Cell> {
    let kind = match fields.get("type") {
        Some(Value::String(kind)) => kind.as_str(),
        _ => return None,
    };
    match (column, fields.get(column)?) {
        ("name", Value::String(name)) => Some(Cell::text(
            kind_role(kind),
            format!("{} {name}", file_icon(name, kind)),
        )),
        ("type", Value::String(kind)) => Some(Cell::text(None, kind.clone())),
        ("size", Value::Int(bytes)) => Some(Cell::text(
            Some(SemanticRole::DataNumber),
            human_size(*bytes),
        )),
        ("modified", Value::String(stamp)) => {
            let then = sparsh_core::listing::parse_iso8601(stamp)?;
            Some(Cell::text(
                Some(SemanticRole::DataString),
                sparsh_core::listing::human_datetime(then),
            ))
        }
        _ => None,
    }
}

fn list_view(items: &[Value], theme: &Theme, options: &RenderOptions) -> String {
    if items.is_empty() {
        return theme.paint(SemanticRole::Secondary, "(empty list)");
    }
    if items.iter().all(|item| matches!(item, Value::Object(_))) {
        let mut names = BTreeSet::new();
        for item in items {
            if let Value::Object(fields) = item {
                names.extend(fields.keys().map(|key| key.to_string()));
            }
        }
        return records_view(
            items,
            &names.into_iter().collect::<Vec<_>>(),
            theme,
            options,
        );
    }
    let shown = items.len().min(options.max_rows);
    let columns = vec![
        index_column(shown, 0),
        Column {
            header: header("value"),
            cells: items[..shown].iter().map(Cell::of).collect(),
            index: false,
        },
    ];
    let (lines, hidden) = draw_grid(columns, shown, options.width);
    finish(
        paint_all(&lines, theme),
        theme,
        items.len(),
        shown,
        ("item", "items"),
        hidden,
    )
}

fn record_view(fields: &spar::Record, theme: &Theme, options: &RenderOptions) -> String {
    if fields.is_empty() {
        return theme.paint(SemanticRole::Secondary, "(empty record)");
    }
    let mut entries = fields.iter().collect::<Vec<_>>();
    entries.sort_by_key(|(name, _)| *name);
    let shown = entries.len().min(options.max_rows);
    let columns = vec![
        Column {
            header: None,
            cells: entries[..shown]
                .iter()
                .map(|(name, _)| Cell::text(Some(SemanticRole::DataKey), &***name))
                .collect(),
            index: false,
        },
        Column {
            header: None,
            cells: entries[..shown]
                .iter()
                .map(|(_, value)| Cell::of(value))
                .collect(),
            index: false,
        },
    ];
    let (lines, hidden) = draw_grid(columns, shown, options.width);
    finish(
        paint_all(&lines, theme),
        theme,
        entries.len(),
        shown,
        ("field", "fields"),
        hidden,
    )
}

/// Any value the way the prompt shows it: tables, records and lists as grids,
/// scalars as plain (colored) text.
pub(crate) fn render_value_view(value: &Value, theme: &Theme, options: &RenderOptions) -> String {
    match value {
        Value::Table(table) => render_table(table, theme, options),
        Value::List(items) => list_view(items, theme, options),
        Value::Object(fields) => record_view(fields, theme, options),
        Value::String(text) => text.clone(),
        other => match leaf(other) {
            Some(line) => line.paint(theme),
            None => join_lines(&value_lines(other, 0), theme),
        },
    }
}

/// A small fixed grid of text cells (used for schemas).
pub(crate) fn render_text_grid(
    headers: &[&str],
    rows: &[Vec<String>],
    theme: &Theme,
    options: &RenderOptions,
) -> String {
    let columns = headers
        .iter()
        .enumerate()
        .map(|(position, name)| Column {
            header: header(name),
            cells: rows
                .iter()
                .map(|row| Cell::text(None, row.get(position).cloned().unwrap_or_default()))
                .collect(),
            index: false,
        })
        .collect();
    let (lines, _) = draw_grid(columns, rows.len(), options.width);
    join_lines(&lines, theme)
}

#[cfg(test)]
mod tests {
    use indexmap::IndexMap;

    use spar::{TableValue, Value};
    use unicode_width::UnicodeWidthStr;

    use super::{file_icon, render_table, render_value_view, RenderOptions};
    use crate::{SemanticRole, Theme};

    fn sample_table() -> TableValue {
        TableValue::from_records(vec![Value::Object(
            IndexMap::from([
                ("name".into(), Value::String("Obi".into())),
                ("age".into(), Value::Int(24)),
                ("active".into(), Value::Bool(true)),
                ("note".into(), Value::Option(None)),
            ])
            .into(),
        )])
        .unwrap()
    }

    fn listing_table() -> TableValue {
        let row = |name: &str, kind: &str, size: i64, modified: &str| {
            Value::Object(
                IndexMap::from([
                    ("name".into(), Value::String(name.into())),
                    ("type".into(), Value::String(kind.into())),
                    ("size".into(), Value::Int(size)),
                    ("modified".into(), Value::String(modified.into())),
                ])
                .into(),
            )
        };
        let mut table = TableValue::from_records(vec![
            row("assets", "dir", 4096, "2020-01-01T00:00:00Z"),
            row("tauon.py", "exe", 9600, "2020-01-01T00:00:00Z"),
            row("LICENSE", "file", 35_100, "2020-01-01T00:00:00Z"),
            row("link", "symlink", 5, "2020-01-01T00:00:00Z"),
        ])
        .unwrap();
        let mut schema = table.schema().clone();
        schema.fields.sort_by_key(|field| {
            ["name", "type", "size", "modified"]
                .iter()
                .position(|name| *name == field.name)
        });
        table = TableValue::with_schema(table.rows().to_vec(), schema);
        table
    }

    #[test]
    fn unbounded_rendering_keeps_every_row_and_column_for_the_pager() {
        let rows = (0..300)
            .map(|n| {
                Value::Object(
                    IndexMap::from([
                        ("id".into(), Value::Int(n)),
                        ("wide".into(), Value::String("x".repeat(200))),
                    ])
                    .into(),
                )
            })
            .collect::<Vec<_>>();
        let table = TableValue::from_records(rows).unwrap();
        let output = render_table(&table, &Theme::plain(), &RenderOptions::unbounded());
        assert!(!output.contains("more rows"), "{output}");
        assert!(!output.contains("hidden"), "{output}");
        assert!(output.contains("│ 299 │"), "last row present");
        assert!(output.lines().nth(3).unwrap().contains(&"x".repeat(200)));
        assert!(output.trim_end().ends_with("300 rows"));
    }

    #[test]
    fn truncated_tables_point_at_the_pager_not_at_underscore() {
        let rows = (0..60)
            .map(|n| Value::Object(IndexMap::from([("n".into(), Value::Int(n))]).into()))
            .collect::<Vec<_>>();
        let table = TableValue::from_records(rows).unwrap();
        let output = render_table(&table, &Theme::plain(), &RenderOptions::new(80));
        assert!(
            output.contains("10 more rows (60 total), type `view` to page through all of them"),
            "{output}"
        );
        assert!(!output.contains("full value in"), "{output}");
    }

    #[test]
    fn human_sizes_use_decimal_units() {
        assert_eq!(super::human_size(311), "311 B");
        assert_eq!(super::human_size(4096), "4.1 KB");
        assert_eq!(super::human_size(115_800), "115.8 KB");
        assert_eq!(super::human_size(2_500_000_000), "2.5 GB");
    }

    #[test]
    fn listing_tables_show_human_sizes_and_readable_dates() {
        let output = render_table(&listing_table(), &Theme::plain(), &RenderOptions::new(100));
        let header = output.lines().nth(1).unwrap();
        let positions = ["name", "type", "size", "modified"].map(|name| header.find(name).unwrap());
        assert!(
            positions.windows(2).all(|pair| pair[0] < pair[1]),
            "{header}"
        );
        assert!(output.contains("4.1 KB"), "{output}");
        assert!(output.contains("35.1 KB"), "{output}");
        assert!(output.contains("AM") || output.contains("PM"), "{output}");
        assert!(
            output.contains(" 2020, ") || output.contains(" 2019, "),
            "{output}"
        );
        assert!(!output.contains("2020-01-01"), "{output}");
    }

    #[test]
    fn listing_names_are_colored_by_kind() {
        let theme = Theme::colored();
        let output = render_table(&listing_table(), &theme, &RenderOptions::new(100));
        for (name, kind, role) in [
            ("assets", "dir", Some(SemanticRole::FileDirectory)),
            ("tauon.py", "exe", Some(SemanticRole::FileExecutable)),
            ("link", "symlink", Some(SemanticRole::FileSymlink)),
            ("LICENSE", "file", None),
        ] {
            let text = format!("{} {name}", file_icon(name, kind));
            let painted = role.map_or_else(|| text.clone(), |role| theme.paint(role, &text));
            assert!(output.contains(&painted), "{name}: {output:?}");
        }
    }

    #[test]
    fn listing_names_get_a_nerd_font_icon() {
        let output = render_table(&listing_table(), &Theme::plain(), &RenderOptions::new(100));
        assert!(
            output.contains(&format!("{} assets", file_icon("assets", "dir"))),
            "{output}"
        );
        assert!(
            output.contains(&format!("{} tauon.py", file_icon("tauon.py", "exe"))),
            "{output}"
        );
        assert_eq!(
            file_icon("tauon.py", "exe"),
            '\u{e73c}',
            "extension wins over exe kind"
        );
        assert_eq!(
            file_icon("README", "file"),
            '\u{f016}',
            "no extension falls back to a generic file icon"
        );
    }

    #[test]
    fn tables_with_a_name_column_but_no_file_kinds_are_left_alone() {
        let output = render_table(&sample_table(), &Theme::plain(), &RenderOptions::new(100));
        assert!(output.contains("24"), "{output}");
    }

    fn is_grid_line(line: &str) -> bool {
        matches!(line.chars().next(), Some('╭' | '│' | '├' | '╰'))
    }

    #[test]
    fn plain_table_has_index_sorted_headers_and_no_ansi() {
        let output = render_table(&sample_table(), &Theme::plain(), &RenderOptions::new(100));
        assert!(output.contains('#'));
        let active = output.find("active").unwrap();
        let age = output.find("age").unwrap();
        let name = output.find("name").unwrap();
        let note = output.find("note").unwrap();
        assert!(active < age && age < name && name < note, "{output}");
        assert!(output.contains("│ 1 "), "{output}");
        assert!(!output.contains("\x1b["));
    }

    #[test]
    fn void_values_in_a_record_show_as_null_not_blank() {
        let record = Value::Object(
            IndexMap::from([("id".into(), Value::Int(5)), ("meta".into(), Value::Void)]).into(),
        );
        let output = render_value_view(&record, &Theme::plain(), &RenderOptions::new(60));
        assert!(output.contains("null"), "{output}");
    }

    #[test]
    fn colored_table_uses_semantic_roles_for_values() {
        let theme = Theme::colored();
        let output = render_table(&sample_table(), &theme, &RenderOptions::new(100));
        assert!(
            output.contains(&theme.paint(SemanticRole::TableHeader, "age")),
            "{output}"
        );
        assert!(
            output.contains(&theme.paint(SemanticRole::DataNumber, "24")),
            "{output}"
        );
        assert!(
            output.contains(&theme.paint(SemanticRole::DataString, "Obi")),
            "{output}"
        );
        assert!(
            output.contains(&theme.paint(SemanticRole::DataBool, "true")),
            "{output}"
        );
        assert!(
            output.contains(&theme.paint(SemanticRole::DataNull, "null")),
            "{output}"
        );
    }

    #[test]
    fn narrow_table_hides_columns_without_exceeding_width() {
        let options = RenderOptions {
            width: 32,
            max_rows: 50,
            max_lines: 300,
        };
        let output = render_table(&sample_table(), &Theme::plain(), &options);
        assert!(output.contains("hidden"), "{output}");
        for line in output.lines().filter(|line| is_grid_line(line)) {
            assert!(UnicodeWidthStr::width(line) <= 32, "{line:?}");
        }
    }

    #[test]
    fn wide_unicode_cells_keep_valid_width_and_utf8() {
        let table = TableValue::from_records(vec![Value::Object(
            IndexMap::from([("name".into(), Value::String("猫🙂東京🙂猫".repeat(8)))]).into(),
        )])
        .unwrap();
        let output = render_table(
            &table,
            &Theme::plain(),
            &RenderOptions {
                width: 28,
                max_rows: 50,
                max_lines: 300,
            },
        );
        assert!(output.is_char_boundary(output.len()));
        for line in output.lines().filter(|line| is_grid_line(line)) {
            assert!(UnicodeWidthStr::width(line) <= 28, "{line:?}");
        }
    }

    #[test]
    fn nested_values_are_readable_instead_of_one_long_dump() {
        let value = Value::Object(
            IndexMap::from([(
                "user".into(),
                Value::Object(
                    IndexMap::from([
                        ("name".into(), Value::String("Obi".into())),
                        (
                            "tags".into(),
                            Value::List(
                                vec![
                                    Value::String("rust".into()),
                                    Value::String("flutter".into()),
                                ]
                                .into(),
                            ),
                        ),
                    ])
                    .into(),
                ),
            )])
            .into(),
        );
        let output = render_value_view(&value, &Theme::plain(), &RenderOptions::new(80));
        assert!(output.lines().count() > 3, "{output}");
        assert!(output.contains("user"));
        assert!(output.contains("tags"));
        assert!(output.contains("Obi"));
    }

    #[test]
    fn large_table_is_bounded_and_reports_remaining_rows() {
        let rows = (0..225)
            .map(|n| Value::Object(IndexMap::from([("n".into(), Value::Int(n))]).into()))
            .collect();
        let table = TableValue::from_records(rows).unwrap();
        let output = render_table(
            &table,
            &Theme::plain(),
            &RenderOptions {
                width: 80,
                max_rows: 50,
                max_lines: 300,
            },
        );
        assert!(
            output.contains("… 175 more rows (225 total), type `view` to page through all of them"),
            "{output}"
        );
        assert!(!output.contains("│ 51 "), "{output}");
    }

    #[test]
    fn multiline_strings_keep_the_data_string_role() {
        let table = TableValue::from_records(vec![Value::Object(
            IndexMap::from([("message".into(), Value::String("hello\nworld".into()))]).into(),
        )])
        .unwrap();
        let theme = Theme::colored();
        let output = render_table(&table, &theme, &RenderOptions::new(80));
        assert!(
            output.contains(&theme.paint(SemanticRole::DataString, "hello")),
            "{output}"
        );
        assert!(
            output.contains(&theme.paint(SemanticRole::DataString, "world")),
            "{output}"
        );
    }
}
