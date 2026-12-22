//! Structured prompt rendering shared by native SPA modules and themes.

use sparsh_core::{ColorSpec, TextStyle};
use unicode_segmentation::UnicodeSegmentation;

use crate::prompt::strip_ansi_for_width;
use crate::theme::Theme;
use crate::width::display_width;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Segment {
    pub text: String,
    pub icon: Option<String>,
    pub ascii_icon: Option<String>,
    pub foreground: Option<ColorSpec>,
    pub background: Option<ColorSpec>,
    pub style: TextStyle,
    pub visible: bool,
    pub separator: String,
    pub fill: bool,
    /// Added inside both sides of the text; painted with the segment's own colours.
    pub pad: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    pub left: Vec<Vec<Segment>>,
    pub right: Vec<Segment>,
    pub continuation: Vec<Segment>,
    /// Caps around the first left line: `(text, fallback)` painted with the neighbouring segment background.
    pub start: String,
    pub end: String,
}

/// Painted prompt markers: the ordinary one, the one after a failed command, and the vi normal-mode one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Markers {
    pub insert: String,
    pub failure: String,
    pub normal: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rendered {
    pub left: String,
    pub right: String,
    pub continuation: String,
}

impl Rendered {
    pub(crate) fn for_editor(mut self, width: usize) -> Self {
        if !self.right.is_empty() {
            let end = self.left.find('\n').unwrap_or(self.left.len());
            let left_width = display_width(&strip_ansi_for_width(&self.left[..end]));
            let right_width = display_width(&strip_ansi_for_width(&self.right));
            if left_width + right_width < width {
                let gap = width - left_width - right_width - 1;
                self.left
                    .insert_str(end, &format!("{}{}", " ".repeat(gap), self.right));
            }
            // Reedline's right prompt can overlap its editable row after redraws.
            self.right.clear();
        }
        self
    }
}

pub fn format_timings(timings: &[sparsh_core::NativePromptTiming]) -> String {
    if timings.is_empty() {
        return "prompt: no native modules ran\n".into();
    }
    let mut out = String::new();
    for timing in timings {
        out.push_str(&format!(
            "{}: {:.3} ms{} (match: {}, detect: {:.3} ms, callback: {:.3} ms, render: {:.3} ms, segments: {}){}\n",
            timing.module,
            timing.elapsed.as_secs_f64() * 1_000.0,
            if timing.cached { " (cached)" } else { "" },
            if timing.matched { "yes" } else { "no" },
            timing.detection.as_secs_f64() * 1_000.0,
            timing.callback.as_secs_f64() * 1_000.0,
            timing.rendering.as_secs_f64() * 1_000.0,
            timing.segments,
            timing.error.as_ref().map(|error| format!(" ({error})")).unwrap_or_default(),
        ));
    }
    out
}

pub fn render_output(
    output: &sparsh_core::NativePromptOutput,
    theme: &Theme,
    width: usize,
    ascii: bool,
) -> Result<(Rendered, String), String> {
    render_output_with(output, theme, width, ascii)
        .map(|(rendered, markers)| (rendered, markers.insert))
}

/// Foreground, background and text style of a theme style id, with the theme defaults underneath.
fn style_parts(
    prompt_theme: &sparsh_core::NativePromptTheme,
    id: Option<&String>,
) -> Result<(Option<ColorSpec>, Option<ColorSpec>, TextStyle), String> {
    let style = id.and_then(|id| prompt_theme.styles.get(id));
    let color = |own: Option<&String>, default: Option<&String>| {
        own.or(default)
            .map(|name| sparsh_core::parse_color(name))
            .transpose()
    };
    Ok((
        color(
            style.and_then(|style| style.foreground.as_ref()),
            prompt_theme.foreground.as_ref(),
        )?,
        color(style.and_then(|style| style.background.as_ref()), None)?,
        TextStyle {
            bold: style.and_then(|style| style.bold).unwrap_or(false),
            dim: style.and_then(|style| style.dim).unwrap_or(false),
            italic: style.and_then(|style| style.italic).unwrap_or(false),
            underline: style.and_then(|style| style.underline).unwrap_or(false),
        },
    ))
}

