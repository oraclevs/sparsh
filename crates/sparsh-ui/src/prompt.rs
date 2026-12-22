use std::borrow::Cow;
use std::path::PathBuf;
use std::time::Duration;

use reedline::{Prompt, PromptEditMode, PromptHistorySearch};
use sparsh_core::{
    PromptConfig, SlotConfig, SlotSpec, TextStyle, V1Alignment, V1ColorRole, V1PathFolding,
    V1PromptLayout, V1SegmentKind, WidgetKind,
};

use crate::project::ProjectKind;

/// The prompt's input marker, also shown by the completion popup (reedline
/// swaps the prompt marker for the menu's while a menu is open).
pub(crate) fn prompt_indicator(theme: &Theme) -> String {
    theme.paint(SemanticRole::PromptMarker, "❯ ")
}
use crate::sampler::SystemSnapshot;
use crate::theme::{SemanticRole, Theme};
use crate::widgets::{render_slot, Level, LocalTime, RenderedSlot, WidgetInputs};
use crate::width::{display_width, display_width_with_glyphs, fold_path, truncate_display};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitState {
    pub branch: String,
    pub staged: usize,
    pub modified: usize,
    pub untracked: usize,
    pub conflicts: usize,
    pub ahead: usize,
    pub behind: usize,
}

pub struct PromptData {
    pub cwd: PathBuf,
    pub home: Option<PathBuf>,
    pub git: Option<GitState>,
    pub projects: Vec<ProjectKind>,
    pub project_name: Option<String>,
    pub runtime_version: Option<String>,
    pub package_version: Option<String>,
    pub python_environment: Option<String>,
    pub stealth: bool,
    pub previous_status: i32,
    pub previous_signal: Option<i32>,
    pub previous_duration: Option<Duration>,
    pub terminal_width: usize,
    /// The current local time, for `{time}` and `{date}` widgets.
    pub now: Option<LocalTime>,
    pub clock: Option<String>,
    /// Number of background jobs, for `{jobs}`.
    pub jobs: usize,
    /// Machine readings for the widgets the config uses.
    pub system: SystemSnapshot,
}

pub struct PromptState {
    slow_threshold: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GitMode {
    Full,
    BranchOnly,
    Hidden,
}

impl PromptState {
    pub fn new(slow_threshold: Duration) -> Self {
        Self { slow_threshold }
    }

    pub fn prompt(&self, data: &PromptData, config: &PromptConfig, theme: &Theme) -> SparshPrompt {
        if let Some(layout) = &config.v1_layout {
            return v1_prompt(data, layout, config, theme);
        }
        let width = data.terminal_width.max(12);
        let prefix = "╭─ ";
        let separator = "  ";

        let mut right = self.right_blocks(data, config, theme);
        let mut git_mode = if config.git.enabled && data.git.is_some() {
            GitMode::Full
        } else {
            GitMode::Hidden
        };

        // First preserve full Git information and shed right-side optional
        // information (time, then duration, then status) until the first line
        // has a useful cwd budget.
        while !right.is_empty()
            && minimum_first_line_width(
                prefix,
                separator,
                data,
                config,
                git_mode,
                right_width(&right, config),
            ) > width
        {
            right.pop();
        }

        // If the repository segment is still too wide, degrade predictably:
        // full counters -> branch only -> hidden.  Unlike the previous prompt,
        // this mode is shared by width calculation and colored rendering.
        let right_cells = right_width(&right, config);
        if minimum_first_line_width(prefix, separator, data, config, git_mode, right_cells) > width
        {
            git_mode = GitMode::BranchOnly;
        }
        if minimum_first_line_width(prefix, separator, data, config, git_mode, right_cells) > width
        {
            git_mode = GitMode::Hidden;
        }

        let context_segments = context_segments(data, config, git_mode);
        let context_plain = join_plain(&context_segments, " ");

        let reserved = display_width(prefix)
            + if context_plain.is_empty() {
                0
            } else {
                display_width(separator) + display_width(&context_plain)
            }
            + if right.is_empty() {
                0
            } else {
                display_width(separator) + right_cells
            };
        let path_budget = width
            .saturating_sub(reserved)
            .max(1)
            .min(config.path.max_width.max(1));
        let path = if config.path.enabled {
            fold_path(
                &data.cwd,
                data.home.as_deref(),
                path_budget,
                config.path.parent_length,
                config.path.max_last_length,
            )
        } else {
            String::new()
        };

        let path_colored = theme.paint(SemanticRole::Cwd, &path);
        let context_colored = paint_segments(&context_segments, " ", theme);
        let right_colored = right
            .iter()
            .map(|block| block.colored.as_str())
            .collect::<Vec<_>>()
            .join(&config.right.separator);

        let left_plain_width = display_width(prefix)
            + display_width(&path)
            + if context_plain.is_empty() {
                0
            } else {
                display_width(separator) + display_width(&context_plain)
            };

        let mut first_line = format!("{prefix}{path_colored}");
        if !context_colored.is_empty() {
            first_line.push_str(separator);
            first_line.push_str(&context_colored);
        }
        if !right_colored.is_empty() {
            let spaces = width.saturating_sub(left_plain_width + right_cells).max(1);
            first_line.push_str(&" ".repeat(spaces));
            first_line.push_str(&right_colored);
        }

        // The width budget above normally guarantees this already.  On very
        // small terminals with an unusually wide glyph, keep the prompt safe
        // by dropping the optional right segment rather than slicing ANSI.
        if display_width(&strip_ansi_for_width(&first_line)) > width && !right_colored.is_empty() {
            first_line = format!("{prefix}{path_colored}");
            if !context_colored.is_empty() {
                first_line.push_str(separator);
                first_line.push_str(&context_colored);
            }
        }

        first_line.push_str("\n╰─ ");
        if data.stealth {
            let label = if width >= 20 {
                "🔒 stealth "
            } else {
                "🔒 "
            };
            first_line.push_str(&theme.paint(SemanticRole::Warning, label));
        }
        SparshPrompt {
            left: first_line,
            right: String::new(),
            indicator: prompt_indicator(theme),
            indicator_normal: None,
            continuation: "· ".into(),
            responsive_v1: None,
        }
    }

