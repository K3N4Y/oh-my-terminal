//! Shell integration (OSC 133): auto-injection of per-shell startup scripts.
//!
//! The terminal can wire a running shell to emit OSC 133 semantic-prompt marks (and OSC 7 cwd,
//! cursor shaping, a `sudo`/`ssh` wrapper) without the user editing any dotfile. It does so the
//! way Ghostty and Kitty do — by materializing small integration scripts to a data directory
//! and pointing the shell at them through environment variables (and, for bash, one argument):
//!
//! - **bash** — launched with `--posix` and `ENV` pointing at our script. POSIX mode skips every
//!   normal startup file, so the script takes over first and then *replays* bash's real startup
//!   sequence itself (sourcing `~/.bashrc` / profiles in the correct order). Nothing the user
//!   configured is clobbered.
//! - **zsh** — `ZDOTDIR` is pointed at our directory; our `.zshenv` restores the real `ZDOTDIR`,
//!   sources the user's `.zshenv`, then defers hook installation until after their `.zshrc`.
//! - **fish / nushell** — our directory is prepended to `XDG_DATA_DIRS`; the shell auto-loads
//!   `fish/vendor_conf.d/*.fish` / `nushell/vendor/autoload/*.nu` from it.
//!
//! All of this is best-effort and fails open: if the scripts cannot be written or the shell is
//! unrecognized, the command is returned unchanged and the shell starts exactly as before.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use terminal_pty::CommandSpec;

/// The integration scripts, embedded at build time and materialized to disk at runtime so the
/// shells can source them. The on-disk layout mirrors these paths.
const BASH_SCRIPT: &str = include_str!("../shell-integration/bash/omt.bash");
const ZSH_ZSHENV: &str = include_str!("../shell-integration/zsh/.zshenv");
const ZSH_INTEGRATION: &str = include_str!("../shell-integration/zsh/omt-integration");
const FISH_SCRIPT: &str =
    include_str!("../shell-integration/fish/vendor_conf.d/omt-shell-integration.fish");
const NU_SCRIPT: &str = include_str!("../shell-integration/nushell/vendor/autoload/omt.nu");

/// A shell whose integration we know how to inject.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellKind {
    Bash,
    Zsh,
    Fish,
    Nushell,
}

impl ShellKind {
    /// Detect the shell from a program path's basename (e.g. `/usr/bin/zsh` → `Zsh`). A leading
    /// `-` (the login-shell argv convention) is tolerated. Unrecognized shells yield `None`.
    pub fn from_program(program: &OsStr) -> Option<ShellKind> {
        let name = Path::new(program).file_name()?.to_str()?;
        let name = name.strip_prefix('-').unwrap_or(name);
        match name {
            "bash" => Some(ShellKind::Bash),
            "zsh" => Some(ShellKind::Zsh),
            "fish" => Some(ShellKind::Fish),
            "nu" | "nushell" => Some(ShellKind::Nushell),
            _ => None,
        }
    }

    /// The config token (`"bash"`, `"zsh"`, …) used to force this shell.
    fn from_token(token: &str) -> Option<ShellKind> {
        match token {
            "bash" => Some(ShellKind::Bash),
            "zsh" => Some(ShellKind::Zsh),
            "fish" => Some(ShellKind::Fish),
            "nu" | "nushell" => Some(ShellKind::Nushell),
            _ => None,
        }
    }
}

/// How the shell to integrate is chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellIntegrationMode {
    /// Integration disabled entirely.
    Off,
    /// Detect the shell from the launched program (the default).
    Detect,
    /// Always inject a specific shell's integration, regardless of the program.
    Force(ShellKind),
}

impl ShellIntegrationMode {
    /// Parse a config value (`"off"`/`"none"`/`"false"`, `"detect"`/`"true"`, or a shell name).
    pub fn parse(value: &str) -> Option<ShellIntegrationMode> {
        match value.to_ascii_lowercase().as_str() {
            "off" | "none" | "false" | "disabled" => Some(ShellIntegrationMode::Off),
            "detect" | "true" | "on" | "auto" => Some(ShellIntegrationMode::Detect),
            other => ShellKind::from_token(other).map(ShellIntegrationMode::Force),
        }
    }
}

