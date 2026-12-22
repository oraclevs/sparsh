//! Resolve the active desktop wallpaper and turn its dominant hue into theme colors.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use crate::{ColorSpec, PaletteKey, ThemeFileState, ThemeLayer, ThemeSource};

use super::{
    accent_layer, activate_generated_unlocked, color_at_luminance, color_text, hue_saturation,
    THEME_WRITE_LOCK,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Selection {
    Auto,
    Monitor(String),
    File(PathBuf),
}

impl Selection {
    pub(super) fn parse(args: &[String]) -> Result<Self, String> {
        match args {
            [] => Ok(Self::Auto),
            [flag, connector] if flag == "--monitor" && !connector.is_empty() => {
                Ok(Self::Monitor(connector.clone()))
            }
            [file] if !file.starts_with("--") => Ok(Self::File(PathBuf::from(file))),
            _ => Err("usage: theme set wallpaper [FILE|--monitor CONNECTOR]".into()),
        }
    }

    fn from_source(source: &ThemeSource) -> Result<Self, String> {
        match source.name.as_deref() {
            None => Ok(Self::Auto),
            Some("file") => source
                .origin
                .as_deref()
                .map(|origin| Self::File(PathBuf::from(origin)))
                .ok_or("wallpaper theme has no image path".into()),
            Some(name) if name.starts_with("monitor:") && name.len() > "monitor:".len() => {
                Ok(Self::Monitor(name["monitor:".len()..].to_string()))
            }
            _ => Err("wallpaper theme has an unknown selection".into()),
        }
    }

    fn source_name(&self) -> Option<String> {
        match self {
            Self::Auto => None,
            Self::Monitor(connector) => Some(format!("monitor:{connector}")),
            Self::File(_) => Some("file".into()),
        }
    }
}

pub(super) fn generate(
    selection: &Selection,
    home: Option<&Path>,
) -> Result<(ThemeSource, ThemeLayer), String> {
    let origin = current_origin(selection, home)?;
    let layer = layer_for_origin(&origin)?;
    Ok((source(selection, origin), layer))
}

fn source(selection: &Selection, origin: String) -> ThemeSource {
    ThemeSource {
        kind: "wallpaper".into(),
        name: selection.source_name(),
        origin: Some(origin),
    }
}

fn current_origin(selection: &Selection, home: Option<&Path>) -> Result<String, String> {
    let image = match selection {
        Selection::File(path) => path.clone(),
        Selection::Auto | Selection::Monitor(_) => discover(selection, home)?,
    };
    if let Some(color) = image
        .to_str()
        .and_then(|value| value.strip_prefix("color:"))
    {
        let color = if color.len() == 9 {
            color.get(..7).unwrap_or(color)
        } else {
            color
        };
        let color =
            crate::parse_color(color).map_err(|error| format!("wallpaper color: {error}"))?;
        if !matches!(color, ColorSpec::Rgb(_, _, _)) {
            return Err("wallpaper color must be #rrggbb".into());
        }
        Ok(format!("color:{}", color_text(color)))
    } else {
        let path = expand_home(&image, home)?;
        let path = fs::canonicalize(&path)
            .map_err(|error| format!("wallpaper {}: {error}", path.display()))?;
        Ok(path.display().to_string())
    }
}

fn layer_for_origin(origin: &str) -> Result<ThemeLayer, String> {
    if let Some(color) = origin.strip_prefix("color:") {
        let color =
            crate::parse_color(color).map_err(|error| format!("wallpaper color: {error}"))?;
        Ok(accent_layer(color))
    } else {
        layer_from_image(Path::new(origin))
    }
}

/// For a desktop change hook or a background watcher.
pub(crate) fn refresh_selected(
    state_root: &Path,
    state: &mut ThemeFileState,
    home: Option<&Path>,
) -> Result<bool, String> {
    let Some(old) = state
        .source()
        .filter(|source| source.kind == "wallpaper")
        .cloned()
    else {
        return Ok(false);
    };
    let selection = Selection::from_source(&old)?;
    let origin = current_origin(&selection, home)?;
    let fingerprint = fingerprint(&origin)?;
    if state.wallpaper_fingerprint.as_ref() == Some(&fingerprint) {
        return Ok(false);
    }
    let layer = layer_for_origin(&origin)?;
    let changed = old.origin.as_deref() != Some(origin.as_str()) || state.layer() != &layer;
    let _guard = THEME_WRITE_LOCK
        .lock()
        .map_err(|_| "theme write lock is poisoned")?;
    let active = ThemeFileState::path_in(state_root);
    let mut latest = ThemeFileState::default();
    if let Some(notice) = latest.refresh_at(&active, true).notice {
        return Err(notice);
    }
    if latest.source() != Some(&old) || latest.layer() != state.layer() {
        return Ok(false);
    }
    if changed {
        activate_generated_unlocked(state_root, state, &source(&selection, origin), &layer)?;
    }
    state.wallpaper_fingerprint = Some(fingerprint);
    Ok(changed)
}

pub(super) fn remember_fingerprint(state: &mut ThemeFileState) {
    state.wallpaper_fingerprint = state
        .source()
        .and_then(|source| source.origin.as_deref())
        .and_then(|origin| fingerprint(origin).ok());
}

fn fingerprint(origin: &str) -> Result<(String, u64, Option<std::time::SystemTime>), String> {
    if origin.starts_with("color:") {
        return Ok((origin.to_string(), 0, None));
    }
    let metadata = fs::metadata(origin).map_err(|error| format!("wallpaper {origin}: {error}"))?;
    Ok((origin.to_string(), metadata.len(), metadata.modified().ok()))
}

fn discover(selection: &Selection, home: Option<&Path>) -> Result<PathBuf, String> {
    let requested = match selection {
        Selection::Monitor(connector) => Some(connector.as_str()),
        _ => None,
    };
    let focused = requested.is_none().then(focused_hyprland_monitor).flatten();
    let connector = requested.or(focused.as_deref());
    let mut noctalia = Command::new("noctalia");
    noctalia.args(["msg", "wallpaper-get"]);
    if let Some(connector) = connector {
        noctalia.arg(connector);
    }
    if let Some(output) = provider_output(&mut noctalia) {
        if output.status.success() {
            let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !path.is_empty() && !path.contains('\n') && usable(&path, home) {
                return Ok(PathBuf::from(path));
            }
        }
    }

    let output = provider_output(Command::new("hyprctl").args(["hyprpaper", "listactive"]));
    if let Some(output) = output {
        if output.status.success() {
            let listing = String::from_utf8_lossy(&output.stdout);
            if let Some(path) =
                hyprpaper_path(&listing, connector).filter(|path| usable(path, home))
            {
                return Ok(PathBuf::from(path));
            }
        }
    }
    Err(match connector {
        Some(connector) => {
            format!("no active wallpaper found for `{connector}`; use `theme set wallpaper FILE`")
        }
        None => "no active wallpaper found; use `theme set wallpaper FILE`".into(),
    })
}

fn focused_hyprland_monitor() -> Option<String> {
    let output = provider_output(Command::new("hyprctl").args(["monitors", "-j"]))?;
    let monitors: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    monitors.as_array()?.iter().find_map(|monitor| {
        monitor["focused"]
            .as_bool()
            .filter(|focused| *focused)
            .and_then(|_| monitor["name"].as_str().map(str::to_owned))
    })
}

fn provider_output(command: &mut Command) -> Option<Output> {
    let mut child = command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return child.wait_with_output().ok(),
            Ok(None) if started.elapsed() < Duration::from_secs(2) => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

fn usable(raw: &str, home: Option<&Path>) -> bool {
    raw.starts_with("color:#")
        || expand_home(Path::new(raw), home)
            .ok()
            .is_some_and(|path| path.is_file())
}

fn hyprpaper_path<'a>(listing: &'a str, connector: Option<&str>) -> Option<&'a str> {
    listing.lines().find_map(|line| {
        let (monitor, path) = line.split_once(':')?;
        let path = path.trim();
        if !path.is_empty() && connector.is_none_or(|wanted| wanted == monitor.trim()) {
            Some(path)
        } else {
            None
        }
    })
}

