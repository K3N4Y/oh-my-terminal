use crate::keybinds::{Action, Keybinding, Keymap};
use crate::shell_integration::{ShellFeatures, ShellIntegrationConfig, ShellIntegrationMode};
use std::path::PathBuf;
use terminal_renderer::palette::TerminalPalette;

/// Parsed application configuration with sensible Nord defaults.
#[derive(Clone, Debug)]
pub struct Config {
    pub palette: TerminalPalette,
    pub font_family: String,
    pub font_size: f32,
    pub window: WindowChromeConfig,
    pub panes: PaneChromeConfig,
    pub keymap: Keymap,
    pub shell_integration: ShellIntegrationConfig,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WindowChromeConfig {
    pub blur: bool,
    pub opacity: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PaneChromeConfig {
    pub gap: u32,
    pub radius: f32,
    pub border_width: f32,
    pub inactive_border: [f32; 4],
    pub focused_border: [f32; 4],
}

impl Config {
    /// Load config from `~/.config/oh-my-terminal/config.toml`.
    /// Falls back to Nord + JetBrains Mono 14pt if the file is missing or malformed.
    pub fn load() -> Self {
        let path = config_path();
        match std::fs::read_to_string(&path) {
            Ok(contents) => Self::parse(&contents),
            Err(_) => {
                // No config file — use defaults silently.
                Self::default()
            }
        }
    }

    fn parse(contents: &str) -> Self {
        let parsed: toml::Value = match contents.parse() {
            Ok(v) => v,
            Err(e) => {
                eprintln!("warning: invalid config.toml, using defaults: {}", e);
                return Self::default();
            }
        };

        let font_family = parsed
            .get("font")
            .and_then(|f| f.get("family"))
            .and_then(|v| v.as_str())
            .or_else(|| parsed.get("font-family").and_then(|v| v.as_str()))
            .unwrap_or("JetBrains Mono")
            .to_string();

        let font_size = parsed
            .get("font")
            .and_then(|f| f.get("size"))
            .or_else(|| parsed.get("font-size"))
            .and_then(|v| v.as_float().or_else(|| v.as_integer().map(|i| i as f64)))
            .filter(|size| size.is_finite() && *size > 0.0 && *size <= f32::MAX as f64)
            .unwrap_or(14.0) as f32;

        let palette = Self::parse_palette(&parsed);
        let window = Self::parse_window_chrome(&parsed);
        let panes = Self::parse_pane_chrome(&parsed);
        let keymap = Self::parse_keybindings(&parsed);
        let shell_integration = Self::parse_shell_integration(&parsed);

        Self {
            palette,
            font_family,
            font_size,
            window,
            panes,
            keymap,
            shell_integration,
        }
    }

    /// Parse the optional `[shell-integration]` table. `mode` selects detection
    /// (`detect`/`off`/a shell name); the boolean keys toggle individual features. Unknown or
    /// malformed entries fall back to the defaults (detect, with cursor + title on).
    fn parse_shell_integration(parsed: &toml::Value) -> ShellIntegrationConfig {
        let defaults = ShellIntegrationConfig::default();
        let table = parsed.get("shell-integration");

        let mode = table
            .and_then(|t| t.get("mode"))
            .and_then(|v| v.as_str())
            .and_then(ShellIntegrationMode::parse)
            .unwrap_or(defaults.mode);

        let feature = |key: &str, default: bool| {
            table
                .and_then(|t| t.get(key))
                .and_then(|v| v.as_bool())
                .unwrap_or(default)
        };
        let d = defaults.features;
        let features = ShellFeatures {
            cursor: feature("cursor", d.cursor),
            title: feature("title", d.title),
            sudo: feature("sudo", d.sudo),
            ssh_env: feature("ssh-env", d.ssh_env),
        };

        ShellIntegrationConfig { mode, features }
    }

    /// Parses the optional `[keybindings]` table into a `Keymap`, starting from the
    /// defaults. Each entry maps a chord string to an action name; the special action
    /// `"unbind"`/`"none"` removes a binding. Invalid individual entries warn and are
    /// skipped without discarding the rest of the table or the defaults.
    fn parse_keybindings(parsed: &toml::Value) -> Keymap {
        let mut keymap = Keymap::default();

        let table = match parsed.get("keybindings").and_then(|v| v.as_table()) {
            Some(table) => table,
            None => return keymap,
        };

        for (chord, value) in table {
            let Some(bind) = Keybinding::parse(chord) else {
                eprintln!("warning: invalid keybinding chord '{}', ignoring", chord);
                continue;
            };

            let Some(action_name) = value.as_str() else {
                eprintln!(
                    "warning: keybinding '{}' must map to a string action, ignoring",
                    chord
                );
                continue;
            };

            if action_name.eq_ignore_ascii_case("unbind")
                || action_name.eq_ignore_ascii_case("none")
            {
                keymap.unbind(&bind);
                continue;
            }

            match Action::from_name(action_name) {
                Some(action) => keymap.set(bind, action),
                None => {
                    eprintln!(
                        "warning: unknown keybinding action '{}' for '{}', ignoring",
                        action_name, chord
                    );
                }
            }
        }

        keymap
    }

    fn parse_palette(parsed: &toml::Value) -> TerminalPalette {
        let palette = parsed.get("palette");

        let foreground = parse_hex(palette, "foreground", "#D8DEE9");
        let background = parse_hex(palette, "background", "#2E3440");
        let cursor = parse_hex(palette, "cursor", "#81A1C1");

        let ansi_names = [
            "black",
            "red",
            "green",
            "yellow",
            "blue",
            "magenta",
            "cyan",
            "white",
            "bright_black",
            "bright_red",
            "bright_green",
            "bright_yellow",
            "bright_blue",
            "bright_magenta",
            "bright_cyan",
            "bright_white",
        ];

        let nord_defaults = [
            "#3B4252", "#BF616A", "#A3BE8C", "#EBCB8B", "#81A1C1", "#B48EAD", "#88C0D0", "#E5E9F0",
            "#4C566A", "#BF616A", "#A3BE8C", "#EBCB8B", "#81A1C1", "#B48EAD", "#8FBCBB", "#ECEFF4",
        ];

        let mut ansi_colors = [[0.0; 4]; 16];
        for (i, name) in ansi_names.iter().enumerate() {
            ansi_colors[i] = parse_hex(palette, name, nord_defaults[i]);
        }

        let mut terminal_palette = TerminalPalette::nord();
        terminal_palette.foreground = foreground;
        terminal_palette.background = background;
        terminal_palette.cursor = cursor;
        terminal_palette.ansi_colors = ansi_colors;
        // Optional selection-overlay tint. The configured RGB is applied at the default
        // translucent alpha so the overlay keeps reading as a tint, not an opaque fill.
        if let Some(value) = palette
            .and_then(|p| p.get("selection"))
            .and_then(|v| v.as_str())
            && let Some(mut color) = try_hex_str_to_rgba(value)
        {
            color[3] = TerminalPalette::DEFAULT_SELECTION[3];
            terminal_palette.selection = color;
        }
        terminal_palette
    }

    fn parse_window_chrome(parsed: &toml::Value) -> WindowChromeConfig {
        let defaults = WindowChromeConfig::default();
        let window = parsed.get("window");

        let blur = window
            .and_then(|w| w.get("blur"))
            .and_then(|v| v.as_bool())
            .unwrap_or(defaults.blur);

        let opacity = parse_float_range(window, "opacity", defaults.opacity, 0.0, 1.0);

        WindowChromeConfig { blur, opacity }
    }

    fn parse_pane_chrome(parsed: &toml::Value) -> PaneChromeConfig {
        let defaults = PaneChromeConfig::default();
        let panes = parsed.get("panes");
        let border = panes.and_then(|p| p.get("border"));

        let gap = panes
            .and_then(|p| p.get("gap"))
            .and_then(|v| v.as_integer())
            .and_then(|v| u32::try_from(v).ok())
            .filter(|v| *v <= 64)
            .unwrap_or(defaults.gap);

        let radius = parse_float_range(panes, "radius", defaults.radius, 0.0, 64.0);
        let border_width =
            parse_float_range(panes, "border_width", defaults.border_width, 0.0, 8.0);

        let inactive_rgb = parse_hex(border, "inactive", "#FFFFFF");
        let inactive_alpha = parse_float_range(
            border,
            "inactive_alpha",
            defaults.inactive_border[3],
            0.0,
            1.0,
        );
        let focused_rgb = parse_hex(border, "focused", "#FFFFFF");
        let focused_alpha = parse_float_range(
            border,
            "focused_alpha",
            defaults.focused_border[3],
            0.0,
            1.0,
        );

        let inactive_border = [
            inactive_rgb[0],
            inactive_rgb[1],
            inactive_rgb[2],
            inactive_alpha,
        ];
        let focused_border = [
            focused_rgb[0],
            focused_rgb[1],
            focused_rgb[2],
            focused_alpha,
        ];

        PaneChromeConfig {
            gap,
            radius,
            border_width,
            inactive_border,
            focused_border,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            palette: TerminalPalette::nord(),
            font_family: "JetBrains Mono".to_string(),
            font_size: 14.0,
            window: WindowChromeConfig::default(),
            panes: PaneChromeConfig::default(),
            keymap: Keymap::default(),
            shell_integration: ShellIntegrationConfig::default(),
        }
    }
}

impl Default for WindowChromeConfig {
    fn default() -> Self {
        Self {
            blur: true,
            opacity: 0.88,
        }
    }
}

impl Default for PaneChromeConfig {
    fn default() -> Self {
        Self {
            gap: 6,
            radius: 10.0,
            border_width: 1.0,
            inactive_border: [1.0, 1.0, 1.0, 0.12],
            focused_border: [1.0, 1.0, 1.0, 0.45],
        }
    }
}

fn config_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("oh-my-terminal")
        .join("config.toml")
}

fn parse_float_range(
    table: Option<&toml::Value>,
    key: &str,
    default: f32,
    min: f32,
    max: f32,
) -> f32 {
    table
        .and_then(|t| t.get(key))
        .and_then(|v| v.as_float().or_else(|| v.as_integer().map(|i| i as f64)))
        .filter(|value| value.is_finite() && *value >= min as f64 && *value <= max as f64)
        .unwrap_or(default as f64) as f32
}

fn parse_hex(palette: Option<&toml::Value>, key: &str, default: &str) -> [f32; 4] {
    let hex = palette
        .and_then(|p| p.get(key))
        .and_then(|v| v.as_str())
        .unwrap_or(default);
    match try_hex_str_to_rgba(hex) {
        Some(color) => color,
        None => {
            eprintln!(
                "warning: invalid color '{}' for palette.{}, using {}",
                hex, key, default
            );
            try_hex_str_to_rgba(default).expect("built-in palette colors must be valid")
        }
    }
}

#[cfg(test)]
fn hex_str_to_rgba(hex: &str) -> [f32; 4] {
    try_hex_str_to_rgba(hex).unwrap_or([0.0, 0.0, 0.0, 1.0])
}

fn try_hex_str_to_rgba(hex: &str) -> Option<[f32; 4]> {
    let hex = hex.trim_start_matches('#');
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some([r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0])
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::keyboard::{Key, ModifiersState, NamedKey, SmolStr};

    #[test]
    fn defaults_without_file() {
        let config = Config::default();
        assert_eq!(config.font_family, "JetBrains Mono");
        assert_eq!(config.font_size, 14.0);
        assert_eq!(config.palette.foreground, hex_str_to_rgba("#D8DEE9"));
        assert_eq!(config.palette.background, hex_str_to_rgba("#2E3440"));
    }

    #[test]
    fn parse_minimal_toml() {
        let toml = r#"
[font]
family = "JetBrains Mono"
size = 12.0
"#;
        let config = Config::parse(toml);
        assert_eq!(config.font_family, "JetBrains Mono");
        assert_eq!(config.font_size, 12.0);
        assert_eq!(config.palette.foreground, hex_str_to_rgba("#D8DEE9"));
    }

    #[test]
    fn parse_integer_font_size() {
        let toml = r#"
[font]
size = 24
"#;
        let config = Config::parse(toml);
        assert_eq!(config.font_size, 24.0);
    }

    #[test]
    fn parse_legacy_flat_font_config() {
        let toml = r#"
font-family = "JetBrains Mono"
font-size = 24.0
"#;
        let config = Config::parse(toml);
        assert_eq!(config.font_family, "JetBrains Mono");
        assert_eq!(config.font_size, 24.0);
    }

    #[test]
    fn invalid_font_sizes_fall_back_to_default() {
        for size in ["0", "-2", "1e100"] {
            let toml = format!("[font]\nsize = {size}\n");
            let config = Config::parse(&toml);
            assert_eq!(config.font_size, 14.0);
        }
    }

    #[test]
    fn parse_custom_palette() {
        let toml = r##"
[palette]
foreground = "#FFFFFF"
background = "#111111"
red = "#FF0000"
"##;
        let config = Config::parse(toml);
        assert_eq!(config.palette.foreground, [1.0, 1.0, 1.0, 1.0]);
        assert_eq!(config.palette.background, hex_str_to_rgba("#111111"));
        assert_eq!(config.palette.ansi_colors[1], [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(config.palette.ansi_colors[2], hex_str_to_rgba("#A3BE8C"));
    }

    #[test]
    fn hex_parsing() {
        assert_eq!(
            hex_str_to_rgba("#D8DEE9"),
            [216.0 / 255.0, 222.0 / 255.0, 233.0 / 255.0, 1.0]
        );
        assert_eq!(hex_str_to_rgba("#000000"), [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(hex_str_to_rgba("#FFFFFF"), [1.0, 1.0, 1.0, 1.0]);
        assert_eq!(
            hex_str_to_rgba("D8DEE9"),
            [216.0 / 255.0, 222.0 / 255.0, 233.0 / 255.0, 1.0]
        );
    }

    #[test]
    fn invalid_hex_colors_fall_back_individually() {
        let toml = r##"
[palette]
foreground = "#XYZXYZ"
red = "💥💥"
"##;
        let config = Config::parse(toml);
        assert_eq!(config.palette.foreground, hex_str_to_rgba("#D8DEE9"));
        assert_eq!(config.palette.ansi_colors[1], hex_str_to_rgba("#BF616A"));
    }

    #[test]
    fn defaults_include_window_and_pane_chrome() {
        let config = Config::default();
        assert!(config.window.blur);
        assert_eq!(config.window.opacity, 0.88);
        assert_eq!(config.panes.gap, 6);
        assert_eq!(config.panes.radius, 10.0);
        assert_eq!(config.panes.border_width, 1.0);
        assert_eq!(config.panes.inactive_border, [1.0, 1.0, 1.0, 0.12]);
        assert_eq!(config.panes.focused_border, [1.0, 1.0, 1.0, 0.45]);
    }

    #[test]
    fn parse_window_and_pane_chrome() {
        let toml = r##"
[window]
blur = false
opacity = 0.72

[panes]
gap = 10
radius = 14.5
border_width = 2.0

[panes.border]
inactive = "#112233"
inactive_alpha = 0.2
focused = "#FFFFFF"
focused_alpha = 0.6
"##;

        let config = Config::parse(toml);
        assert!(!config.window.blur);
        assert_eq!(config.window.opacity, 0.72);
        assert_eq!(config.panes.gap, 10);
        assert_eq!(config.panes.radius, 14.5);
        assert_eq!(config.panes.border_width, 2.0);
        assert_eq!(
            config.panes.inactive_border,
            [17.0 / 255.0, 34.0 / 255.0, 51.0 / 255.0, 0.2]
        );
        assert_eq!(config.panes.focused_border, [1.0, 1.0, 1.0, 0.6]);
    }

    #[test]
    fn invalid_chrome_values_fall_back_individually() {
        let toml = r##"
[window]
blur = true
opacity = 2.0

[panes]
gap = 999
radius = -1.0
border_width = 99.0

[panes.border]
inactive = "#ABCDEF"
inactive_alpha = -0.1
focused = "not-a-color"
focused_alpha = 1.2
"##;

        let config = Config::parse(toml);
        assert!(config.window.blur);
        assert_eq!(config.window.opacity, 0.88);
        assert_eq!(config.panes.gap, 6);
        assert_eq!(config.panes.radius, 10.0);
        assert_eq!(config.panes.border_width, 1.0);
        assert_eq!(
            config.panes.inactive_border,
            [171.0 / 255.0, 205.0 / 255.0, 239.0 / 255.0, 0.12]
        );
        assert_eq!(config.panes.focused_border, [1.0, 1.0, 1.0, 0.45]);
    }

    #[test]
    fn malformed_toml_falls_back() {
        let config = Config::parse("this is not toml {{{");
        assert_eq!(config.font_family, "JetBrains Mono");
    }

    // --- [keybindings] parsing ---

    fn char_key(s: &str) -> Key {
        Key::Character(SmolStr::new(s))
    }

    #[test]
    fn keybindings_override_binds_new_chord() {
        let toml = r#"
[keybindings]
"ctrl+shift+v" = "paste"
"#;
        let config = Config::parse(toml);
        let mods = ModifiersState::CONTROL | ModifiersState::SHIFT;
        // New chord bound to an existing action.
        assert_eq!(
            config.keymap.lookup(mods, &char_key("v")),
            Some(Action::Paste)
        );
        // The default shift+insert -> Paste still works.
        assert_eq!(
            config
                .keymap
                .lookup(ModifiersState::SHIFT, &Key::Named(NamedKey::Insert)),
            Some(Action::Paste)
        );
    }

    #[test]
    fn keybindings_unbind_removes_default() {
        let toml = r#"
[keybindings]
"ctrl+shift+c" = "unbind"
"#;
        let config = Config::parse(toml);
        let mods = ModifiersState::CONTROL | ModifiersState::SHIFT;
        // The default copy binding is gone.
        assert_eq!(config.keymap.lookup(mods, &char_key("c")), None);
        // Another default (ctrl+shift+enter -> Split) survives.
        assert_eq!(
            config.keymap.lookup(mods, &Key::Named(NamedKey::Enter)),
            Some(Action::Split)
        );
    }

    #[test]
    fn keybindings_none_alias_is_case_insensitive() {
        let toml = r#"
[keybindings]
"shift+insert" = "NONE"
"#;
        let config = Config::parse(toml);
        assert_eq!(
            config
                .keymap
                .lookup(ModifiersState::SHIFT, &Key::Named(NamedKey::Insert)),
            None
        );
    }

    #[test]
    fn keybindings_invalid_entries_are_skipped_individually() {
        let toml = r#"
[keybindings]
"notakey" = "copy"
"ctrl+shift+x" = "frobnicate"
"ctrl+shift+v" = "paste"
"#;
        let config = Config::parse(toml);
        let mods = ModifiersState::CONTROL | ModifiersState::SHIFT;
        // The valid entry in the same table is applied.
        assert_eq!(
            config.keymap.lookup(mods, &char_key("v")),
            Some(Action::Paste)
        );
        // The bogus action chord was not bound.
        assert_eq!(config.keymap.lookup(mods, &char_key("x")), None);
        // Surviving defaults are untouched.
        assert_eq!(
            config.keymap.lookup(mods, &char_key("c")),
            Some(Action::Copy)
        );
    }

    #[test]
    fn no_keybindings_table_yields_defaults() {
        let toml = r#"
[font]
size = 12.0
"#;
        let config = Config::parse(toml);
        let mods = ModifiersState::CONTROL | ModifiersState::SHIFT;
        assert_eq!(
            config.keymap.lookup(mods, &char_key("c")),
            Some(Action::Copy)
        );
        assert_eq!(
            config.keymap.lookup(mods, &Key::Named(NamedKey::Enter)),
            Some(Action::Split)
        );
        assert_eq!(
            config
                .keymap
                .lookup(ModifiersState::empty(), &Key::Named(NamedKey::PageUp)),
            Some(Action::ScrollPageUp)
        );
    }
}