/// The optional, individually-toggleable behaviors layered on top of the OSC 133 marks (which
/// are always emitted when integration loads). Names match the `OMT_SHELL_FEATURES` tokens the
/// scripts test for. Defaults mirror Ghostty: cursor + title on, sudo + ssh off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellFeatures {
    /// Bar cursor at the prompt, block cursor while a command runs.
    pub cursor: bool,
    /// Set the window/tab title to the working directory at each prompt.
    pub title: bool,
    /// Wrap `sudo` to preserve the terminal environment across its scrub.
    pub sudo: bool,
    /// Wrap `ssh` to forward COLORTERM / terminal identification to the remote.
    pub ssh_env: bool,
}

impl Default for ShellFeatures {
    fn default() -> Self {
        ShellFeatures {
            cursor: true,
            title: true,
            sudo: false,
            ssh_env: false,
        }
    }
}

impl ShellFeatures {
    /// Render the enabled features as the comma-separated `OMT_SHELL_FEATURES` value.
    fn to_csv(self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if self.cursor {
            parts.push("cursor");
        }
        if self.title {
            parts.push("title");
        }
        if self.sudo {
            parts.push("sudo");
        }
        if self.ssh_env {
            parts.push("ssh-env");
        }
        parts.join(",")
    }
}

/// Parsed `[shell-integration]` configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellIntegrationConfig {
    pub mode: ShellIntegrationMode,
    pub features: ShellFeatures,
}

impl Default for ShellIntegrationConfig {
    fn default() -> Self {
        ShellIntegrationConfig {
            mode: ShellIntegrationMode::Detect,
            features: ShellFeatures::default(),
        }
    }
}

/// Prepared shell integration: the on-disk resources directory plus the resolved config. Built
/// once at startup; [`Self::apply`] then decorates each spawned shell command.
pub struct ShellIntegration {
    /// Root of the materialized scripts (`…/oh-my-terminal/shell-integration`). `None` when
    /// integration is off or the scripts could not be written — both make `apply` a no-op.
    resources_dir: Option<PathBuf>,
    config: ShellIntegrationConfig,
}

impl ShellIntegration {
    /// Resolve config and, unless disabled, materialize the integration scripts to disk. Any
    /// I/O failure degrades to a disabled integration (logged, never fatal).
    pub fn prepare(config: ShellIntegrationConfig) -> Self {
        if config.mode == ShellIntegrationMode::Off {
            return ShellIntegration {
                resources_dir: None,
                config,
            };
        }
        let resources_dir = match materialize_scripts() {
            Ok(dir) => Some(dir),
            Err(e) => {
                tracing::warn!("shell integration disabled: could not write scripts: {}", e);
                None
            }
        };
        ShellIntegration {
            resources_dir,
            config,
        }
    }

    /// Decorate `command` with the environment (and, for bash, the argument) that loads this
    /// shell's integration. Returns it unchanged when integration is disabled or the program is
    /// not a recognized shell.
    pub fn apply(&self, command: CommandSpec) -> CommandSpec {
        let Some(root) = self.resources_dir.as_ref() else {
            return command;
        };
        let kind = match self.config.mode {
            ShellIntegrationMode::Off => return command,
            ShellIntegrationMode::Force(kind) => kind,
            ShellIntegrationMode::Detect => match ShellKind::from_program(command.program()) {
                Some(kind) => kind,
                None => return command,
            },
        };

        // Common environment shared by every shell's script.
        let command = command
            .env("OMT_SHELL_FEATURES", self.config.features.to_csv())
            .env("OMT_SHELL_INTEGRATION", "1")
            .env("OMT_RESOURCES_DIR", root)
            .env("TERM_PROGRAM", "oh-my-terminal")
            .env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"));

        match kind {
            ShellKind::Bash => apply_bash(command, root),
            ShellKind::Zsh => apply_zsh(command, root),
            ShellKind::Fish | ShellKind::Nushell => apply_xdg(command, root),
        }
    }
}

