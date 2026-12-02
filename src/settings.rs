//! App settings, as in Zed: a JSON file (comments and trailing commas
//! allowed) is the source of truth. The app watches it and applies changes
//! as soon as it is saved, so a person, the Settings page or a pi agent can
//! all edit it. The Settings page rewrites only the value it changes and
//! keeps everything else, comments included.

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use gpui::{App, Global, Pixels, SharedString, Task, px};
use serde_json::Value;

use crate::platform;
use crate::ui::Theme;
use crate::ui::user_theme::{self, UserTheme};

pub const THEME_SYSTEM: &str = "system";
pub const THEME_DARK: &str = "Ayu Dark";
pub const THEME_LIGHT: &str = "Ayu Light";
const DEFAULT_BUFFER_FONT: &str = "JetBrains Mono NL";
/// Interface text size the layout was drawn for; other sizes scale it.
const UI_FONT_SIZE: f32 = 14.;
/// Sizes the interface layout still works with.
pub const UI_FONT_SIZE_RANGE: (f32, f32) = (10., 20.);
/// Ships with macOS; used when the configured code font is missing.
const FALLBACK_BUFFER_FONT: &str = "Menlo";
const POLL_INTERVAL: Duration = Duration::from_secs(1);
const DEFAULT_COMMIT_MESSAGE_INSTRUCTIONS: &str = "Analyze the provided code changes (git diff) and generate a clear, concise Git commit message following best practices. Output only the commit message text.";
const DEFAULT_COMMIT_MESSAGE_MODEL: &str = "qwen-token-plan-individual/deepseek-v4.1-flash-1017";

const DEFAULT_FILE: &str = r#"// Pi GPUI settings.
//
// This file is the source of truth: the app applies changes as soon as it is
// saved, and the Settings page (⌘, or Ctrl+,) writes here too.
// Comments and trailing commas are allowed.
{
  // "system" follows the system light or dark mode, or pick a theme: "Ayu Dark",
  // "Ayu Light", or the name of one of your themes (JSON files in the themes
  // folder next to this file; the Settings page can create one).
  "theme": "system",

  // Font of the interface. ".SystemUIFont" is the system font.
  "ui_font_family": ".SystemUIFont",

  // Text size of the interface (title bar, sidebar, panels, tool cards), in
  // pixels, from 10 to 20.
  "ui_font_size": 14,

  // Text size of messages and answers, in pixels.
  "agent_font_size": 14,

  // Font and size of code blocks, tool output and inline code. JetBrains
  // Mono NL comes with the app; another font that is not installed falls
  // back to Menlo.
  "buffer_font_family": "JetBrains Mono NL",
  "buffer_font_size": 12,

  // What the Changes panel asks pi when it writes a commit message; the diff
  // follows these instructions.
  "commit_message_instructions": "Analyze the provided code changes (git diff) and generate a clear, concise Git commit message following best practices. Output only the commit message text.",

  // Model for commit messages as "provider/id" (see `pi --list-models`).
  // An empty string uses pi's default model.
  "commit_message_model": "qwen-token-plan-individual/deepseek-v4.1-flash-1017",

  // Keep the side panels at their current width: they can be opened and
  // closed, but not dragged wider or narrower.
  "pin_panel_sizes": false,

  // Start with the window minimized: hidden in the notification area when
  // a tray option is on, otherwise minimized to the taskbar.
  "start_minimized": false,

  // Reopen previously open sessions when Pi GPUI starts.
  "reopen_sessions_on_startup": true,

  // Windows: start Pi GPUI when you sign in.
  "start_on_login": false,

  // Windows: minimizing hides the window to the notification area (tray)
  // instead of the taskbar.
  "minimize_to_tray": false,

  // Windows: closing the window keeps the app running in the notification
  // area, without a taskbar button; minimizing hides there too. Quit exits.
  "close_to_tray": false,
}
"#;

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub theme: String,
    pub ui_font_family: SharedString,
    pub ui_font_size: f32,
    pub agent_font_size: f32,
    pub buffer_font_family: SharedString,
    pub buffer_font_size: f32,
    pub commit_message_instructions: SharedString,
    /// `None` lets pi pick its default model.
    pub commit_message_model: Option<SharedString>,
    /// Side panels keep their width; they only open and close.
    pub pin_panel_sizes: bool,
    /// Start with the window minimized, hidden to the tray when it is on.
    pub start_minimized: bool,
    pub reopen_sessions_on_startup: bool,
    /// Windows: launch when the user signs in.
    pub start_on_login: bool,
    /// Windows: minimizing hides the window to the notification area.
    pub minimize_to_tray: bool,
    /// Windows: closing the window keeps the app in the notification area.
    pub close_to_tray: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: THEME_SYSTEM.to_string(),
            ui_font_family: ".SystemUIFont".into(),
            ui_font_size: UI_FONT_SIZE,
            agent_font_size: 14.,
            buffer_font_family: DEFAULT_BUFFER_FONT.into(),
            buffer_font_size: 12.,
            commit_message_instructions: DEFAULT_COMMIT_MESSAGE_INSTRUCTIONS.into(),
            commit_message_model: Some(DEFAULT_COMMIT_MESSAGE_MODEL.into()),
            pin_panel_sizes: false,
            start_minimized: false,
            reopen_sessions_on_startup: true,
            start_on_login: false,
            minimize_to_tray: false,
            close_to_tray: false,
        }
    }
}