fn expand_home(path: &Path, home: Option<&Path>) -> Result<PathBuf, String> {
    let Some(raw) = path.to_str() else {
        return Ok(path.to_path_buf());
    };
    if raw == "~" {
        return home
            .map(Path::to_path_buf)
            .ok_or("HOME is unavailable".into());
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return home
            .map(|home| home.join(rest))
            .ok_or("HOME is unavailable".into());
    }
    Ok(path.to_path_buf())
}

fn layer_from_image(path: &Path) -> Result<ThemeLayer, String> {
    let metadata = fs::metadata(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if !metadata.is_file() || metadata.len() > 64 * 1024 * 1024 {
        return Err(format!(
            "{} is not an image file under 64 MiB",
            path.display()
        ));
    }
    let mut reader = image::io::Reader::open(path)
        .and_then(|reader| reader.with_guessed_format())
        .map_err(|error| format!("{}: {error}", path.display()))?;
    let mut limits = image::io::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let image = reader
        .decode()
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if image.width() == 0 || image.height() == 0 {
        return Err(format!("{} has no pixels", path.display()));
    }
    let sample = image.thumbnail(64, 64).to_rgba8();
    let mut bins = [(0u64, 0u64, 0u64, 0u64, 0u64); 24];
    let mut neutral = (0u64, 0u64, 0u64, 0u64);
    for pixel in sample.pixels() {
        let [r, g, b, a] = pixel.0;
        if a < 128 {
            continue;
        }
        neutral.0 += u64::from(r);
        neutral.1 += u64::from(g);
        neutral.2 += u64::from(b);
        neutral.3 += 1;
        let (hue, saturation) = hue_saturation(r, g, b);
        let lightness = (f64::from(r.max(g).max(b)) + f64::from(r.min(g).min(b))) / 510.0;
        if saturation < 0.18 || !(0.10..=0.90).contains(&lightness) {
            continue;
        }
        let bucket = ((hue / 15.0) as usize).min(23);
        let bin = &mut bins[bucket];
        bin.0 += 1 + (saturation * 4.0) as u64;
        bin.1 += u64::from(r);
        bin.2 += u64::from(g);
        bin.3 += u64::from(b);
        bin.4 += 1;
    }
    if neutral.3 == 0 {
        return Err(format!("{} has no visible pixels", path.display()));
    }
    let strongest = bins.iter().max_by_key(|bin| bin.0).unwrap();
    let mut layer = if strongest.4 == 0 {
        accent_layer(ColorSpec::Rgb(138, 180, 248))
    } else {
        let channel = |sum: u64| (sum / strongest.4) as u8;
        accent_layer(ColorSpec::Rgb(
            channel(strongest.1),
            channel(strongest.2),
            channel(strongest.3),
        ))
    };
    if strongest.4 == 0 {
        let gray = color_at_luminance(0.0, 0.03, 0.179);
        for key in [
            PaletteKey::Accent,
            PaletteKey::Muted,
            PaletteKey::Text,
            PaletteKey::SelectionBg,
        ] {
            layer.palette.insert(key, gray);
        }
    }
    Ok(layer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme_command::activate_generated;

    #[test]
    fn unresponsive_wallpaper_provider_times_out() {
        let started = Instant::now();
        assert!(provider_output(Command::new("sh").args(["-c", "exec sleep 10"])).is_none());
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn hyprpaper_selects_requested_monitor_and_keeps_spaces_in_path() {
        let listing = "HDMI-A-1: /pictures/Blue Sky.jpg\neDP-1: /pictures/Red Sky.png\n";
        assert_eq!(
            hyprpaper_path(listing, None),
            Some("/pictures/Blue Sky.jpg")
        );
        assert_eq!(
            hyprpaper_path(listing, Some("eDP-1")),
            Some("/pictures/Red Sky.png")
        );
        assert_eq!(hyprpaper_path(listing, Some("DP-9")), None);
    }

    #[test]
    fn noctalia_solid_color_with_alpha_supplies_an_accent() {
        let (source, layer) =
            generate(&Selection::File(PathBuf::from("color:#2050a0ff")), None).unwrap();
        assert_eq!(source.origin.as_deref(), Some("color:#2050a0"));
        assert!(layer.palette.contains_key(&PaletteKey::Accent));
    }

    #[test]
    fn image_palette_uses_dominant_visible_hue() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wallpaper.png");
        let image = image::RgbaImage::from_fn(16, 16, |x, _| {
            if x < 12 {
                image::Rgba([30, 80, 220, 255])
            } else {
                image::Rgba([220, 50, 20, 255])
            }
        });
        image.save(&path).unwrap();
        let (_, layer) = generate(&Selection::File(path), None).unwrap();
        let ColorSpec::Rgb(r, g, b) = layer.palette[&PaletteKey::Accent] else {
            panic!("expected rgb accent");
        };
        assert!(
            b > r && b > g,
            "accent should follow blue wallpaper: {r}, {g}, {b}"
        );
        assert_eq!(layer.palette.len(), 9);
    }

    #[test]
    fn failed_refresh_keeps_the_previous_generated_theme() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wallpaper.png");
        image::RgbaImage::from_pixel(2, 2, image::Rgba([30, 80, 220, 255]))
            .save(&path)
            .unwrap();
        let selection = Selection::File(path.clone());
        let (source, layer) = generate(&selection, None).unwrap();
        let state_root = dir.path().join("state");
        let mut state = ThemeFileState::default();
        activate_generated(&state_root, &mut state, &source, &layer).unwrap();
        let before = fs::read(ThemeFileState::path_in(&state_root)).unwrap();
        fs::remove_file(path).unwrap();
        assert!(refresh_selected(&state_root, &mut state, None).is_err());
        assert_eq!(
            fs::read(ThemeFileState::path_in(&state_root)).unwrap(),
            before
        );
        assert_eq!(state.layer(), &layer);
    }

    #[test]
    fn refresh_detects_image_replaced_at_the_same_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wallpaper.png");
        image::RgbaImage::from_pixel(2, 2, image::Rgba([30, 80, 220, 255]))
            .save(&path)
            .unwrap();
        let selection = Selection::File(path.clone());
        let (source, layer) = generate(&selection, None).unwrap();
        let state_root = dir.path().join("state");
        let mut state = ThemeFileState::default();
        activate_generated(&state_root, &mut state, &source, &layer).unwrap();
        remember_fingerprint(&mut state);
        assert!(!refresh_selected(&state_root, &mut state, None).unwrap());

        image::RgbaImage::from_pixel(32, 32, image::Rgba([220, 50, 20, 255]))
            .save(&path)
            .unwrap();
        assert!(refresh_selected(&state_root, &mut state, None).unwrap());
        let ColorSpec::Rgb(r, _, b) = state.layer().palette[&PaletteKey::Accent] else {
            panic!("expected rgb accent");
        };
        assert!(r > b, "accent should follow the replacement image");
    }

    #[test]
    fn stale_refresh_does_not_restore_a_theme_after_default() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wallpaper.png");
        image::RgbaImage::from_pixel(2, 2, image::Rgba([30, 80, 220, 255]))
            .save(&path)
            .unwrap();
        let (source, layer) = generate(&Selection::File(path.clone()), None).unwrap();
        let state_root = dir.path().join("state");
        let mut state = ThemeFileState::default();
        activate_generated(&state_root, &mut state, &source, &layer).unwrap();
        remember_fingerprint(&mut state);

        image::RgbaImage::from_pixel(32, 32, image::Rgba([220, 50, 20, 255]))
            .save(&path)
            .unwrap();
        fs::remove_file(ThemeFileState::path_in(&state_root)).unwrap();
        assert!(!refresh_selected(&state_root, &mut state, None).unwrap());
        assert!(!ThemeFileState::path_in(&state_root).exists());
    }

    #[test]
    fn stale_refresh_does_not_replace_a_newer_palette_for_the_same_wallpaper() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wallpaper.png");
        image::RgbaImage::from_pixel(2, 2, image::Rgba([30, 80, 220, 255]))
            .save(&path)
            .unwrap();
        let (source, layer) = generate(&Selection::File(path.clone()), None).unwrap();
        let state_root = dir.path().join("state");
        let mut stale = ThemeFileState::default();
        activate_generated(&state_root, &mut stale, &source, &layer).unwrap();
        remember_fingerprint(&mut stale);

        image::RgbaImage::from_pixel(32, 32, image::Rgba([220, 50, 20, 255]))
            .save(&path)
            .unwrap();
        let (source, newer_layer) = generate(&Selection::File(path), None).unwrap();
        let mut newer = ThemeFileState::default();
        activate_generated(&state_root, &mut newer, &source, &newer_layer).unwrap();
        let before = fs::read(ThemeFileState::path_in(&state_root)).unwrap();

        assert!(!refresh_selected(&state_root, &mut stale, None).unwrap());
        assert_eq!(
            fs::read(ThemeFileState::path_in(&state_root)).unwrap(),
            before
        );
    }
}