/// bash: `--posix` + `ENV` pointing at our script, plus the inject marker and HISTFILE fixup.
fn apply_bash(mut command: CommandSpec, root: &Path) -> CommandSpec {
    // `--posix` is a bash *long* option: bash only honors it ahead of the short options
    // (`-l`, `-i`, `-c`, …), so it must lead the argument list rather than be appended after.
    // Today bash is spawned with no prior args, but prepend anyway so a future login/interactive
    // flag can't silently disable POSIX mode — and with it the `ENV`-based integration below.
    let mut args = vec![OsString::from("--posix")];
    args.extend(command.arguments().iter().cloned());
    command = command.args(args);
    if let Some(prev_env) = std::env::var_os("ENV") {
        command = command.env("OMT_BASH_ENV", prev_env);
    }
    command = command
        .env("ENV", root.join("bash/omt.bash"))
        .env("OMT_BASH_INJECT", "1");
    // In POSIX mode bash would default HISTFILE to ~/.sh_history; pin it to the usual file and
    // tell the script to un-export it so children don't inherit our setting.
    if std::env::var_os("HISTFILE").is_none()
        && let Some(home) = std::env::var_os("HOME")
    {
        let mut histfile = PathBuf::from(home);
        histfile.push(".bash_history");
        command = command
            .env("HISTFILE", histfile)
            .env("OMT_BASH_UNEXPORT_HISTFILE", "1");
    }
    command
}

/// zsh: point `ZDOTDIR` at our directory, preserving any prior value for the bootstrap to
/// restore.
fn apply_zsh(mut command: CommandSpec, root: &Path) -> CommandSpec {
    if let Some(prev) = std::env::var_os("ZDOTDIR") {
        command = command.env("OMT_ZSH_ZDOTDIR", prev);
    }
    command.env("ZDOTDIR", root.join("zsh"))
}

/// fish / nushell: prepend our directory to `XDG_DATA_DIRS` so the shell auto-loads the vendor
/// script, recording the exact entry so the script can strip it back out for children.
fn apply_xdg(command: CommandSpec, root: &Path) -> CommandSpec {
    let integ = root.as_os_str();
    let new_dirs = match std::env::var_os("XDG_DATA_DIRS") {
        Some(existing) if !existing.is_empty() => {
            let mut s = OsString::from(integ);
            s.push(":");
            s.push(existing);
            s
        }
        // Prepend to the spec default rather than leaving it unset, so the system data dirs
        // are not lost when the variable was previously empty.
        _ => {
            let mut s = OsString::from(integ);
            s.push(":/usr/local/share:/usr/share");
            s
        }
    };
    command
        .env("OMT_SHELL_INTEGRATION_XDG_DIR", integ)
        .env("XDG_DATA_DIRS", new_dirs)
}

/// Write the embedded scripts to `<data>/oh-my-terminal/shell-integration`, overwriting any
/// previous copy so the scripts always match this binary. Returns the root directory.
fn materialize_scripts() -> std::io::Result<PathBuf> {
    let root = resolve_root(dirs::data_dir())?;

    let files: &[(&str, &str)] = &[
        ("bash/omt.bash", BASH_SCRIPT),
        ("zsh/.zshenv", ZSH_ZSHENV),
        ("zsh/omt-integration", ZSH_INTEGRATION),
        ("fish/vendor_conf.d/omt-shell-integration.fish", FISH_SCRIPT),
        ("nushell/vendor/autoload/omt.nu", NU_SCRIPT),
    ];

    for (rel, contents) in files {
        let path = root.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, contents)?;
    }

    Ok(root)
}