pub fn render_output_with(
    output: &sparsh_core::NativePromptOutput,
    theme: &Theme,
    width: usize,
    ascii: bool,
) -> Result<(Rendered, Markers), String> {
    let prompt_theme = &output.theme;
    let prompt_layout = &output.layout;
    // Powerline glyphs need a patched font: plain ASCII output drops the caps and separates with a space.
    let separator: &str = if ascii { " " } else { &prompt_layout.separator };
    let (left_start, left_end) = if ascii {
        ("", "")
    } else {
        (
            prompt_layout.left_start.as_str(),
            prompt_layout.left_end.as_str(),
        )
    };
    let mut segments = Vec::new();
    for source in &output.segments {
        let named_style = source
            .style
            .as_ref()
            .and_then(|id| prompt_theme.styles.get(id));
        let foreground = source
            .foreground
            .as_ref()
            .or_else(|| named_style.and_then(|style| style.foreground.as_ref()))
            .or(prompt_theme.foreground.as_ref())
            .map(|name| sparsh_core::parse_color(name))
            .transpose()?;
        let background = source
            .background
            .as_ref()
            .or_else(|| named_style.and_then(|style| style.background.as_ref()))
            .or(prompt_theme.background.as_ref())
            .map(|name| sparsh_core::parse_color(name))
            .transpose()?;
        segments.push((
            source.module.as_str(),
            Segment {
                text: source.text.clone(),
                icon: if ascii {
                    source.icon.clone()
                } else {
                    match source
                        .style
                        .as_ref()
                        .and_then(|id| prompt_layout.icons.get(id))
                    {
                        Some(icon) if icon.is_empty() => None,
                        Some(icon) => Some(icon.clone()),
                        None => source.icon.clone(),
                    }
                },
                ascii_icon: source.ascii_icon.clone(),
                foreground,
                background,
                style: TextStyle {
                    bold: source.bold || named_style.and_then(|style| style.bold).unwrap_or(false),
                    dim: source.dim || named_style.and_then(|style| style.dim).unwrap_or(false),
                    italic: source.italic
                        || named_style.and_then(|style| style.italic).unwrap_or(false),
                    underline: source.underline
                        || named_style
                            .and_then(|style| style.underline)
                            .unwrap_or(false),
                },
                visible: true,
                separator: String::new(),
                fill: false,
                pad: String::new(),
            },
        ));
    }
    if !prompt_layout.segment_padding.is_empty() {
        for (_, segment) in &mut segments {
            if segment.background.is_some() {
                segment.pad = prompt_layout.segment_padding.clone();
            }
        }
    }
    let paint_marker = |text: &str, style: Option<&String>| -> Result<String, String> {
        let (foreground, background, text_style) = style_parts(prompt_theme, style)?;
        Ok(theme.paint_segment(foreground, background, text_style, text))
    };
    let markers = Markers {
        insert: paint_marker(&prompt_layout.marker, prompt_layout.marker_style.as_ref())?,
        failure: paint_marker(
            prompt_layout
                .marker_failure
                .as_ref()
                .unwrap_or(&prompt_layout.marker),
            prompt_layout
                .marker_failure_style
                .as_ref()
                .or(prompt_layout.marker_style.as_ref()),
        )?,
        normal: paint_marker(
            prompt_layout
                .marker_normal
                .as_ref()
                .unwrap_or(&prompt_layout.marker),
            prompt_layout
                .marker_normal_style
                .as_ref()
                .or(prompt_layout.marker_style.as_ref()),
        )?,
    };
    let (continuation_foreground, continuation_background, continuation_style) =
        style_parts(prompt_theme, prompt_layout.continuation_style.as_ref())?;
    let continuation = Segment {
        text: prompt_layout.continuation.clone(),
        foreground: continuation_foreground.filter(|_| prompt_layout.continuation_style.is_some()),
        background: continuation_background,
        style: continuation_style,
        visible: true,
        ..Segment::default()
    };
    let layout = if prompt_layout.layout.is_empty() {
        let mut left = Vec::new();
        let mut right = Vec::new();
        for (module, mut segment) in segments {
            let side = if prompt_layout
                .right_modules
                .iter()
                .any(|name| name == module)
            {
                &mut right
            } else {
                &mut left
            };
            if !side.is_empty() {
                segment.separator = separator.to_owned();
            }
            side.push(segment);
        }
        Layout {
            left: if prompt_layout.multiline {
                vec![left, vec![]]
            } else {
                vec![left]
            },
            right,
            continuation: vec![continuation],
            start: left_start.to_owned(),
            end: left_end.to_owned(),
        }
    } else {
        let mut layout =
            layout_from_nodes(prompt_theme, prompt_layout, &segments, width, separator)?;
        if layout.continuation.is_empty() {
            layout.continuation.push(continuation);
        }
        layout.start = left_start.to_owned();
        layout.end = left_end.to_owned();
        layout
    };
    Ok((
        render_with_marker(
            &layout,
            theme,
            width,
            display_width(&prompt_layout.marker)
                .max(
                    prompt_layout
                        .marker_failure
                        .as_deref()
                        .map_or(0, display_width),
                )
                .max(
                    prompt_layout
                        .marker_normal
                        .as_deref()
                        .map_or(0, display_width),
                ),
            ascii,
        ),
        markers,
    ))
}

/// Apply a generated shell palette to native prompt roles when the prompt
/// inherits the shell theme. Explicit per-prompt themes bypass this call.
pub(crate) fn apply_generated_theme(
    output: &mut sparsh_core::NativePromptOutput,
    generated: &sparsh_core::ThemeLayer,
    config: &sparsh_core::ThemeLayer,
) {
    use sparsh_core::{PaletteKey as P, ThemeColor, ThemeRole as R};

    let color_text = |color: sparsh_core::ColorSpec| match color {
        sparsh_core::ColorSpec::Indexed(index) => index.to_string(),
        sparsh_core::ColorSpec::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
    };
    let mut palette = config.palette.clone();
    palette.extend(generated.palette.iter().map(|(key, color)| (*key, *color)));
    if let Some(color) = generated.palette.get(&P::Text) {
        output.theme.foreground = Some(color_text(*color));
    }
    for (id, style) in &mut output.theme.styles {
        let role = match id.as_str() {
            "directory" | "directory.anchor" | "directory.home" => Some(R::Cwd),
            "git.branch" | "git" => Some(R::GitBranch),
            "git.dirty" => Some(R::GitDirty),
            "git.clean" => Some(R::GitClean),
            "git.staged" => Some(R::GitStaged),
            "git.modified" => Some(R::GitModified),
            "git.untracked" => Some(R::GitUntracked),
            "git.conflicted" => Some(R::GitConflict),
            "git.ahead" => Some(R::GitAhead),
            "git.behind" => Some(R::GitBehind),
            "time" => Some(R::Time),
            "duration" => Some(R::Duration),
            "status.success" => Some(R::Success),
            "status.error" | "marker.failure" => Some(R::Failure),
            "marker" | "marker.normal" | "editor.mode" => Some(R::PromptMarker),
            _ => None,
        };
        let key = role.map(R::palette_key).or_else(|| match id.as_str() {
            "jobs" | "git.stash" => Some(P::Info),
            "os" | "extra" | "time" | "continuation" | "language.label" | "package.label" => {
                Some(P::Muted)
            }
            "package" | "package.mark" => Some(P::Warning),
            "user" | "hostname" => Some(P::Text),
            "language" => Some(P::Success),
            name if name.starts_with("language.") => Some(P::Success),
            name if name.starts_with("cloud.") || name.starts_with("infrastructure.") => {
                Some(P::Info)
            }
            _ => None,
        });
        if let Some(color) = key.and_then(|key| generated.palette.get(&key)) {
            style.foreground = Some(color_text(*color));
        }
        if let Some(spec) = role.and_then(|role| generated.roles.get(&role)) {
            let resolve = |color: ThemeColor| match color {
                ThemeColor::Literal(color) => Some(color),
                ThemeColor::Palette(key) => palette.get(&key).copied(),
            };
            if let Some(color) = spec.foreground.and_then(resolve) {
                style.foreground = Some(color_text(color));
            }
            if let Some(color) = spec.background.and_then(resolve) {
                style.background = Some(color_text(color));
            }
            if let Some(value) = spec.bold {
                style.bold = Some(value);
            }
            if let Some(value) = spec.dim {
                style.dim = Some(value);
            }
            if let Some(value) = spec.italic {
                style.italic = Some(value);
            }
            if let Some(value) = spec.underline {
                style.underline = Some(value);
            }
        }
    }
}