impl Global for Settings {}

/// A fixed interface length (a row height) scaled with the interface size.
pub fn ui_px(cx: &App, value: f32) -> Pixels {
    px((value * Settings::get(cx).ui_scale()).round())
}

impl Settings {
    pub fn get(cx: &App) -> &Settings {
        cx.global::<Settings>()
    }

    /// Unknown or invalid values fall back to defaults one by one, so a typo
    /// in one setting does not reset the others.
    fn from_json(value: &Value) -> Self {
        let defaults = Self::default();
        let text = |key: &str, fallback: SharedString| {
            value[key]
                .as_str()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map_or(fallback, |text| SharedString::from(text.to_string()))
        };
        let size = |key: &str, fallback: f32| {
            value[key]
                .as_f64()
                .map(|size| (size as f32).clamp(8., 32.))
                .unwrap_or(fallback)
        };
        Self {
            // Any name: custom themes are looked up when the theme is applied.
            theme: value["theme"]
                .as_str()
                .map(str::trim)
                .filter(|theme| !theme.is_empty())
                .map_or(defaults.theme, str::to_string),
            ui_font_family: text("ui_font_family", defaults.ui_font_family),
            ui_font_size: size("ui_font_size", defaults.ui_font_size)
                .clamp(UI_FONT_SIZE_RANGE.0, UI_FONT_SIZE_RANGE.1),
            agent_font_size: size("agent_font_size", defaults.agent_font_size),
            buffer_font_family: text("buffer_font_family", defaults.buffer_font_family),
            buffer_font_size: size("buffer_font_size", defaults.buffer_font_size),
            commit_message_instructions: text(
                "commit_message_instructions",
                defaults.commit_message_instructions,
            ),
            // An explicit empty string means pi's default; a missing key keeps ours.
            commit_message_model: match value["commit_message_model"].as_str().map(str::trim) {
                Some("") => None,
                Some(model) => Some(SharedString::from(model.to_string())),
                None => defaults.commit_message_model,
            },
            pin_panel_sizes: value["pin_panel_sizes"].as_bool().unwrap_or(false),
            start_minimized: value["start_minimized"].as_bool().unwrap_or(false),
            reopen_sessions_on_startup: value["reopen_sessions_on_startup"]
                .as_bool()
                .unwrap_or(defaults.reopen_sessions_on_startup),
            start_on_login: value["start_on_login"].as_bool().unwrap_or(false),
            minimize_to_tray: value["minimize_to_tray"].as_bool().unwrap_or(false),
            close_to_tray: value["close_to_tray"].as_bool().unwrap_or(false),
        }
    }