/// Resolve the scripts root under the user data directory. Fails (which disables integration via
/// [`ShellIntegration::prepare`]) when no data directory is available, rather than falling back to
/// the current working directory: that cwd could be untrusted or world-writable, and writing shell
/// startup scripts there and then sourcing them is a code-execution vector.
fn resolve_root(data_dir: Option<PathBuf>) -> std::io::Result<PathBuf> {
    let Some(data_dir) = data_dir else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "no user data directory (set $HOME or $XDG_DATA_HOME)",
        ));
    };
    Ok(data_dir.join("oh-my-terminal").join("shell-integration"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_shell_from_path_basename() {
        assert_eq!(
            ShellKind::from_program(OsStr::new("/usr/bin/bash")),
            Some(ShellKind::Bash)
        );
        assert_eq!(
            ShellKind::from_program(OsStr::new("/bin/zsh")),
            Some(ShellKind::Zsh)
        );
        assert_eq!(
            ShellKind::from_program(OsStr::new("fish")),
            Some(ShellKind::Fish)
        );
        // Login-shell argv convention: a leading dash is stripped.
        assert_eq!(
            ShellKind::from_program(OsStr::new("-bash")),
            Some(ShellKind::Bash)
        );
        assert_eq!(
            ShellKind::from_program(OsStr::new("/usr/local/bin/nu")),
            Some(ShellKind::Nushell)
        );
        assert_eq!(ShellKind::from_program(OsStr::new("/bin/dash")), None);
    }

    #[test]
    fn mode_parses_config_tokens() {
        assert_eq!(
            ShellIntegrationMode::parse("detect"),
            Some(ShellIntegrationMode::Detect)
        );
        assert_eq!(
            ShellIntegrationMode::parse("OFF"),
            Some(ShellIntegrationMode::Off)
        );
        assert_eq!(
            ShellIntegrationMode::parse("none"),
            Some(ShellIntegrationMode::Off)
        );
        assert_eq!(
            ShellIntegrationMode::parse("zsh"),
            Some(ShellIntegrationMode::Force(ShellKind::Zsh))
        );
        assert_eq!(ShellIntegrationMode::parse("emacs"), None);
    }

    #[test]
    fn features_csv_lists_enabled_only() {
        assert_eq!(ShellFeatures::default().to_csv(), "cursor,title");
        let all = ShellFeatures {
            cursor: true,
            title: true,
            sudo: true,
            ssh_env: true,
        };
        assert_eq!(all.to_csv(), "cursor,title,sudo,ssh-env");
        let none = ShellFeatures {
            cursor: false,
            title: false,
            sudo: false,
            ssh_env: false,
        };
        assert_eq!(none.to_csv(), "");
    }

    #[test]
    fn resolve_root_fails_without_data_dir_instead_of_using_cwd() {
        // No data dir → integration must be reported unavailable (Err), never silently sourced
        // from the cwd, which could be untrusted or world-writable.
        assert!(resolve_root(None).is_err());
        // With a data dir, the root nests our scripts beneath it.
        let root = resolve_root(Some(PathBuf::from("/data"))).unwrap();
        assert_eq!(
            root,
            PathBuf::from("/data/oh-my-terminal/shell-integration")
        );
    }

    #[test]
    fn apply_bash_keeps_posix_first_before_any_short_options() {
        // bash only honors `--posix` ahead of short options, so it must lead even when the command
        // already carries flags like `-l`. Call apply_bash directly to avoid the resources-dir
        // guard; the root path is irrelevant to argument ordering.
        let command = apply_bash(
            CommandSpec::new("/bin/bash").arg("-l"),
            Path::new("/tmp/omt-resources"),
        );
        assert_eq!(
            command.arguments().first().map(|a| a.as_os_str()),
            Some(OsStr::new("--posix")),
            "--posix must be the first argument, got {:?}",
            command.arguments()
        );
        assert!(
            command.arguments().iter().any(|a| a == "-l"),
            "pre-existing args must be preserved: {:?}",
            command.arguments()
        );
    }

    #[test]
    fn off_mode_leaves_command_untouched() {
        let integration = ShellIntegration::prepare(ShellIntegrationConfig {
            mode: ShellIntegrationMode::Off,
            features: ShellFeatures::default(),
        });
        let command = integration.apply(CommandSpec::new("/bin/bash"));
        assert_eq!(command.program(), OsStr::new("/bin/bash"));
        // No ENV override was added (the env list is empty), so bash starts normally.
        assert!(command.env_value("ENV").is_none());
    }

    #[test]
    fn detect_mode_injects_bash() {
        let integration = ShellIntegration::prepare(ShellIntegrationConfig::default());
        // prepare() may fail to write scripts in a sandbox; only assert when it succeeded.
        if integration.resources_dir.is_none() {
            return;
        }
        let command = integration.apply(CommandSpec::new("/bin/bash"));
        assert!(
            command.env_value("ENV").is_some(),
            "bash must get an ENV override"
        );
        assert!(command.env_value("OMT_BASH_INJECT").is_some());
        assert!(command.env_value("OMT_SHELL_FEATURES").is_some());
        assert!(
            command.arguments().iter().any(|a| a == "--posix"),
            "bash must be launched with --posix"
        );
    }

    #[test]
    fn detect_mode_skips_unknown_shell() {
        let integration = ShellIntegration::prepare(ShellIntegrationConfig::default());
        if integration.resources_dir.is_none() {
            return;
        }
        let command = integration.apply(CommandSpec::new("/bin/dash"));
        assert!(command.env_value("OMT_SHELL_FEATURES").is_none());
        assert!(command.env_value("ENV").is_none());
    }
}