/// A segment drawn from a theme style: its colours, text style and (for slots) the empty-slot text.
fn styled_segment(
    prompt_theme: &sparsh_core::NativePromptTheme,
    prompt_layout: &sparsh_core::NativePromptLayout,
    style: &str,
    text: String,
) -> Result<Segment, String> {
    // A style the active theme does not define draws with the theme defaults, so a theme can be swapped under
    // any profile: only an unknown id is ignored, never an error.
    let id =
        (!style.is_empty() && prompt_theme.styles.contains_key(style)).then(|| style.to_owned());
    let (foreground, background, text_style) = style_parts(prompt_theme, id.as_ref())?;
    Ok(Segment {
        text,
        icon: prompt_layout
            .icons
            .get(style)
            .filter(|icon| !icon.is_empty())
            .cloned(),
        foreground,
        background,
        style: text_style,
        visible: true,
        pad: if background.is_some() {
            prompt_layout.segment_padding.clone()
        } else {
            String::new()
        },
        ..Segment::default()
    })
}

fn layout_from_nodes(
    prompt_theme: &sparsh_core::NativePromptTheme,
    prompt_layout: &sparsh_core::NativePromptLayout,
    segments: &[(&str, Segment)],
    width: usize,
    separator: &str,
) -> Result<Layout, String> {
    let nodes = &prompt_layout.layout;
    let mut fragments: Vec<Vec<Vec<Segment>>> = Vec::with_capacity(nodes.len());
    for (index, node) in nodes.iter().enumerate() {
        if node.children.iter().any(|child| *child >= index) {
            return Err(format!("prompt layout node {index} has an invalid child"));
        }
        let mut lines = vec![Vec::new()];
        match node.kind.as_str() {
            "module" => lines[0].extend(
                segments
                    .iter()
                    .filter(|(module, _)| *module == node.value)
                    .map(|(_, segment)| segment.clone()),
            ),
            "text" | "separator" if !node.style.is_empty() => lines[0].push(styled_segment(
                prompt_theme,
                prompt_layout,
                &node.style,
                node.value.clone(),
            )?),
            "text" | "separator" => lines[0].push(Segment {
                text: node.value.clone(),
                visible: true,
                ..Segment::default()
            }),
            "slot" => {
                let found: Vec<Segment> = segments
                    .iter()
                    .filter(|(module, _)| *module == node.value)
                    .map(|(_, segment)| segment.clone())
                    .collect();
                if found.is_empty() {
                    // an empty segment keeps the slot's background so the separators around it still draw
                    let mut empty =
                        styled_segment(prompt_theme, prompt_layout, &node.style, String::new())?;
                    empty.pad = String::new();
                    empty.icon = None;
                    lines[0].push(empty);
                } else {
                    lines[0].extend(found);
                }
            }
            "spacer" => lines[0].push(Segment {
                text: " ".repeat(node.value.parse::<usize>().unwrap_or(1).min(width)),
                visible: true,
                ..Segment::default()
            }),
            "fill" => lines[0].push(Segment {
                text: node.value.clone(),
                visible: true,
                fill: true,
                ..Segment::default()
            }),
            "lineBreak" => lines.push(Vec::new()),
            "conditional" if !segments.iter().any(|(module, _)| *module == node.value) => {}
            "row" | "left" | "right" | "continuation" | "conditional" | "column" => {
                for (position, child) in node.children.iter().enumerate() {
                    if node.kind == "column" {
                        if position == 0 {
                            lines = fragments[*child].clone();
                        } else {
                            lines.extend(fragments[*child].clone());
                        }
                    } else {
                        let mut child_lines = fragments[*child].clone().into_iter();
                        if let Some(mut first) = child_lines.next() {
                            if !lines.last().unwrap().is_empty()
                                && node.kind == "row"
                                && matches!(nodes[*child].kind.as_str(), "module" | "slot")
                            {
                                if let Some(segment) = first.first_mut() {
                                    if segment.separator.is_empty() {
                                        segment.separator = separator.to_owned();
                                    }
                                }
                            }
                            lines.last_mut().unwrap().extend(first);
                        }
                        lines.extend(child_lines);
                    }
                }
            }
            other => return Err(format!("unknown prompt layout component '{other}'")),
        }
        fragments.push(lines);
    }
    let mut layout = Layout::default();
    let mut stack = vec![nodes.len() - 1];
    let mut placed = false;
    while let Some(index) = stack.pop() {
        let node = &nodes[index];
        match node.kind.as_str() {
            "left" => {
                layout.left.extend(fragments[index].clone());
                placed = true;
            }
            "right" => {
                if fragments[index].len() != 1 {
                    return Err("right prompt layout must occupy one line".into());
                }
                layout.right.extend(fragments[index][0].clone());
                placed = true;
            }
            "continuation" => {
                if fragments[index].len() != 1 {
                    return Err("continuation prompt layout must occupy one line".into());
                }
                layout.continuation.extend(fragments[index][0].clone());
                placed = true;
            }
            "conditional" if !segments.iter().any(|(module, _)| *module == node.value) => {}
            _ => stack.extend(node.children.iter().rev().copied()),
        }
    }
    if !placed {
        layout.left = fragments.last().cloned().unwrap_or_default();
    }
    if layout.left.is_empty() {
        layout.left.push(Vec::new());
    }
    Ok(layout)
}

pub fn render(layout: &Layout, theme: &Theme, width: usize, ascii: bool) -> Rendered {
    render_with_marker(layout, theme, width, 0, ascii)
}