    /// Interface text and rows relative to the default size.
    pub fn ui_scale(&self) -> f32 {
        self.ui_font_size / UI_FONT_SIZE
    }

    /// Line height for transcript text.
    pub fn agent_line_height(&self) -> f32 {
        (self.agent_font_size * 1.5).round()
    }

    pub fn buffer_line_height(&self) -> f32 {
        (self.buffer_font_size * 1.618).round()
    }

    /// Tool output, logs and diffs: a step below the code size, set tighter.
    pub fn dense_code_size(&self) -> (f32, f32) {
        let size = self.buffer_font_size - 1.;
        (size, (size * 1.4).round())
    }
}

/// The settings file and its watcher.
pub struct SettingsFile {
    pub path: PathBuf,
    /// Why the last saved version could not be read; the previous settings
    /// stay in effect meanwhile.
    pub error: Option<String>,
    modified: Option<SystemTime>,
    _watch: Task<()>,
}

impl Global for SettingsFile {}

/// Custom themes from the themes folder, read again when a file in it changes.
pub struct UserThemes {
    pub directory: PathBuf,
    pub themes: Vec<UserTheme>,
    /// Files that could not be read as themes.
    pub errors: Vec<String>,
    /// Why the theme in the settings is not shown (e.g. no such theme).
    pub theme_error: Option<String>,
    /// File names and modification times at the last read.
    stamp: Vec<(PathBuf, Option<SystemTime>)>,
}

impl Global for UserThemes {}

impl UserThemes {
    fn stamp(directory: &std::path::Path) -> Vec<(PathBuf, Option<SystemTime>)> {
        let mut stamp: Vec<_> = std::fs::read_dir(directory)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| {
                let modified = entry.metadata().and_then(|meta| meta.modified()).ok();
                (entry.path(), modified)
            })
            .collect();
        stamp.sort();
        stamp
    }

    /// Reads the folder again if anything in it changed; true when it did.
    fn refresh(&mut self) -> bool {
        let stamp = Self::stamp(&self.directory);
        if stamp == self.stamp {
            return false;
        }
        self.stamp = stamp;
        (self.themes, self.errors) = user_theme::load_dir(&self.directory);
        for error in &self.errors {
            eprintln!("pi-gpui: theme not loaded: {error}");
        }
        true
    }
}

pub fn themes_directory() -> PathBuf {
    crate::sessions::app_data_directory()
        .unwrap_or_default()
        .join("themes")
}

pub fn path() -> PathBuf {
    crate::sessions::app_data_directory()
        .unwrap_or_default()
        .join("settings.json")
}

/// JetBrains Mono NL ships inside the app (SIL Open Font License 1.1, see
/// `assets/fonts/OFL.txt`), so the default code font works on every Mac.
fn load_bundled_fonts(cx: &mut App) {
    let fonts = vec![
        std::borrow::Cow::Borrowed(
            include_bytes!("../assets/fonts/JetBrainsMonoNL-Regular.ttf").as_slice(),
        ),
        std::borrow::Cow::Borrowed(
            include_bytes!("../assets/fonts/JetBrainsMonoNL-Bold.ttf").as_slice(),
        ),
        std::borrow::Cow::Borrowed(
            include_bytes!("../assets/fonts/JetBrainsMonoNL-Italic.ttf").as_slice(),
        ),
        std::borrow::Cow::Borrowed(
            include_bytes!("../assets/fonts/JetBrainsMonoNL-BoldItalic.ttf").as_slice(),
        ),
    ];
    if let Err(error) = cx.text_system().add_fonts(fonts) {
        eprintln!("pi-gpui: could not load the bundled fonts: {error}");
    }
}

