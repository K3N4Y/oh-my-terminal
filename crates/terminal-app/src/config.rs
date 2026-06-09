use std::path::PathBuf;
use terminal_renderer::palette::TerminalPalette;

/// Parsed application configuration with sensible Nord defaults.
#[derive(Clone, Debug)]
pub struct Config {
    pub palette: TerminalPalette,
    pub font_family: String,
    pub font_size: f32,
}

impl Config {
    /// Load config from `~/.config/oh-my-terminal/config.toml`.
    /// Falls back to Nord + Iosevka 14pt if the file is missing or malformed.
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
            .unwrap_or("Iosevka")
            .to_string();

        let font_size = parsed
            .get("font")
            .and_then(|f| f.get("size"))
            .and_then(|v| {
                v.as_float()
                    .or_else(|| v.as_integer().map(|i| i as f64))
            })
            .unwrap_or(14.0) as f32;

        let palette = Self::parse_palette(&parsed);

        Self {
            palette,
            font_family,
            font_size,
        }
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
            "#3B4252", "#BF616A", "#A3BE8C", "#EBCB8B", "#81A1C1", "#B48EAD",
            "#88C0D0", "#E5E9F0", "#4C566A", "#BF616A", "#A3BE8C", "#EBCB8B",
            "#81A1C1", "#B48EAD", "#8FBCBB", "#ECEFF4",
        ];

        let mut ansi_hex: [&str; 16] = nord_defaults;
        for (i, name) in ansi_names.iter().enumerate() {
            if let Some(hex) = palette.and_then(|p| p.get(name)).and_then(|v| v.as_str()) {
                ansi_hex[i] = hex;
            }
        }

        TerminalPalette::new(foreground, background, cursor, &ansi_hex)
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            palette: TerminalPalette::nord(),
            font_family: "Iosevka".to_string(),
            font_size: 14.0,
        }
    }
}

fn config_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("oh-my-terminal")
        .join("config.toml")
}

fn parse_hex(palette: Option<&toml::Value>, key: &str, default: &str) -> [f32; 4] {
    let hex = palette
        .and_then(|p| p.get(key))
        .and_then(|v| v.as_str())
        .unwrap_or(default);
    hex_str_to_rgba(hex)
}

fn hex_str_to_rgba(hex: &str) -> [f32; 4] {
    let hex = hex.trim_start_matches('#');
    if hex.len() < 6 {
        return [0.0, 0.0, 0.0, 1.0];
    }
    let r = u8::from_str_radix(&hex[0..2], 16).unwrap_or(0);
    let g = u8::from_str_radix(&hex[2..4], 16).unwrap_or(0);
    let b = u8::from_str_radix(&hex[4..6], 16).unwrap_or(0);
    [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_without_file() {
        let config = Config::default();
        assert_eq!(config.font_family, "Iosevka");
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
        assert_eq!(hex_str_to_rgba("#D8DEE9"), [216.0 / 255.0, 222.0 / 255.0, 233.0 / 255.0, 1.0]);
        assert_eq!(hex_str_to_rgba("#000000"), [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(hex_str_to_rgba("#FFFFFF"), [1.0, 1.0, 1.0, 1.0]);
        assert_eq!(hex_str_to_rgba("D8DEE9"), [216.0 / 255.0, 222.0 / 255.0, 233.0 / 255.0, 1.0]);
    }

    #[test]
    fn malformed_toml_falls_back() {
        let config = Config::parse("this is not toml {{{");
        assert_eq!(config.font_family, "Iosevka");
    }
}