fn render_with_marker(
    layout: &Layout,
    theme: &Theme,
    width: usize,
    marker_width: usize,
    ascii: bool,
) -> Rendered {
    let mut left_lines = Vec::new();
    let mut first_width = 0;
    for (index, line) in layout.left.iter().enumerate() {
        let line_budget = if index + 1 == layout.left.len() {
            width.saturating_sub(marker_width)
        } else {
            width
        };
        let cap_width = if index == 0 && !line.is_empty() {
            display_width(&layout.start) + display_width(&layout.end)
        } else {
            0
        };
        // Too narrow: drop whole trailing segments (time, then language, ...) instead of cutting one in half.
        let mut kept: &[Segment] = line;
        while kept.len() > 1
            && !kept.iter().any(|segment| segment.fill)
            && render_line(kept, theme, 4096, ascii).1 + cap_width > line_budget
        {
            kept = &kept[..kept.len() - 1];
        }
        let (mut rendered, mut line_width) =
            render_line(kept, theme, line_budget.saturating_sub(cap_width), ascii);
        let line = kept;
        if index == 0 {
            let background =
                |segment: Option<&Segment>| segment.and_then(|segment| segment.background);
            let mut visible = line.iter().filter(|segment| segment.visible);
            let first = visible.next();
            let last = visible.next_back().or(first);
            if !layout.start.is_empty() && first.is_some() {
                let cap = theme.paint_segment(
                    background(first),
                    None,
                    TextStyle::default(),
                    &layout.start,
                );
                rendered = format!("{cap}{rendered}");
                line_width += display_width(&layout.start);
            }
            if !layout.end.is_empty() && last.is_some() {
                let cap =
                    theme.paint_segment(background(last), None, TextStyle::default(), &layout.end);
                rendered.push_str(&cap);
                line_width += display_width(&layout.end);
            }
            first_width = line_width;
        }
        left_lines.push(rendered);
    }
    let (right, right_width) = render_line(&layout.right, theme, width, ascii);
    let right = if first_width + right_width < width {
        right
    } else {
        String::new()
    };
    let continuation = render_line(&layout.continuation, theme, width, ascii).0;
    // Keep the editable row clear of right modules. Reedline ignores a trailing
    // empty line when sizing the prompt, so make it a visible zero-width line.
    let mut left = left_lines.join("\n");
    if !right.is_empty() && !left.contains('\n') {
        left.push('\n');
    }
    if !right.is_empty() && left.ends_with('\n') {
        left.push('\u{200b}');
    }
    Rendered {
        left,
        right,
        continuation,
    }
}

fn render_line(segments: &[Segment], theme: &Theme, width: usize, ascii: bool) -> (String, usize) {
    let mut output = String::new();
    let mut used: usize = 0;
    let mut previous_background = None;
    for (index, segment) in segments
        .iter()
        .enumerate()
        .filter(|(_, segment)| segment.visible)
    {
        let icon = if ascii {
            segment.ascii_icon.as_deref().or(segment.icon.as_deref())
        } else {
            segment.icon.as_deref().or(segment.ascii_icon.as_deref())
        };
        let text = match icon {
            Some(icon) if !segment.text.is_empty() => format!("{icon} {}", segment.text),
            Some(icon) => icon.to_string(),
            None => segment.text.clone(),
        };
        let text = if segment.pad.is_empty() || text.is_empty() {
            text
        } else {
            format!("{pad}{text}{pad}", pad = segment.pad)
        };
        let text = if segment.fill {
            // shortcut: first fill consumes remaining width; split width when multiple fills are needed.
            let later_width: usize = segments[index + 1..]
                .iter()
                .filter(|item| item.visible && !item.fill)
                .map(|item| {
                    let icon = if ascii {
                        item.ascii_icon.as_deref().or(item.icon.as_deref())
                    } else {
                        item.icon.as_deref().or(item.ascii_icon.as_deref())
                    };
                    display_width(&item.separator)
                        + display_width(&item.text)
                        + icon.map_or(0, |icon| {
                            display_width(icon) + usize::from(!item.text.is_empty())
                        })
                })
                .sum();
            let available = width.saturating_sub(used.saturating_add(later_width));
            let pattern = if text.is_empty() { " " } else { &text };
            let pattern_width = display_width(pattern);
            if let Some(repetitions) = available.checked_div(pattern_width) {
                format!(
                    "{}{}",
                    pattern.repeat(repetitions),
                    " ".repeat(available % pattern_width)
                )
            } else {
                " ".repeat(available)
            }
        } else {
            text
        };
        let remaining = width.saturating_sub(used);
        if remaining == 0 {
            break;
        }
        let separator = clip(&segment.separator, remaining);
        used += display_width(&separator);
        if let Some(background) = previous_background {
            output.push_str(&theme.paint_segment(
                Some(background),
                segment.background,
                TextStyle::default(),
                &separator,
            ));
        } else {
            output.push_str(&separator);
        }
        let text = clip(&text, width.saturating_sub(used));
        used += display_width(&text);
        output.push_str(&theme.paint_segment(
            segment.foreground,
            segment.background,
            segment.style,
            &text,
        ));
        previous_background = segment.background;
    }
    (output, used)
}