/// Loads (or creates) the settings file, applies it and starts watching it.
pub fn init(cx: &mut App) {
    load_bundled_fonts(cx);
    let path = path();
    if !path.exists() {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(error) = std::fs::write(&path, DEFAULT_FILE) {
            eprintln!("pi-gpui: could not create {}: {error}", path.display());
        }
    }
    cx.set_global(Settings::default());
    let watch = cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(POLL_INTERVAL).await;
            if cx.update(reload_if_changed).is_err() {
                return;
            }
        }
    });
    cx.set_global(SettingsFile {
        path,
        error: None,
        modified: None,
        _watch: watch,
    });
    let mut themes = UserThemes {
        directory: themes_directory(),
        themes: Vec::new(),
        errors: Vec::new(),
        theme_error: None,
        stamp: Vec::new(),
    };
    themes.refresh();
    cx.set_global(themes);
    reload_if_changed(cx);
    apply_theme(cx);
}

fn reload_if_changed(cx: &mut App) {
    // A changed theme file shows at once when it is the theme in use.
    if cx.global_mut::<UserThemes>().refresh() {
        apply_theme(cx);
    }
    let file = cx.global::<SettingsFile>();
    let modified = std::fs::metadata(&file.path)
        .and_then(|metadata| metadata.modified())
        .ok();
    if modified.is_some() && modified == file.modified {
        return;
    }
    let path = file.path.clone();
    let parsed = std::fs::read_to_string(&path)
        .map_err(|error| error.to_string())
        .and_then(|text| parse(&text));
    let file = cx.global_mut::<SettingsFile>();
    file.modified = modified;
    match parsed {
        Ok(mut settings) => {
            file.error = None;
            // A code font that is not installed would fall back to a
            // proportional font; use Menlo instead.
            let installed = cx
                .text_system()
                .all_font_names()
                .iter()
                .any(|name| *name == settings.buffer_font_family.as_ref());
            if !installed {
                eprintln!(
                    "pi-gpui: code font \"{}\" is not installed; using {FALLBACK_BUFFER_FONT}",
                    settings.buffer_font_family
                );
                settings.buffer_font_family = FALLBACK_BUFFER_FONT.into();
            }
            let theme_changed = Settings::get(cx).theme != settings.theme;
            if *Settings::get(cx) != settings {
                cx.set_global(settings);
                crate::tray::apply(cx);
                if theme_changed {
                    apply_theme(cx);
                }
            }
        }
        Err(error) => {
            eprintln!("pi-gpui: {}: {error}", path.display());
            file.error = Some(error);
        }
    }
    cx.refresh_windows();
}

/// Sets the theme global from the setting and the macOS appearance.
pub fn apply_theme(cx: &mut App) {
    apply_theme_for(cx.window_appearance(), cx);
}

/// Inside `observe_window_appearance` pass `window.appearance()`: asking the
/// platform again from that callback panics on X11 (its client is borrowed).
pub fn apply_theme_for(appearance: gpui::WindowAppearance, cx: &mut App) {
    let system_is_dark = matches!(
        appearance,
        gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
    );
    let name = Settings::get(cx).theme.clone();
    let mut theme_error = None;
    let theme = match name.as_str() {
        THEME_SYSTEM => Theme::ayu(system_is_dark),
        THEME_DARK => Theme::ayu(true),
        THEME_LIGHT => Theme::ayu(false),
        name => match cx
            .global::<UserThemes>()
            .themes
            .iter()
            .find(|theme| theme.name.eq_ignore_ascii_case(name))
        {
            Some(theme) => theme.theme(),
            None => {
                theme_error = Some(format!(
                    "No theme \"{name}\" in the themes folder; following the system appearance."
                ));
                Theme::ayu(system_is_dark)
            }
        },
    };
    cx.global_mut::<UserThemes>().theme_error = theme_error;
    platform::set_app_appearance(theme.is_dark());
    cx.set_global(theme);
    cx.refresh_windows();
}