    /// The right block, in display order: the fixed status marker, then the
    /// three user slots. Hidden slots are skipped; a broken slot shows a red
    /// marker so the user can see which one needs fixing.
    fn right_blocks(
        &self,
        data: &PromptData,
        config: &PromptConfig,
        theme: &Theme,
    ) -> Vec<RightBlock> {
        let mut blocks = Vec::new();
        if config.show_status && data.previous_status != 0 {
            let plain = format!("✕ {}", data.previous_status);
            blocks.push(RightBlock {
                colored: theme.paint(SemanticRole::Failure, &plain),
                plain,
            });
        }
        let inputs = WidgetInputs {
            now: data.now,
            last_duration: data.previous_duration,
            duration_threshold: self.slow_threshold,
            jobs: data.jobs,
            system: &data.system,
        };
        for (index, slot) in config.right.slots.iter().enumerate() {
            match slot {
                None => {}
                Some(SlotConfig::Broken { .. }) => {
                    let plain = format!("✕ slot{}", index + 1);
                    blocks.push(RightBlock {
                        colored: theme.paint(SemanticRole::Failure, &plain),
                        plain,
                    });
                }
                Some(SlotConfig::Ok(spec)) => {
                    if let Some(rendered) =
                        render_slot(&spec.template, &inputs, &config.right.thresholds)
                    {
                        blocks.push(paint_slot(spec, &rendered, theme));
                    }
                }
            }
        }
        blocks
    }
}

fn v1_prompt(
    data: &PromptData,
    layout: &V1PromptLayout,
    config: &PromptConfig,
    theme: &Theme,
) -> SparshPrompt {
    let mut rendered = v1_render(data, layout, config, theme);
    rendered.responsive_v1 = Some(ResponsiveV1 {
        cwd: data.cwd.clone(),
        home: data.home.clone(),
        git: data.git.clone(),
        projects: data.projects.clone(),
        project_name: data.project_name.clone(),
        runtime_version: data.runtime_version.clone(),
        package_version: data.package_version.clone(),
        previous_status: data.previous_status,
        previous_signal: data.previous_signal,
        previous_duration: data.previous_duration,
        clock: data
            .clock
            .clone()
            .or_else(|| data.now.and_then(|now| now.format("%H:%M"))),
        initial_width: data.terminal_width,
        layout: layout.clone(),
        config: config.clone(),
        theme: theme.clone(),
    });
    rendered
}

fn v1_render(
    data: &PromptData,
    layout: &V1PromptLayout,
    config: &PromptConfig,
    theme: &Theme,
) -> SparshPrompt {
    let width = data.terminal_width.max(12);
    let measure = |text: &str| display_width_with_glyphs(text, layout.glyph_width);
    let mut lines = Vec::with_capacity(layout.rows.len());
    let mut right_prompt = String::new();
    let mut final_spacing = 0;
    let mut final_symbol = layout.prompt_symbol.as_str();
    for (index, row) in layout.rows.iter().enumerate() {
        let last = index + 1 == layout.rows.len();
        // shortcut: Reedline assumes one-column PUA glyphs in its right prompt, use fallback symbols for wide fonts until Reedline accepts glyph widths.
        let effective: Cow<'_, V1PromptLayout> =
            if last && !row.right_segments.is_empty() && layout.glyph_width == 2 {
                let mut fallback = layout.clone();
                fallback.nerd_font = false;
                Cow::Owned(fallback)
            } else {
                Cow::Borrowed(layout)
            };
        let separator = if !effective.nerd_font && row.separator == "  " {
            " | "
        } else {
            &row.separator
        };
        let symbol = if measure(&layout.prompt_symbol) <= width {
            &layout.prompt_symbol
        } else {
            ">"
        };
        if last {
            final_symbol = symbol;
        }
        let reserve = if last { measure(symbol) + 1 } else { 0 };
        // Reedline permits the input to end at the right prompt's first column.
        // Prefixing two blank cells makes that boundary readable and forces
        // Reedline to hide the dock before typed text can touch its content.
        let dock_padding = if last && !row.right_segments.is_empty() {
            2
        } else {
            0
        };
        let right_budget = width.saturating_sub(reserve + dock_padding + 1);
        let right_budget = if layout.name == "jetpack" {
            let input_budget = if width < 60 { 10 } else { width / 3 };
            right_budget.min(width.saturating_sub(input_budget))
        } else {
            right_budget
        };
        let right = v1_region(
            data,
            &effective,
            config,
            &row.right_segments,
            separator,
            right_budget,
        );
        let right_width = v1_region_width(&right, separator, effective.glyph_width)
            + if right.is_empty() { 0 } else { dock_padding };
        let region_gap = if last { 1 } else { 5 };
        let left_budget = width.saturating_sub(
            reserve
                + if right.is_empty() {
                    0
                } else {
                    right_width + region_gap
                },
        );
        let left = v1_region(
            data,
            &effective,
            config,
            &row.segments,
            separator,
            left_budget,
        );
        let left_width = v1_region_width(&left, separator, effective.glyph_width);
        let painted = |parts: &[(String, V1ColorRole)]| {
            parts
                .iter()
                .map(|(text, role)| theme.paint(v1_semantic_role(*role), text))
                .collect::<Vec<_>>()
                .join(separator)
        };
        let left_text = painted(&left);
        let right_text = painted(&right);
        if last && !right.is_empty() {
            right_prompt = format!("{}{right_text}", " ".repeat(dock_padding));
            lines.push(left_text);
        } else if !right.is_empty() {
            let padding = width.saturating_sub(left_width + right_width);
            lines.push(format!("{left_text}{}{right_text}", " ".repeat(padding)));
        } else {
            let padding = if row.alignment == V1Alignment::Right {
                width.saturating_sub(left_width + reserve)
            } else {
                0
            };
            lines.push(format!("{}{left_text}", " ".repeat(padding)));
        }
        if last && !left.is_empty() {
            final_spacing = layout
                .spacing
                .min(width.saturating_sub(left_width + reserve));
        }
    }
    let indicator_role = if data.previous_status == 0 {
        SemanticRole::PromptMarker
    } else {
        SemanticRole::Failure
    };
    SparshPrompt {
        left: lines.join("\n"),
        right: right_prompt,
        indicator: format!(
            "{}{} ",
            " ".repeat(final_spacing),
            theme.paint(indicator_role, final_symbol)
        ),
        indicator_normal: None,
        continuation: format!("{} ", layout.continuation_symbol),
        responsive_v1: None,
    }
}

fn v1_region_width(parts: &[(String, V1ColorRole)], separator: &str, glyph_width: usize) -> usize {
    parts
        .iter()
        .map(|(text, _)| display_width_with_glyphs(text, glyph_width))
        .sum::<usize>()
        + parts.len().saturating_sub(1) * display_width_with_glyphs(separator, glyph_width)
}

fn v1_region(
    data: &PromptData,
    layout: &V1PromptLayout,
    config: &PromptConfig,
    segments: &[sparsh_core::V1PromptSegment],
    separator: &str,
    budget: usize,
) -> Vec<(String, V1ColorRole)> {
    let measure = |text: &str| display_width_with_glyphs(text, layout.glyph_width);
    let mut parts = Vec::new();
    let clock_reserve = if layout.name == "jetpack"
        && segments
            .last()
            .is_some_and(|segment| segment.kind == V1SegmentKind::Clock)
    {
        data.clock.as_ref().map_or(0, |clock| {
            measure(&format!("◷ {clock}")) + measure(separator)
        })
    } else {
        0
    };
    for (index, segment) in segments
        .iter()
        .enumerate()
        .filter(|(_, segment)| segment.visible)
    {
        let sep_width = if parts.is_empty() {
            0
        } else {
            measure(separator)
        };
        let available_budget = if segment.kind == V1SegmentKind::Clock {
            budget
        } else {
            budget.saturating_sub(clock_reserve)
        };
        let remaining = available_budget
            .saturating_sub(v1_region_width(&parts, separator, layout.glyph_width) + sep_width);
        if remaining == 0 {
            continue;
        }
        let text = match segment.kind {
            V1SegmentKind::Path => {
                let icon = if !layout.icons {
                    ""
                } else if layout.nerd_font {
                    "󰉋 "
                } else {
                    "⌂ "
                };
                let git_reserve = if segments[index + 1..]
                    .iter()
                    .any(|later| later.visible && later.kind == V1SegmentKind::Git)
                {
                    data.git
                        .as_ref()
                        .map(|git| {
                            let prefix = if !layout.icons {
                                ""
                            } else if layout.nerd_font {
                                " "
                            } else {
                                "git "
                            };
                            let dirty =
                                git.staged + git.modified + git.untracked + git.conflicts > 0;
                            measure(prefix)
                                + measure(&git.branch)
                                + if dirty { 2 } else { 0 }
                                + measure(separator)
                        })
                        .unwrap_or(0)
                } else {
                    0
                };
                let path_budget = remaining
                    .saturating_sub(measure(icon) + git_reserve.min(remaining / 2))
                    .min(48);
                format!("{icon}{}", v1_path(data, layout.path_folding, path_budget))
            }
            V1SegmentKind::Git => data
                .git
                .as_ref()
                .map(|git| {
                    let icon = if !segment.text.is_empty() {
                        segment.text.as_str()
                    } else if !layout.icons {
                        ""
                    } else if layout.nerd_font {
                        " "
                    } else {
                        "git "
                    };
                    let dirty = git.staged + git.modified + git.untracked + git.conflicts > 0;
                    let marker = if !dirty {
                        ""
                    } else if layout.nerd_font {
                        " "
                    } else {
                        " *"
                    };
                    if segment.text == "△ " {
                        let mut details = String::new();
                        for (symbol, count) in [
                            ("+", git.staged),
                            ("~", git.modified),
                            ("?", git.untracked),
                            ("!", git.conflicts),
                            ("↑", git.ahead),
                            ("↓", git.behind),
                        ] {
                            if count > 0 {
                                details.push_str(&format!(" {symbol}{count}"));
                            }
                        }
                        if budget < 70 && !details.is_empty() {
                            format!("{icon}{}", details.trim_start())
                        } else {
                            format!("{icon}{}{details}", git.branch)
                        }
                    } else {
                        format!("{icon}{}{marker}", git.branch)
                    }
                })
                .unwrap_or_default(),
            V1SegmentKind::Project => data
                .project_name
                .as_ref()
                .map(|name| {
                    let icon = if !segment.text.is_empty() {
                        segment.text.as_str()
                    } else if !layout.icons {
                        ""
                    } else if !layout.nerd_font {
                        "project "
                    } else if data.projects.contains(&ProjectKind::Rust) {
                        " "
                    } else {
                        "󰫩 "
                    };
                    format!("{icon}{name}")
                })
                .unwrap_or_default(),
            V1SegmentKind::Runtime => data
                .projects
                .first()
                .map(|kind| {
                    let version = data.runtime_version.as_deref().unwrap_or("");
                    let name = kind.name();
                    if version.is_empty() {
                        name.to_string()
                    } else if layout.icons && layout.nerd_font {
                        format!("{name} {} {version}", kind.icon())
                    } else {
                        format!("{name} {version}")
                    }
                })
                .unwrap_or_default(),
            V1SegmentKind::PackageVersion => data
                .package_version
                .as_ref()
                .filter(|version| data.runtime_version.as_ref() != Some(version))
                .map(|version| {
                    if layout.icons && layout.nerd_font {
                        format!("pkg 󰏗 {version}")
                    } else {
                        format!("pkg {version}")
                    }
                })
                .unwrap_or_default(),
            V1SegmentKind::Clock => data
                .clock
                .clone()
                .or_else(|| data.now.and_then(|now| now.format("%H:%M")))
                .map(|time| format!("◷ {time}"))
                .unwrap_or_default(),
            V1SegmentKind::Status if config.show_status && data.previous_status != 0 => {
                if let Some(signal) = data.previous_signal {
                    format!("signal {signal}")
                } else if layout.icons {
                    format!("✕ {}", data.previous_status)
                } else {
                    data.previous_status.to_string()
                }
            }
            V1SegmentKind::Duration if config.show_duration => data
                .previous_duration
                .filter(|duration| duration.as_millis() >= u128::from(config.duration_threshold_ms))
                .map(|duration| {
                    let icon = if !layout.icons {
                        ""
                    } else if layout.nerd_font {
                        "󰔚 "
                    } else {
                        "time "
                    };
                    format!("{icon}{}", v1_duration(duration))
                })
                .unwrap_or_default(),
            V1SegmentKind::Literal => segment.text.clone(),
            _ => String::new(),
        };
        let text = text
            .chars()
            .map(|ch| if ch.is_control() { '�' } else { ch })
            .collect::<String>();
        if !text.is_empty() && measure(&text) <= remaining {
            parts.push((text, segment.role));
        }
    }
    parts
}

fn v1_duration(duration: Duration) -> String {
    if duration.as_micros() < 1000 {
        return format!("{}µs", duration.as_micros());
    }
    let ms = duration.as_millis();
    if ms < 1000 {
        return format!("{ms}ms");
    }
    if ms < 60_000 {
        let seconds = ms / 1000;
        let hundredths = ms % 1000 / 10;
        return if hundredths == 0 {
            format!("{seconds}s")
        } else if hundredths % 10 == 0 {
            format!("{seconds}.{}s", hundredths / 10)
        } else {
            format!("{seconds}.{hundredths:02}s")
        };
    }
    let total = ms / 1000;
    let days = total / 86_400;
    if days > 0 {
        let hours = total % 86_400 / 3600;
        return if hours > 0 {
            format!("{days}d {hours}h")
        } else {
            format!("{days}d")
        };
    }
    let hours = total / 3600;
    let minutes = total % 3600 / 60;
    let seconds = total % 60;
    if hours > 0 {
        format!("{hours}h {minutes}m {seconds}s")
    } else {
        format!("{minutes}m {seconds}s")
    }
}

fn v1_path(data: &PromptData, folding: V1PathFolding, budget: usize) -> String {
    if budget == 0 {
        return String::new();
    }
    if folding == V1PathFolding::None {
        return truncate_display(&data.cwd.to_string_lossy(), budget);
    }
    if folding == V1PathFolding::Home {
        return fold_path(&data.cwd, data.home.as_deref(), budget, 2, budget);
    }
    let (prefix, relative) = match data
        .home
        .as_ref()
        .and_then(|home| data.cwd.strip_prefix(home).ok())
    {
        Some(path) => ("~", path),
        None if data.cwd.is_absolute() => ("/", data.cwd.as_path()),
        None => ("", data.cwd.as_path()),
    };
    let parts = relative
        .components()
        .filter_map(|part| match part {
            std::path::Component::Normal(value) => Some(value.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>();
    let full = match prefix {
        "/" => format!("/{}", parts.join("/")),
        "~" if parts.is_empty() => "~".into(),
        "~" => format!("~/{}", parts.join("/")),
        _ => parts.join("/"),
    };
    if display_width(&full) <= budget {
        return full;
    }
    let leaf = parts.last().map(String::as_str).unwrap_or("");
    let parent = parts.iter().rev().nth(1).map(String::as_str).unwrap_or("");
    let root = if prefix == "/" { "" } else { prefix };
    for candidate in [
        format!("{root}/…/{parent}/{leaf}"),
        format!("{root}/…/{leaf}"),
        format!("…/{leaf}"),
    ] {
        if display_width(&candidate) <= budget {
            return candidate;
        }
    }
    truncate_display(leaf, budget)
}

fn v1_semantic_role(role: V1ColorRole) -> SemanticRole {
    match role {
        V1ColorRole::Foreground => SemanticRole::Cwd,
        V1ColorRole::Muted => SemanticRole::Secondary,
        V1ColorRole::Accent => SemanticRole::GitBranch,
        V1ColorRole::Success => SemanticRole::Success,
        V1ColorRole::Warning => SemanticRole::Warning,
        V1ColorRole::Error => SemanticRole::Failure,
    }
}

/// One piece of the right side of the first line, in plain and painted form.
struct RightBlock {
    plain: String,
    colored: String,
}

fn right_width(blocks: &[RightBlock], config: &PromptConfig) -> usize {
    if blocks.is_empty() {
        return 0;
    }
    let glyph = config.right.glyph_width;
    blocks
        .iter()
        .map(|block| display_width_with_glyphs(&block.plain, glyph))
        .sum::<usize>()
        + display_width_with_glyphs(&config.right.separator, glyph) * (blocks.len() - 1)
}

/// The theme role a widget uses when the slot sets no color.
fn widget_role(kind: WidgetKind) -> SemanticRole {
    match kind {
        WidgetKind::Time | WidgetKind::Date => SemanticRole::Time,
        WidgetKind::Duration => SemanticRole::Duration,
        _ => SemanticRole::Secondary,
    }
}

/// Paints a rendered slot. Precedence per piece: threshold level, then the
/// slot's own color/style, then the widget's default theme role.
fn paint_slot(spec: &SlotSpec, rendered: &RenderedSlot, theme: &Theme) -> RightBlock {
    let slot_role = rendered
        .pieces
        .iter()
        .find_map(|piece| piece.kind)
        .map_or(SemanticRole::Secondary, widget_role);
    let mut colored = String::new();
    for piece in &rendered.pieces {
        if piece.text.is_empty() {
            continue;
        }
        colored.push_str(&match piece.level {
            Level::Critical => theme.paint(SemanticRole::Failure, &piece.text),
            Level::Warn => theme.paint(SemanticRole::Warning, &piece.text),
            Level::Normal if spec.color.is_some() => {
                theme.paint_spec(spec.color, spec.style, &piece.text)
            }
            Level::Normal => {
                let role = piece.kind.map_or(slot_role, widget_role);
                if spec.style == TextStyle::default() {
                    theme.paint(role, &piece.text)
                } else {
                    theme.paint_role_styled(role, spec.style, &piece.text)
                }
            }
        });
    }
    RightBlock {
        plain: rendered.plain(),
        colored,
    }
}

fn minimum_first_line_width(
    prefix: &str,
    separator: &str,
    data: &PromptData,
    config: &PromptConfig,
    git_mode: GitMode,
    right_width: usize,
) -> usize {
    let context = join_plain(&context_segments(data, config, git_mode), " ");
    // Reserve at least one display column for cwd so the prompt never lets
    // metadata consume the entire input line.
    display_width(prefix)
        + 1
        + if context.is_empty() {
            0
        } else {
            display_width(separator) + display_width(&context)
        }
        + if right_width == 0 {
            0
        } else {
            display_width(separator) + right_width
        }
}

fn context_segments(
    data: &PromptData,
    config: &PromptConfig,
    git_mode: GitMode,
) -> Vec<(SemanticRole, String)> {
    let mut segments = Vec::new();

    for project in &data.projects {
        // An active Python environment already carries the Python glyph, so
        // avoid showing the same icon twice for the common Python-project case.
        if *project == ProjectKind::Python && data.python_environment.is_some() {
            continue;
        }
        segments.push((project.role(), project.icon().to_string()));
    }

    if let Some(environment) = &data.python_environment {
        segments.push((SemanticRole::VirtualEnvironment, format!(" {environment}")));
    }

    segments.extend(git_segments(data.git.as_ref(), config, git_mode));
    segments
}

fn git_segments(
    git: Option<&GitState>,
    config: &PromptConfig,
    mode: GitMode,
) -> Vec<(SemanticRole, String)> {
    let Some(git) = git else {
        return Vec::new();
    };
    if mode == GitMode::Hidden {
        return Vec::new();
    }

    let mut segments = Vec::new();
    if config.git.show_branch && !git.branch.is_empty() {
        segments.push((SemanticRole::GitBranch, format!(" {}", git.branch)));
    }
    if mode == GitMode::BranchOnly {
        return segments;
    }
    if config.git.show_staged && git.staged > 0 {
        segments.push((SemanticRole::GitStaged, format!("+{}", git.staged)));
    }
    if config.git.show_modified && git.modified > 0 {
        segments.push((SemanticRole::GitModified, format!("~{}", git.modified)));
    }
    if config.git.show_untracked && git.untracked > 0 {
        segments.push((SemanticRole::GitUntracked, format!("?{}", git.untracked)));
    }
    if config.git.show_conflicts && git.conflicts > 0 {
        segments.push((SemanticRole::GitConflict, format!("!{}", git.conflicts)));
    }
    if config.git.show_ahead_behind && git.ahead > 0 {
        segments.push((SemanticRole::GitAhead, format!("↑{}", git.ahead)));
    }
    if config.git.show_ahead_behind && git.behind > 0 {
        segments.push((SemanticRole::GitBehind, format!("↓{}", git.behind)));
    }
    if segments.len() == 1 && git.staged + git.modified + git.untracked + git.conflicts == 0 {
        segments.push((SemanticRole::GitClean, "✓".into()));
    }
    segments
}

fn join_plain(segments: &[(SemanticRole, String)], separator: &str) -> String {
    segments
        .iter()
        .map(|(_, text)| text.as_str())
        .collect::<Vec<_>>()
        .join(separator)
}

fn paint_segments(segments: &[(SemanticRole, String)], separator: &str, theme: &Theme) -> String {
    segments
        .iter()
        .map(|(role, text)| theme.paint(*role, text))
        .collect::<Vec<_>>()
        .join(separator)
}

// Prompt width decisions must ignore the CSI SGR sequences emitted by nu-ansi-term.
pub(crate) fn strip_ansi_for_width(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let bytes = value.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == 0x1b && bytes.get(index + 1) == Some(&b'[') {
            index += 2;
            while index < bytes.len() {
                let byte = bytes[index];
                index += 1;
                if (0x40..=0x7e).contains(&byte) {
                    break;
                }
            }
            continue;
        }
        let Some(ch) = value[index..].chars().next() else {
            break;
        };
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

pub struct SparshPrompt {
    left: String,
    right: String,
    indicator: String,
    /// Shown instead of `indicator` in vi normal mode, when the theme defines one.
    indicator_normal: Option<String>,
    continuation: String,
    responsive_v1: Option<ResponsiveV1>,
}

struct ResponsiveV1 {
    cwd: PathBuf,
    home: Option<PathBuf>,
    git: Option<GitState>,
    projects: Vec<ProjectKind>,
    project_name: Option<String>,
    runtime_version: Option<String>,
    package_version: Option<String>,
    previous_status: i32,
    previous_signal: Option<i32>,
    previous_duration: Option<Duration>,
    clock: Option<String>,
    initial_width: usize,
    layout: V1PromptLayout,
    config: PromptConfig,
    theme: Theme,
}

impl ResponsiveV1 {
    fn at_width(&self, width: usize) -> SparshPrompt {
        let data = PromptData {
            cwd: self.cwd.clone(),
            home: self.home.clone(),
            git: self.git.clone(),
            projects: self.projects.clone(),
            project_name: self.project_name.clone(),
            runtime_version: self.runtime_version.clone(),
            package_version: self.package_version.clone(),
            python_environment: None,
            stealth: false,
            previous_status: self.previous_status,
            previous_signal: self.previous_signal,
            previous_duration: self.previous_duration,
            terminal_width: width,
            now: None,
            clock: self.clock.clone(),
            jobs: 0,
            system: SystemSnapshot::default(),
        };
        v1_render(&data, &self.layout, &self.config, &self.theme)
    }
}

impl From<crate::native_prompt::Rendered> for SparshPrompt {
    fn from(value: crate::native_prompt::Rendered) -> Self {
        Self {
            left: value.left,
            right: value.right,
            indicator: String::new(),
            indicator_normal: None,
            continuation: value.continuation,
            responsive_v1: None,
        }
    }
}

impl SparshPrompt {
    /// The prompt for safe mode and bypassed configuration: no config, no
    /// callbacks, no git or detector probing, just where you are and the last status.
    pub(crate) fn minimal(
        label: &str,
        cwd: &std::path::Path,
        home: Option<&std::path::Path>,
        status: i32,
    ) -> Self {
        let shown = match home.and_then(|home| cwd.strip_prefix(home).ok()) {
            Some(rest) if rest.as_os_str().is_empty() => "~".to_string(),
            Some(rest) => format!("~/{}", rest.display()),
            None => cwd.display().to_string(),
        };
        let marker = if status == 0 {
            String::new()
        } else {
            format!(" [{status}]")
        };
        Self {
            left: format!("sparsh[{label}] {shown}{marker}"),
            right: String::new(),
            indicator: " $ ".into(),
            indicator_normal: None,
            continuation: "> ".into(),
            responsive_v1: None,
        }
    }

    pub(crate) fn native(
        value: crate::native_prompt::Rendered,
        markers: crate::native_prompt::Markers,
        previous_status: i32,
    ) -> Self {
        Self {
            left: value.left,
            right: value.right,
            indicator: if previous_status == 0 {
                markers.insert
            } else {
                markers.failure
            },
            indicator_normal: Some(markers.normal),
            continuation: value.continuation,
            responsive_v1: None,
        }
    }
}

impl Prompt for SparshPrompt {
    fn render_prompt_left(&self) -> Cow<'_, str> {
        if let Some(responsive) = &self.responsive_v1 {
            let width = crate::editor::terminal_width();
            if width != responsive.initial_width {
                return Cow::Owned(responsive.at_width(width).left);
            }
        }
        Cow::Borrowed(&self.left)
    }

    fn render_prompt_right(&self) -> Cow<'_, str> {
        if let Some(responsive) = &self.responsive_v1 {
            let width = crate::editor::terminal_width();
            if width != responsive.initial_width {
                return Cow::Owned(responsive.at_width(width).right);
            }
        }
        Cow::Borrowed(&self.right)
    }

    fn render_prompt_indicator(&self, prompt_mode: PromptEditMode) -> Cow<'_, str> {
        match (&prompt_mode, &self.indicator_normal) {
            (PromptEditMode::Vi(reedline::PromptViMode::Normal), Some(normal)) => {
                Cow::Borrowed(normal)
            }
            _ => Cow::Borrowed(&self.indicator),
        }
    }

    fn render_prompt_multiline_indicator(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.continuation)
    }

    fn render_prompt_history_search_indicator(
        &self,
        history_search: PromptHistorySearch,
    ) -> Cow<'_, str> {
        Cow::Owned(format!("(reverse-search: {}) ", history_search.term))
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use sparsh_core::{
        PromptConfig, RightPromptConfig, SlotConfig, SlotSpec, Template, TextStyle, V1Alignment,
        V1ColorRole, V1PathFolding, V1PromptLayout, V1PromptRow, V1PromptSegment, V1SegmentKind,
    };

    use super::{GitState, PromptData, PromptState};
    use crate::project::ProjectKind;
    use crate::sampler::SystemSnapshot;
    use crate::theme::{SemanticRole, Theme};
    use crate::widgets::LocalTime;
    use crate::width::display_width;

    fn slot(template: &str) -> Option<SlotConfig> {
        Some(SlotConfig::Ok(SlotSpec {
            template: Template::parse(template).unwrap(),
            color: None,
            style: TextStyle::default(),
        }))
    }

    fn config_with(slots: [Option<SlotConfig>; 3], separator: &str) -> PromptConfig {
        let mut config = PromptConfig::default();
        config.right = RightPromptConfig {
            slots,
            separator: separator.into(),
            ..config.right
        };
        config
    }

    fn first_line(prompt: &super::SparshPrompt) -> &str {
        prompt.left.lines().next().unwrap()
    }

    fn data(width: usize) -> PromptData {
        PromptData {
            cwd: PathBuf::from("/home/tester/Projects/Rust/spar_dev/sparsh/crates/sparsh-core"),
            home: Some(PathBuf::from("/home/tester")),
            git: Some(GitState {
                branch: "main".into(),
                staged: 1,
                modified: 2,
                untracked: 3,
                conflicts: 1,
                ahead: 4,
                behind: 5,
            }),
            projects: vec![ProjectKind::Rust],
            project_name: Some("sparsh".into()),
            runtime_version: Some("1.74.1".into()),
            package_version: Some("0.1.0".into()),
            python_environment: None,
            stealth: false,
            previous_status: 7,
            previous_signal: None,
            previous_duration: Some(Duration::from_secs(3)),
            terminal_width: width,
            now: Some(LocalTime::from_utc_parts(2026, 9, 20, 5, 31, 46)),
            clock: None,
            jobs: 0,
            system: SystemSnapshot::default(),
        }
    }

    #[test]
    fn v1_layout_renders_rows_roles_and_width_without_changing_structure_for_theme() {
        let config = PromptConfig {
            v1_layout: Some(V1PromptLayout {
                name: "custom".into(),
                rows: vec![
                    V1PromptRow {
                        segments: vec![
                            V1PromptSegment {
                                kind: V1SegmentKind::Path,
                                text: String::new(),
                                role: V1ColorRole::Foreground,
                                visible: true,
                            },
                            V1PromptSegment {
                                kind: V1SegmentKind::Git,
                                text: String::new(),
                                role: V1ColorRole::Accent,
                                visible: true,
                            },
                            V1PromptSegment {
                                kind: V1SegmentKind::Literal,
                                text: "hidden".into(),
                                role: V1ColorRole::Muted,
                                visible: false,
                            },
                        ],
                        right_segments: vec![],
                        alignment: V1Alignment::Left,
                        separator: " | ".into(),
                    },
                    V1PromptRow {
                        segments: vec![V1PromptSegment {
                            kind: V1SegmentKind::Status,
                            text: String::new(),
                            role: V1ColorRole::Error,
                            visible: true,
                        }],
                        right_segments: vec![],
                        alignment: V1Alignment::Right,
                        separator: " ".into(),
                    },
                ],
                prompt_symbol: "❯".into(),
                continuation_symbol: "·".into(),
                spacing: 0,
                path_folding: V1PathFolding::Middle,
                icons: false,
                nerd_font: true,
                glyph_width: 1,
            }),
            ..PromptConfig::default()
        };
        let state = PromptState::new(Duration::from_secs(2));
        let plain = state.prompt(&data(24), &config, &Theme::plain());
        let colored = state.prompt(&data(24), &config, &Theme::colored());
        assert!(plain.left.contains("main"), "{}", plain.left);
        assert!(!plain.left.contains("hidden"));
        assert_eq!(plain.left.lines().count(), 2);
        assert!(plain.left.lines().all(|line| display_width(line) <= 24));
        assert_eq!(plain.left, super::strip_ansi_for_width(&colored.left));
        assert_eq!(
            plain.indicator,
            super::strip_ansi_for_width(&colored.indicator)
        );
        assert_eq!(plain.continuation, "· ");
    }

    #[test]
    fn v1_single_line_keeps_symbol_on_first_line_and_middle_fold_is_stable() {
        let config = PromptConfig {
            v1_layout: Some(V1PromptLayout {
                name: "custom".into(),
                rows: vec![V1PromptRow {
                    segments: vec![V1PromptSegment {
                        kind: V1SegmentKind::Path,
                        text: String::new(),
                        role: V1ColorRole::Foreground,
                        visible: true,
                    }],
                    right_segments: vec![],
                    alignment: V1Alignment::Left,
                    separator: " ".into(),
                }],
                prompt_symbol: "$".into(),
                continuation_symbol: ">".into(),
                spacing: 1,
                path_folding: V1PathFolding::Middle,
                icons: false,
                nerd_font: true,
                glyph_width: 1,
            }),
            ..PromptConfig::default()
        };
        let prompt =
            PromptState::new(Duration::from_secs(2)).prompt(&data(80), &config, &Theme::plain());
        assert_eq!(prompt.left, "~/…/crates/sparsh-core");
        assert_eq!(prompt.indicator, " $ ");
        assert!(!prompt.left.contains('\n'));
    }

    #[test]
    fn v1_two_region_presets_fit_and_keep_input_clear() {
        let segment = |kind, role| V1PromptSegment {
            kind,
            text: String::new(),
            role,
            visible: true,
        };
        let blank = || segment(V1SegmentKind::Literal, V1ColorRole::Foreground);
        let path = || segment(V1SegmentKind::Path, V1ColorRole::Accent);
        let git = || segment(V1SegmentKind::Git, V1ColorRole::Success);
        let status = || segment(V1SegmentKind::Status, V1ColorRole::Error);
        let duration = || segment(V1SegmentKind::Duration, V1ColorRole::Muted);
        for width in [40, 80, 120] {
            for dock in [false, true] {
                let rows = if dock {
                    vec![V1PromptRow {
                        segments: vec![blank()],
                        right_segments: vec![status(), duration(), path(), git()],
                        alignment: V1Alignment::Left,
                        separator: "  ".into(),
                    }]
                } else {
                    vec![
                        V1PromptRow {
                            segments: vec![path(), git()],
                            right_segments: vec![status(), duration()],
                            alignment: V1Alignment::Left,
                            separator: "  ".into(),
                        },
                        V1PromptRow {
                            segments: vec![blank()],
                            right_segments: vec![],
                            alignment: V1Alignment::Left,
                            separator: " ".into(),
                        },
                    ]
                };
                let config = PromptConfig {
                    v1_layout: Some(V1PromptLayout {
                        name: "custom".into(),
                        rows,
                        prompt_symbol: "❯".into(),
                        continuation_symbol: ">".into(),
                        spacing: 1,
                        path_folding: V1PathFolding::Middle,
                        icons: true,
                        nerd_font: true,
                        glyph_width: 1,
                    }),
                    ..PromptConfig::default()
                };
                let prompt = PromptState::new(Duration::from_secs(2)).prompt(
                    &data(width),
                    &config,
                    &Theme::plain(),
                );
                let resized = prompt.responsive_v1.as_ref().unwrap().at_width(40);
                if dock {
                    assert!(resized.right.starts_with("  "));
                    assert!(display_width(&resized.right) + display_width(&resized.indicator) < 40);
                } else {
                    assert_eq!(display_width(first_line(&resized)), 40);
                }
                let mut fallback = config.clone();
                fallback.v1_layout.as_mut().unwrap().nerd_font = false;
                let fallback_prompt = PromptState::new(Duration::from_secs(2)).prompt(
                    &data(width),
                    &fallback,
                    &Theme::plain(),
                );
                assert!(!fallback_prompt.left.contains(''));
                assert!(!fallback_prompt.right.contains(''));
                if dock {
                    let mut wide = config.clone();
                    wide.v1_layout.as_mut().unwrap().glyph_width = 2;
                    let wide_prompt = PromptState::new(Duration::from_secs(2)).prompt(
                        &data(width),
                        &wide,
                        &Theme::plain(),
                    );
                    assert!(!wide_prompt.right.contains(''));
                    assert!(
                        display_width(&wide_prompt.right) + display_width(&wide_prompt.indicator)
                            < width
                    );
                }
                assert!(prompt.indicator.contains('❯'));
                if dock {
                    assert!(prompt.left.is_empty());
                    assert!(prompt.right.contains("✕ 7"));
                    assert!(
                        display_width(&prompt.right) + display_width(&prompt.indicator) < width
                    );
                } else {
                    assert_eq!(prompt.left.split('\n').count(), 2);
                    assert_eq!(display_width(first_line(&prompt)), width);
                    assert!(first_line(&prompt).contains("✕ 7"));
                    assert!(prompt.right.is_empty());
                }
            }
        }
        assert_eq!(super::v1_duration(Duration::from_millis(42)), "42ms");
        assert_eq!(super::v1_duration(Duration::from_millis(4250)), "4.25s");
        assert_eq!(
            super::v1_duration(Duration::from_millis(3_728_000)),
            "1h 2m 8s"
        );
    }

    #[test]
    fn wide_prompt_shows_path_shape_git_counters_status_duration_and_time() {
        let prompt = PromptState::new(Duration::from_secs(2)).prompt(
            &data(160),
            &PromptConfig::default(),
            &Theme::plain(),
        );
        let first = prompt.left.lines().next().unwrap();

        assert!(
            first.contains("~/Projects/Rust/spar_dev/sparsh/crates/sparsh-core"),
            "{first}"
        );
        assert!(first.contains(" main"), "{first}");
        for token in ["+1", "~2", "?3", "!1", "↑4", "↓5", "✕ 7", "3s", "05:31:46"] {
            assert!(first.contains(token), "missing {token} in {first}");
        }
    }

    #[test]
    fn stealth_indicator_is_visible_only_while_enabled() {
        let state = PromptState::new(Duration::from_secs(2));
        let mut data = data(80);
        let normal = state.prompt(&data, &PromptConfig::default(), &Theme::plain());
        assert!(!normal.left.contains("stealth"));
        data.stealth = true;
        let private = state.prompt(&data, &PromptConfig::default(), &Theme::plain());
        assert!(private.left.contains("🔒 stealth "));
        assert!(private.left.lines().last().unwrap().contains("🔒 stealth"));
    }

    #[test]
    fn prompt_shows_project_icon_and_active_python_environment() {
        let mut data = data(160);
        data.projects = vec![ProjectKind::Python, ProjectKind::Rust];
        data.python_environment = Some(".venv".into());

        let prompt = PromptState::new(Duration::from_secs(2)).prompt(
            &data,
            &PromptConfig::default(),
            &Theme::plain(),
        );
        let first = prompt.left.lines().next().unwrap();

        assert!(first.contains(" .venv"), "{first}");
        assert!(first.contains(""), "{first}");
        assert_eq!(
            first.matches('').count(),
            1,
            "python icon should not be duplicated: {first}"
        );
    }

    #[test]
    fn narrow_prompt_really_drops_git_counters_and_stays_within_width() {
        let width = 28;
        let prompt = PromptState::new(Duration::from_secs(2)).prompt(
            &data(width),
            &PromptConfig::default(),
            &Theme::plain(),
        );
        let first = prompt.left.lines().next().unwrap();

        assert!(display_width(first) <= width, "{first:?} is too wide");
        assert!(
            !first.contains("+1"),
            "full git counters should be compacted: {first}"
        );
        assert!(
            first.contains("~/") || first.contains("~"),
            "path shape disappeared: {first}"
        );
    }

    #[test]
    fn default_config_output_is_unchanged_from_the_legacy_layout() {
        // Captured from the renderer before right-prompt slots existed.
        let prompt = PromptState::new(Duration::from_secs(2)).prompt(
            &data(160),
            &PromptConfig::default(),
            &Theme::plain(),
        );
        let first = first_line(&prompt);
        assert!(
            first.starts_with(
                "╭─ ~/Projects/Rust/spar_dev/sparsh/crates/sparsh-core  \u{e7a8} \u{e0a0} main +1 ~2 ?3 !1 ↑4 ↓5"
            ),
            "{first:?}"
        );
        assert!(first.ends_with("✕ 7  3s  05:31:46"), "{first:?}");
        assert_eq!(display_width(first), 160, "{first:?}");

        let narrow = PromptState::new(Duration::from_secs(2)).prompt(
            &data(28),
            &PromptConfig::default(),
            &Theme::plain(),
        );
        assert_eq!(
            first_line(&narrow),
            "╭─ ~/…/…/…/sparsh…  \u{e7a8} \u{e0a0} main"
        );
    }

    #[test]
    fn custom_slots_render_in_order_after_the_status() {
        let mut d = data(160);
        d.system.host = Some("arch.local".into());
        let config = config_with([slot("{host}"), slot("mid"), slot("{date:%d %b}")], " | ");
        let prompt = PromptState::new(Duration::from_secs(2)).prompt(&d, &config, &Theme::plain());
        let first = first_line(&prompt);
        assert!(first.ends_with("✕ 7 | arch | mid | 20 Sep"), "{first:?}");
    }

    #[test]
    fn hidden_slots_leave_no_separator_gaps_or_stray_glyphs() {
        let config = config_with([slot("  {jobs}"), slot("mid"), None], " | ");
        let mut d = data(160);
        d.previous_status = 0;
        let prompt = PromptState::new(Duration::from_secs(2)).prompt(&d, &config, &Theme::plain());
        let first = first_line(&prompt);
        assert!(first.ends_with("  mid"), "{first:?}");
        assert!(!first.contains(" | "), "{first:?}");
        assert!(!first.contains("\u{f303}"), "{first:?}");
    }

    #[test]
    fn broken_slot_renders_a_red_marker_in_place_and_others_render() {
        let config = config_with(
            [
                slot("one"),
                Some(SlotConfig::Broken {
                    message: "unknown widget 'cpuu'".into(),
                }),
                slot("three"),
            ],
            " ",
        );
        let mut d = data(160);
        d.previous_status = 0;
        let plain = PromptState::new(Duration::from_secs(2)).prompt(&d, &config, &Theme::plain());
        assert!(
            first_line(&plain).ends_with("one ✕ slot2 three"),
            "{:?}",
            first_line(&plain)
        );
        assert!(
            !plain.left.contains('\u{1b}'),
            "plain theme must not emit escapes"
        );

        let colored =
            PromptState::new(Duration::from_secs(2)).prompt(&d, &config, &Theme::colored());
        let marker = Theme::colored().paint(SemanticRole::Failure, "✕ slot2");
        assert!(colored.left.contains(&marker), "{:?}", colored.left);
    }

    #[test]
    fn width_pressure_sheds_slot3_then_slot2_then_slot1_then_status_and_never_overflows() {
        let config = config_with([slot("AAAA"), slot("BBBB"), slot("CCCC")], "  ");
        for width in [120usize, 60, 30, 12] {
            let prompt = PromptState::new(Duration::from_secs(2)).prompt(
                &data(width),
                &config,
                &Theme::plain(),
            );
            assert!(
                display_width(first_line(&prompt)) <= width,
                "width {width}: {:?}",
                first_line(&prompt)
            );
        }
        // Shrink one column at a time: whatever survives is always a prefix of
        // the full right block (status, slot1, slot2, slot3), never a suffix.
        let full = "✕ 7  AAAA  BBBB  CCCC";
        for width in 12..=120 {
            let prompt = PromptState::new(Duration::from_secs(2)).prompt(
                &data(width),
                &config,
                &Theme::plain(),
            );
            let first = first_line(&prompt);
            let survivors: Vec<&str> = ["✕ 7", "AAAA", "BBBB", "CCCC"]
                .into_iter()
                .filter(|token| first.contains(token))
                .collect();
            let expected: Vec<&str> = ["✕ 7", "AAAA", "BBBB", "CCCC"]
                .into_iter()
                .take(survivors.len())
                .collect();
            assert_eq!(
                survivors, expected,
                "width {width}: {first:?} (full block {full:?})"
            );
        }
    }

    #[test]
    fn glyph_width_two_reserves_an_extra_cell_per_glyph() {
        let mut one = config_with([slot("\u{f303}"), None, None], "  ");
        one.right.glyph_width = 1;
        let mut two = one.clone();
        two.right.glyph_width = 2;
        let mut d = data(160);
        d.previous_status = 0;
        let p1 = PromptState::new(Duration::from_secs(2)).prompt(&d, &one, &Theme::plain());
        let p2 = PromptState::new(Duration::from_secs(2)).prompt(&d, &two, &Theme::plain());
        // Same terminal width; a wide glyph needs one fewer padding space so the
        // line still ends at the terminal edge.
        let (a, b) = (first_line(&p1).to_string(), first_line(&p2).to_string());
        let pad = |line: &str| line.matches(' ').count();
        assert_eq!(pad(&a), pad(&b) + 1, "{a:?} vs {b:?}");
    }

    #[test]
    fn slot_color_and_thresholds_take_precedence_over_role_colors() {
        use sparsh_core::ColorSpec;
        let config = config_with(
            [
                Some(SlotConfig::Ok(SlotSpec {
                    template: Template::parse("{cpu}%").unwrap(),
                    color: Some(ColorSpec::Indexed(6)),
                    style: TextStyle::default(),
                })),
                None,
                None,
            ],
            "  ",
        );
        let mut calm = data(160);
        calm.previous_status = 0;
        calm.system.cpu_busy = Some(10.0);
        let mut hot = data(160);
        hot.previous_status = 0;
        hot.system.cpu_busy = Some(95.0);
        let t = Theme::colored();
        let calm_line = PromptState::new(Duration::from_secs(2)).prompt(&calm, &config, &t);
        let hot_line = PromptState::new(Duration::from_secs(2)).prompt(&hot, &config, &t);
        assert!(
            calm_line.left.contains(&t.paint_spec(
                Some(ColorSpec::Indexed(6)),
                TextStyle::default(),
                "10"
            )),
            "{:?}",
            calm_line.left
        );
        assert!(
            hot_line
                .left
                .contains(&t.paint(SemanticRole::Failure, "95")),
            "critical level overrides the slot color: {:?}",
            hot_line.left
        );
    }
}