fn clip(text: &str, width: usize) -> String {
    let mut used = 0;
    text.graphemes(true)
        .take_while(|grapheme| {
            let next = used + display_width(grapheme);
            if next > width {
                false
            } else {
                used = next;
                true
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_palette_recolors_native_roles() {
        let mut output = sparsh_core::NativePromptOutput::default();
        for id in ["directory", "time", "language", "custom.user"] {
            output.theme.styles.insert(
                id.into(),
                sparsh_core::NativePromptStyle {
                    foreground: Some("white".into()),
                    ..Default::default()
                },
            );
        }
        let mut generated = sparsh_core::ThemeLayer::default();
        generated.palette.insert(
            sparsh_core::PaletteKey::Accent,
            ColorSpec::Rgb(0x12, 0x34, 0x56),
        );
        generated.palette.insert(
            sparsh_core::PaletteKey::Info,
            ColorSpec::Rgb(0x78, 0x9a, 0xbc),
        );
        generated.palette.insert(
            sparsh_core::PaletteKey::Success,
            ColorSpec::Rgb(0x20, 0x40, 0x60),
        );
        apply_generated_theme(&mut output, &generated, &sparsh_core::ThemeLayer::default());
        assert_eq!(
            output.theme.styles["directory"].foreground.as_deref(),
            Some("#123456")
        );
        assert_eq!(
            output.theme.styles["time"].foreground.as_deref(),
            Some("#789abc")
        );
        assert_eq!(
            output.theme.styles["language"].foreground.as_deref(),
            Some("#204060")
        );
        assert_eq!(
            output.theme.styles["custom.user"].foreground.as_deref(),
            Some("white")
        );
    }

    fn segment(text: &str) -> Segment {
        Segment {
            text: text.into(),
            visible: true,
            ..Segment::default()
        }
    }

    #[test]
    fn fill_layout_uses_remaining_width_without_displacing_later_text() {
        let output = sparsh_core::NativePromptOutput {
            layout: sparsh_core::NativePromptLayout {
                marker: ">".into(),
                layout: vec![
                    sparsh_core::NativePromptLayoutNode {
                        kind: "text".into(),
                        value: "A".into(),
                        children: vec![],
                        style: String::new(),
                    },
                    sparsh_core::NativePromptLayoutNode {
                        kind: "fill".into(),
                        value: ".".into(),
                        children: vec![],
                        style: String::new(),
                    },
                    sparsh_core::NativePromptLayoutNode {
                        kind: "text".into(),
                        value: "B".into(),
                        children: vec![],
                        style: String::new(),
                    },
                    sparsh_core::NativePromptLayoutNode {
                        kind: "row".into(),
                        value: String::new(),
                        children: vec![0, 1, 2],
                        style: String::new(),
                    },
                ],
                ..Default::default()
            },
            ..Default::default()
        };
        let (rendered, _) = render_output(&output, &Theme::plain(), 6, true).unwrap();
        assert_eq!(rendered.left, "A...B");
    }

    #[test]
    fn clips_whole_graphemes_and_drops_colliding_right_prompt() {
        let layout = Layout {
            left: vec![vec![segment("e\u{301}中")]],
            right: vec![segment("right")],
            continuation: vec![],
            ..Layout::default()
        };
        let rendered = render(&layout, &Theme::plain(), 4, false);
        assert_eq!(rendered.left, "e\u{301}中");
        assert_eq!(rendered.right, "");
        assert_eq!(render(&layout, &Theme::plain(), 2, false).left, "e\u{301}");
    }

    #[test]
    fn theme_routes_modules_right_and_moves_input_to_next_line() {
        let output = sparsh_core::NativePromptOutput {
            segments: vec![
                sparsh_core::NativePromptSegment {
                    module: "left".into(),
                    text: "cwd".into(),
                    ..Default::default()
                },
                sparsh_core::NativePromptSegment {
                    module: "right".into(),
                    text: "clock".into(),
                    ..Default::default()
                },
            ],
            layout: sparsh_core::NativePromptLayout {
                marker: "> ".into(),
                continuation: "... ".into(),
                right_modules: vec!["right".into()],
                multiline: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let (rendered, marker) = render_output(&output, &Theme::plain(), 40, false).unwrap();
        assert_eq!(rendered.left, "cwd\n\u{200b}");
        assert_eq!(rendered.right, "clock");
        assert_eq!(marker, "> ");
        assert_eq!(rendered.continuation, "... ");
    }

    #[test]
    fn semantic_style_sets_segment_color_and_falls_back_when_missing() {
        let mut styles = std::collections::HashMap::new();
        styles.insert(
            "language.rust".into(),
            sparsh_core::NativePromptStyle {
                foreground: Some("green".into()),
                bold: Some(true),
                ..Default::default()
            },
        );
        let output = sparsh_core::NativePromptOutput {
            segments: vec![sparsh_core::NativePromptSegment {
                text: "1.99".into(),
                style: Some("language.rust".into()),
                ..Default::default()
            }],
            theme: sparsh_core::NativePromptTheme {
                styles,
                foreground: Some("red".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        let theme = Theme::colored();
        let (rendered, _) = render_output(&output, &theme, 80, false).unwrap();
        assert!(rendered.left.contains(&theme.paint_segment(
            Some(ColorSpec::Indexed(2)),
            None,
            TextStyle {
                bold: true,
                ..Default::default()
            },
            "1.99"
        )));
        let mut missing = output;
        missing.segments[0].style = Some("community.unknown".into());
        let (rendered, _) = render_output(&missing, &theme, 80, false).unwrap();
        assert!(rendered.left.contains(&theme.paint_segment(
            Some(ColorSpec::Indexed(1)),
            None,
            TextStyle::default(),
            "1.99"
        )));
    }

    fn powerline_output() -> sparsh_core::NativePromptOutput {
        let mut styles = std::collections::HashMap::new();
        styles.insert(
            "a".to_string(),
            sparsh_core::NativePromptStyle {
                background: Some("red".into()),
                ..Default::default()
            },
        );
        styles.insert(
            "slot".to_string(),
            sparsh_core::NativePromptStyle {
                background: Some("green".into()),
                ..Default::default()
            },
        );
        styles.insert(
            "bad".to_string(),
            sparsh_core::NativePromptStyle {
                foreground: Some("red".into()),
                ..Default::default()
            },
        );
        let node = |kind: &str, value: &str, style: &str, children: Vec<usize>| {
            sparsh_core::NativePromptLayoutNode {
                kind: kind.into(),
                value: value.into(),
                children,
                style: style.into(),
            }
        };
        sparsh_core::NativePromptOutput {
            segments: vec![sparsh_core::NativePromptSegment {
                module: "m1".into(),
                text: "A".into(),
                style: Some("a".into()),
                ..Default::default()
            }],
            theme: sparsh_core::NativePromptTheme {
                styles,
                ..Default::default()
            },
            layout: sparsh_core::NativePromptLayout {
                separator: "|".into(),
                icons: std::collections::HashMap::from([("a".into(), "I".into())]),
                marker: ">".into(),
                marker_failure: Some("x".into()),
                marker_failure_style: Some("bad".into()),
                marker_normal: Some("n".into()),
                left_start: "(".into(),
                left_end: ")".into(),
                segment_padding: " ".into(),
                layout: vec![
                    node("module", "m1", "", vec![]),
                    node("slot", "m2", "slot", vec![]),
                    node("row", "", "", vec![0, 1]),
                ],
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn caps_padding_slots_and_markers_follow_the_layout() {
        let output = powerline_output();
        let (rendered, markers) = render_output_with(&output, &Theme::plain(), 80, false).unwrap();
        // start cap, padded icon+text, separator before the empty slot, end cap; the empty slot draws no icon
        assert_eq!(rendered.left, "( I A |)");
        assert_eq!(
            (
                markers.insert.as_str(),
                markers.failure.as_str(),
                markers.normal.as_str()
            ),
            (">", "x", "n")
        );
        let colored = Theme::colored();
        let (rendered, markers) = render_output_with(&output, &colored, 80, false).unwrap();
        assert!(rendered.left.starts_with(&colored.paint_segment(
            Some(ColorSpec::Indexed(1)),
            None,
            TextStyle::default(),
            "("
        )));
        assert!(rendered.left.ends_with(&colored.paint_segment(
            Some(ColorSpec::Indexed(2)),
            None,
            TextStyle::default(),
            ")"
        )));
        assert_eq!(
            markers.failure,
            colored.paint_segment(Some(ColorSpec::Indexed(1)), None, TextStyle::default(), "x")
        );
    }

    #[test]
    fn narrow_width_drops_trailing_segments_whole_and_keeps_the_caps() {
        let mut one = segment("alpha");
        one.background = Some(ColorSpec::Indexed(1));
        let mut two = segment("beta");
        two.background = Some(ColorSpec::Indexed(2));
        two.separator = "|".into();
        let layout = Layout {
            left: vec![vec![one, two]],
            start: "(".into(),
            end: ")".into(),
            ..Layout::default()
        };
        // "(alpha|beta)" is 12 wide; with a 2-column marker only 8 fit, so "beta" goes entirely
        assert_eq!(
            render_with_marker(&layout, &Theme::plain(), 10, 2, false).left,
            "(alpha)"
        );
        assert_eq!(
            render_with_marker(&layout, &Theme::plain(), 20, 2, false).left,
            "(alpha|beta)"
        );
    }

    #[test]
    fn ascii_mode_drops_caps_style_icons_and_glyph_separators() {
        let (rendered, _) =
            render_output_with(&powerline_output(), &Theme::plain(), 80, true).unwrap();
        assert_eq!(rendered.left, " A  ");
    }

    #[test]
    fn marker_stays_clear_and_multiline_uses_full_first_line() {
        let output = sparsh_core::NativePromptOutput {
            segments: vec![sparsh_core::NativePromptSegment {
                module: "path".into(),
                text: "1234567890".into(),
                ..Default::default()
            }],
            theme: sparsh_core::NativePromptTheme {
                foreground: Some("red".into()),
                background: Some("blue".into()),
                ..Default::default()
            },
            layout: sparsh_core::NativePromptLayout {
                marker: "> ".into(),
                multiline: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let theme = Theme::colored();
        let (rendered, marker) = render_output(&output, &theme, 10, false).unwrap();
        assert_eq!(
            marker,
            theme.paint_segment(
                Some(ColorSpec::Indexed(1)),
                None,
                TextStyle::default(),
                "> ",
            )
        );
        assert!(rendered.left.contains("1234567890"));
    }

    #[test]
    fn right_prompt_keeps_the_editable_row_clear() {
        let layout = Layout {
            left: vec![vec![segment("12345678")], vec![]],
            right: vec![segment("R")],
            continuation: vec![],
            ..Layout::default()
        };
        assert_eq!(
            render_with_marker(&layout, &Theme::plain(), 10, 2, false).right,
            "R"
        );
        let one_line = Layout {
            left: vec![vec![segment("12345678")]],
            ..layout
        };
        let rendered = render_with_marker(&one_line, &Theme::plain(), 10, 2, false);
        assert_eq!(rendered.right, "R");
        assert_eq!(rendered.left, "12345678\n\u{200b}");
        let crowded = Layout {
            right: vec![segment("RR")],
            ..one_line
        };
        let rendered = render_with_marker(&crowded, &Theme::plain(), 10, 2, false);
        assert!(rendered.right.is_empty());
        assert!(!rendered.left.ends_with('\n'));
        let right_only = Layout {
            left: vec![],
            right: vec![segment("R")],
            ..Layout::default()
        };
        let rendered = render_with_marker(&right_only, &Theme::plain(), 10, 2, false);
        assert_eq!(rendered.right, "R");
        assert_eq!(rendered.left, "\n\u{200b}");
        let editor = rendered.for_editor(10);
        assert_eq!(editor.left, "        R\n\u{200b}");
        assert!(editor.right.is_empty());

        let colored = Rendered {
            left: "\x1b[31m12345678\x1b[0m\n\u{200b}".into(),
            right: "\x1b[32mR\x1b[0m".into(),
            continuation: String::new(),
        }
        .for_editor(10);
        assert_eq!(strip_ansi_for_width(&colored.left), "12345678R\n\u{200b}");
        assert!(colored.right.is_empty());
    }

    #[test]
    fn separator_transitions_between_segment_backgrounds() {
        let mut first = segment("A");
        first.background = Some(ColorSpec::Indexed(1));
        let mut second = segment("B");
        second.background = Some(ColorSpec::Indexed(4));
        second.separator = "".into();
        let theme = Theme::colored();
        let rendered = render_line(&[first, second], &theme, 20, false).0;
        assert!(rendered.contains(&theme.paint_segment(
            Some(ColorSpec::Indexed(1)),
            Some(ColorSpec::Indexed(4)),
            TextStyle::default(),
            "",
        )));
    }

    fn themed(nodes: &[sparsh_core::NativePromptLayoutNode]) -> sparsh_core::NativePromptLayout {
        sparsh_core::NativePromptLayout {
            layout: nodes.to_vec(),
            ..Default::default()
        }
    }

    #[test]
    fn nested_layout_routes_sides_and_hides_missing_conditions() {
        use sparsh_core::NativePromptLayoutNode as Node;
        let node = |kind: &str, value: &str, children: Vec<usize>| Node {
            kind: kind.into(),
            value: value.into(),
            children,
            style: String::new(),
        };
        let nodes = vec![
            node("module", "cwd", vec![]),
            node("text", " / ", vec![]),
            node("module", "git", vec![]),
            node("conditional", "git", vec![1, 2]),
            node("row", "", vec![0, 3]),
            node("text", "> ", vec![]),
            node("column", "", vec![4, 5]),
            node("left", "", vec![6]),
            node("text", "12:00", vec![]),
            node("right", "", vec![8]),
            node("row", "", vec![7, 9]),
        ];
        let cwd = segment("src");
        let layout = layout_from_nodes(
            &Default::default(),
            &themed(&nodes),
            &[("cwd", cwd.clone())],
            40,
            " ",
        )
        .unwrap();
        assert_eq!(render(&layout, &Theme::plain(), 40, false).left, "src\n> ");
        assert_eq!(render(&layout, &Theme::plain(), 40, false).right, "12:00");
        let layout = layout_from_nodes(
            &Default::default(),
            &themed(&nodes),
            &[("cwd", cwd), ("git", segment("main"))],
            40,
            " ",
        )
        .unwrap();
        assert_eq!(
            render(&layout, &Theme::plain(), 40, false).left,
            "src / main\n> "
        );
    }

    #[test]
    fn conditional_side_does_not_render_without_module() {
        use sparsh_core::NativePromptLayoutNode as Node;
        let nodes = vec![
            Node {
                kind: "text".into(),
                value: "optional".into(),
                children: vec![],
                style: String::new(),
            },
            Node {
                kind: "right".into(),
                value: String::new(),
                children: vec![0],
                style: String::new(),
            },
            Node {
                kind: "conditional".into(),
                value: "git".into(),
                children: vec![1],
                style: String::new(),
            },
        ];
        let layout = layout_from_nodes(&Default::default(), &themed(&nodes), &[], 20, " ").unwrap();
        assert!(layout.right.is_empty());
        let layout = layout_from_nodes(
            &Default::default(),
            &themed(&nodes),
            &[("git", segment("main"))],
            20,
            " ",
        )
        .unwrap();
        assert_eq!(
            render(&layout, &Theme::plain(), 20, false).right,
            "optional"
        );
    }

    #[test]
    fn nested_layout_rejects_forward_references_and_multiline_right() {
        use sparsh_core::NativePromptLayoutNode as Node;
        let invalid = [Node {
            kind: "row".into(),
            value: String::new(),
            children: vec![0],
            ..Default::default()
        }];
        assert!(layout_from_nodes(&Default::default(), &themed(&invalid), &[], 20, " ").is_err());
        let nodes = [
            Node {
                kind: "lineBreak".into(),
                value: String::new(),
                children: vec![],
                style: String::new(),
            },
            Node {
                kind: "right".into(),
                value: String::new(),
                children: vec![0],
                style: String::new(),
            },
        ];
        assert!(layout_from_nodes(&Default::default(), &themed(&nodes), &[], 20, " ").is_err());
    }

    #[test]
    fn timing_diagnostics_show_cache_and_failures() {
        let timings = [
            sparsh_core::NativePromptTiming {
                module: "rust".into(),
                elapsed: std::time::Duration::from_micros(1234),
                detection: std::time::Duration::from_micros(100),
                callback: std::time::Duration::from_micros(200),
                rendering: std::time::Duration::from_micros(300),
                matched: true,
                segments: 1,
                cached: true,
                error: None,
                ..Default::default()
            },
            sparsh_core::NativePromptTiming {
                module: "bad".into(),
                elapsed: std::time::Duration::from_millis(2),
                cached: false,
                error: Some("failed".into()),
                ..Default::default()
            },
        ];
        let text = format_timings(&timings);
        assert!(text.contains("rust: 1.234 ms (cached) (match: yes, detect: 0.100 ms, callback: 0.200 ms, render: 0.300 ms, segments: 1)"));
        assert!(text.contains("bad: 2.000 ms (match: no, detect: 0.000 ms, callback: 0.000 ms, render: 0.000 ms, segments: 0) (failed)"));
    }

    #[test]
    fn ascii_icon_fallback_and_multiline_layout() {
        let mut rust = segment("1.98.1");
        rust.icon = Some("🦀".into());
        rust.ascii_icon = Some("rs".into());
        let layout = Layout {
            left: vec![vec![rust], vec![segment("❯ ")]],
            right: vec![],
            continuation: vec![segment("... ")],
            ..Layout::default()
        };
        let rendered = render(&layout, &Theme::plain(), 20, true);
        assert_eq!(rendered.left, "rs 1.98.1\n❯ ");
        assert_eq!(rendered.continuation, "... ");
    }
}

/// Renders sample data without evaluating prompt modules or changing the active theme.
pub fn preview_live(
    output: &sparsh_core::NativePromptOutput,
    ui_theme: &Theme,
    width: usize,
    ascii: bool,
) -> Result<String, String> {
    let (rendered, marker) = render_output(output, ui_theme, width, ascii)?;
    let (plain, _) = render_output(output, &Theme::plain(), width, ascii)?;
    let mut lines = rendered
        .left
        .split('\n')
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let marker_on_first = lines.len() == 1;
    lines
        .last_mut()
        .expect("prompt has a line")
        .push_str(&marker);
    if !rendered.right.is_empty() {
        let first_width = display_width(plain.left.split('\n').next().unwrap_or(""))
            + if marker_on_first {
                display_width(&output.layout.marker)
            } else {
                0
            };
        let spaces = width.saturating_sub(first_width + display_width(&plain.right));
        lines[0].push_str(&" ".repeat(spaces));
        lines[0].push_str(&rendered.right);
    }
    Ok(format!(
        "{} — live context\n{}\n",
        output.theme.name,
        lines.join("\n")
    ))
}

pub fn preview_theme(
    theme: &sparsh_core::NativePromptTheme,
    layout: &sparsh_core::NativePromptLayout,
    ui_theme: &crate::Theme,
    width: usize,
    ascii: bool,
) -> Result<String, String> {
    use sparsh_core::{NativePromptOutput, NativePromptSegment};

    let mut sample_layout = layout.clone();
    if sample_layout.layout.is_empty() {
        sample_layout.multiline = true;
        sample_layout.right_modules = vec!["sparsh-detectors/time".into()];
    }
    let mut preview = format!("{} — sample data (not live)\n", theme.name);
    for (label, failed) in [("success", false), ("failure", true)] {
        let mut segments = vec![
            NativePromptSegment {
                module: "sparsh-detectors/directory".into(),
                text: "~/project".into(),
                icon: Some("".into()),
                ascii_icon: Some("dir".into()),
                style: Some("directory".into()),
                ..Default::default()
            },
            NativePromptSegment {
                module: "sparsh-detectors/git".into(),
                text: "main".into(),
                icon: Some("".into()),
                ascii_icon: Some("git".into()),
                style: Some("git.branch".into()),
                ..Default::default()
            },
            NativePromptSegment {
                module: "sparsh-detectors/git".into(),
                text: "+1 ~2".into(),
                style: Some("git.dirty".into()),
                ..Default::default()
            },
            NativePromptSegment {
                module: "sparsh-detectors/rust".into(),
                text: "1.99".into(),
                icon: Some("".into()),
                ascii_icon: Some("rust".into()),
                style: Some("language.rust".into()),
                ..Default::default()
            },
            NativePromptSegment {
                module: "sparsh-detectors/status".into(),
                text: if failed { "1" } else { "0" }.into(),
                icon: Some(if failed { "✘" } else { "✔" }.into()),
                ascii_icon: Some(if failed { "exit" } else { "ok" }.into()),
                style: Some(
                    if failed {
                        "status.error"
                    } else {
                        "status.success"
                    }
                    .into(),
                ),
                ..Default::default()
            },
            NativePromptSegment {
                module: "sparsh-detectors/duration".into(),
                text: "42ms".into(),
                icon: Some("".into()),
                ascii_icon: Some("time".into()),
                ..Default::default()
            },
            NativePromptSegment {
                module: "sparsh-detectors/time".into(),
                text: "12:34".into(),
                icon: Some("".into()),
                ascii_icon: Some("time".into()),
                ..Default::default()
            },
        ];
        // Custom layouts can reference module IDs from any package; give each a safe sample.
        for node in sample_layout
            .layout
            .iter()
            .filter(|node| node.kind == "module")
        {
            if !segments.iter().any(|segment| segment.module == node.value) {
                segments.push(NativePromptSegment {
                    module: node.value.clone(),
                    text: "sample".into(),
                    ..Default::default()
                });
            }
        }
        let output = NativePromptOutput {
            segments,
            theme: theme.clone(),
            layout: sample_layout.clone(),
            ..Default::default()
        };
        let (rendered, marker) = render_output(&output, ui_theme, width, ascii)?;
        let (plain, _) = render_output(&output, &Theme::plain(), width, ascii)?;
        let mut lines = rendered
            .left
            .split('\n')
            .map(|line| line.replace('\u{200b}', ""))
            .collect::<Vec<_>>();
        let marker_on_first_line = lines.len() == 1;
        lines
            .last_mut()
            .expect("rendered prompt has a line")
            .push_str(&marker);
        if !rendered.right.is_empty() {
            let right_width = display_width(&plain.right);
            let left_width = display_width(plain.left.split('\n').next().unwrap_or(""))
                + if marker_on_first_line {
                    display_width(&output.layout.marker)
                } else {
                    0
                };
            let spaces = width.saturating_sub(left_width + right_width);
            lines[0].push_str(&" ".repeat(spaces));
            lines[0].push_str(&rendered.right);
        }
        preview.push_str(&format!("{label}:\n{}\n", lines.join("\n")));
    }
    Ok(preview)
}

#[cfg(test)]
mod preview_tests {
    use super::*;

    #[test]
    fn preview_uses_real_renderer_with_samples_and_keeps_theme_unchanged() {
        let theme = sparsh_core::NativePromptTheme {
            name: "demo".into(),
            ..Default::default()
        };
        let layout = sparsh_core::NativePromptLayout {
            marker: "> ".into(),
            continuation: ".. ".into(),
            separator: " | ".into(),
            ..Default::default()
        };
        let saved = theme.clone();
        let result = preview_theme(&theme, &layout, &Theme::plain(), 100, true).unwrap();
        assert_eq!(theme, saved);
        assert!(result.contains("sample data (not live)"));
        assert!(result.contains("success:\n"));
        assert!(result.contains("failure:\n"));
        assert!(result.contains("dir ~/project"));
        assert!(result.contains("git main"));
        assert!(result.contains("rust 1.99"));
        assert!(result.contains("time 12:34"));
        assert!(result.contains("ok 0"));
        assert!(result.contains("exit 1"));
        assert_eq!(result.matches("\n> \n").count(), 2);
    }

    #[test]
    fn preview_respects_narrow_width_and_custom_layout() {
        use sparsh_core::NativePromptLayoutNode as Node;
        let theme = sparsh_core::NativePromptTheme {
            name: "nested".into(),
            ..Default::default()
        };
        let layout = sparsh_core::NativePromptLayout {
            marker: "> ".into(),
            layout: vec![
                Node {
                    kind: "module".into(),
                    value: "custom/git".into(),
                    children: vec![],
                    ..Default::default()
                },
                Node {
                    kind: "left".into(),
                    value: String::new(),
                    children: vec![0],
                    ..Default::default()
                },
                Node {
                    kind: "text".into(),
                    value: "R".into(),
                    children: vec![],
                    ..Default::default()
                },
                Node {
                    kind: "right".into(),
                    value: String::new(),
                    children: vec![2],
                    ..Default::default()
                },
                Node {
                    kind: "row".into(),
                    value: String::new(),
                    children: vec![1, 3],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let result = preview_theme(&theme, &layout, &Theme::plain(), 8, true).unwrap();
        assert!(result.contains("sample"));
        assert!(result.contains("R\n"));
        let wide = preview_theme(&theme, &layout, &Theme::plain(), 40, true).unwrap();
        assert!(wide.contains("R\n"));
    }
}