/// Writes one setting into the file, keeping the rest of it as it is, and
/// applies it right away.
pub fn set(cx: &mut App, key: &str, value: Value) {
    let path = cx.global::<SettingsFile>().path.clone();
    let text = std::fs::read_to_string(&path).unwrap_or_else(|_| DEFAULT_FILE.to_string());
    let updated = set_top_level_value(&text, key, &value);
    if let Err(error) = std::fs::write(&path, updated) {
        cx.global_mut::<SettingsFile>().error = Some(format!("could not save: {error}"));
        cx.refresh_windows();
        return;
    }
    reload_if_changed(cx);
}

fn parse(text: &str) -> Result<Settings, String> {
    let value: Value =
        serde_json::from_str(&strip_jsonc(text)).map_err(|error| error.to_string())?;
    if !value.is_object() {
        return Err("the file must contain one JSON object".to_string());
    }
    Ok(Settings::from_json(&value))
}

/// JSON with comments and trailing commas → plain JSON. Positions of the
/// remaining characters are kept (comments become spaces), so parse errors
/// point at the right line.
pub fn strip_jsonc(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    let mut in_string = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_string {
            out.push(byte);
            if byte == b'\\' && index + 1 < bytes.len() {
                out.push(bytes[index + 1]);
                index += 2;
                continue;
            }
            in_string = byte != b'"';
            index += 1;
            continue;
        }
        match (byte, bytes.get(index + 1)) {
            (b'"', _) => {
                in_string = true;
                out.push(byte);
                index += 1;
            }
            (b'/', Some(b'/')) => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    out.push(b' ');
                    index += 1;
                }
            }
            (b'/', Some(b'*')) => {
                out.extend_from_slice(b"  ");
                index += 2;
                while index < bytes.len()
                    && !(bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/'))
                {
                    out.push(if bytes[index] == b'\n' { b'\n' } else { b' ' });
                    index += 1;
                }
                out.extend_from_slice(b"  ");
                index += 2;
            }
            (b',', _) => {
                // A trailing comma: the next meaningful character closes.
                let mut next = index + 1;
                while next < bytes.len() && bytes[next].is_ascii_whitespace() {
                    next += 1;
                }
                let closes = matches!(bytes.get(next), Some(b'}') | Some(b']'));
                out.push(if closes { b' ' } else { b',' });
                index += 1;
            }
            _ => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_default()
}

/// Replaces the value of a top-level `key` in a JSONC document, or adds the
/// key before the closing brace. Everything else stays byte for byte.
fn set_top_level_value(text: &str, key: &str, value: &Value) -> String {
    let rendered = value.to_string();
    if let Some(span) = top_level_value_span(text, key) {
        return format!("{}{rendered}{}", &text[..span.start], &text[span.end..]);
    }
    // Not present: insert before the last closing brace.
    let stripped = strip_jsonc(text);
    let Some(close) = stripped.rfind('}') else {
        return format!("{{\n  \"{key}\": {rendered}\n}}\n");
    };
    let before = stripped[..close].trim_end();
    let needs_comma = !before.ends_with('{') && !before.ends_with(',');
    let insert_at = before.len();
    format!(
        "{}{}\n  \"{key}\": {rendered},\n{}",
        &text[..insert_at],
        if needs_comma { "," } else { "" },
        &text[close..]
    )
}

/// Byte range of the value of a top-level key, found on the comment-free
/// copy (same positions as the original).
fn top_level_value_span(text: &str, key: &str) -> Option<std::ops::Range<usize>> {
    let stripped = strip_jsonc(text);
    let bytes = stripped.as_bytes();
    let mut depth = 0usize;
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'{' | b'[' => depth += 1,
            b'}' | b']' => depth = depth.saturating_sub(1),
            b'"' => {
                let start = index + 1;
                let end = string_end(bytes, start)?;
                let is_key = depth == 1 && {
                    let mut after = end + 1;
                    while after < bytes.len() && bytes[after].is_ascii_whitespace() {
                        after += 1;
                    }
                    bytes.get(after) == Some(&b':')
                };
                if is_key && &stripped[start..end] == key {
                    let mut value_start = end + 1;
                    while bytes[value_start] != b':' {
                        value_start += 1;
                    }
                    value_start += 1;
                    while value_start < bytes.len() && bytes[value_start].is_ascii_whitespace() {
                        value_start += 1;
                    }
                    return Some(value_start..value_end(bytes, value_start)?);
                }
                index = end;
            }
            _ => {}
        }
        index += 1;
    }
    None
}

fn string_end(bytes: &[u8], mut index: usize) -> Option<usize> {
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 2,
            b'"' => return Some(index),
            _ => index += 1,
        }
    }
    None
}

/// End of a JSON value starting at `start` (string, number, literal, or a
/// nested object or array).
fn value_end(bytes: &[u8], start: usize) -> Option<usize> {
    match bytes.get(start)? {
        b'"' => string_end(bytes, start + 1).map(|end| end + 1),
        b'{' | b'[' => {
            let mut depth = 0usize;
            let mut index = start;
            while index < bytes.len() {
                match bytes[index] {
                    b'"' => index = string_end(bytes, index + 1)?,
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(index + 1);
                        }
                    }
                    _ => {}
                }
                index += 1;
            }
            None
        }
        _ => {
            let mut index = start;
            while index < bytes.len()
                && !matches!(
                    bytes[index],
                    b',' | b'}' | b']' | b'\n' | b' ' | b'\t' | b'\r'
                )
            {
                index += 1;
            }
            Some(index)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn default_file_parses_to_defaults() {
        assert_eq!(parse(DEFAULT_FILE), Ok(Settings::default()));
    }

    #[test]
    fn empty_commit_message_model_means_pi_default() {
        let settings = parse(r#"{ "commit_message_model": "  " }"#).unwrap();
        assert_eq!(settings.commit_message_model, None);
    }

    #[test]
    fn tray_and_startup_settings_parse() {
        let settings = parse(
            r#"{ "start_minimized": true, "start_on_login": true, "minimize_to_tray": true, "close_to_tray": true }"#,
        )
        .unwrap();
        assert!(settings.start_minimized);
        assert!(settings.start_on_login);
        assert!(settings.minimize_to_tray);
        assert!(settings.close_to_tray);
    }

    #[test]
    fn invalid_values_fall_back_one_by_one() {
        let settings = parse(
            r#"{ "theme": 7, "agent_font_size": 16, "buffer_font_size": "big", "minimize_to_tray": "yes" }"#,
        )
        .unwrap();
        assert_eq!(settings.theme, THEME_SYSTEM);
        assert_eq!(settings.agent_font_size, 16.);
        assert_eq!(settings.buffer_font_size, 12.);
        assert!(!settings.minimize_to_tray);
        assert!(parse("{ broken").is_err());
    }

    #[test]
    fn setting_a_value_keeps_comments_and_other_keys() {
        let updated = set_top_level_value(DEFAULT_FILE, "theme", &json!("Ayu Light"));
        assert!(updated.contains(r#""theme": "Ayu Light""#));
        assert!(updated.contains("// \"system\" follows the system"));
        assert_eq!(parse(&updated).unwrap().theme, THEME_LIGHT);

        let sized = set_top_level_value(&updated, "agent_font_size", &json!(16));
        assert_eq!(parse(&sized).unwrap().agent_font_size, 16.);
        assert_eq!(sized.len(), updated.len());
    }

    #[test]
    fn missing_keys_are_added_and_nested_keys_ignored() {
        let text = "{\n  // note\n  \"nested\": { \"theme\": \"x\" }\n}\n";
        let updated = set_top_level_value(text, "theme", &json!("Ayu Dark"));
        let value: Value = serde_json::from_str(&strip_jsonc(&updated)).unwrap();
        assert_eq!(value["theme"], "Ayu Dark");
        assert_eq!(value["nested"]["theme"], "x");
        assert!(updated.contains("// note"));
    }
}
