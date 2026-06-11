use terminal_core::{KeyboardEncodingMode, MouseMode};
use winit::keyboard::{ModifiersState, NamedKey};

pub fn encode_text(text: &str) -> Vec<u8> {
    text.as_bytes().to_vec()
}

pub fn encode_bracketed_paste(text: &str) -> Vec<u8> {
    let mut result = vec![0x1b, b'[', b'2', b'0', b'0', b'~'];
    result.extend_from_slice(text.as_bytes());
    result.extend_from_slice(b"\x1b[201~");
    result
}

/// Read from the system clipboard (or the primary selection when `primary` is true).
/// Mirrors [`write_clipboard`]: prefers Wayland's `wl-paste`, falls back to `xclip`.
pub fn read_clipboard(primary: bool) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let mut wl = std::process::Command::new("wl-paste");
        wl.arg("--no-newline");
        if primary {
            wl.arg("--primary");
        }
        if let Ok(output) = wl.output()
            && output.status.success()
        {
            return String::from_utf8(output.stdout).ok();
        }
        if let Ok(output) = std::process::Command::new("xclip")
            .args([
                "-o",
                "-selection",
                if primary { "primary" } else { "clipboard" },
            ])
            .output()
            && output.status.success()
        {
            return String::from_utf8(output.stdout).ok();
        }
        None
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = primary;
        None
    }
}

#[cfg(target_os = "linux")]
fn run_clipboard_command(mut cmd: std::process::Command, text: &str) -> bool {
    use std::io::Write;
    use std::process::Stdio;

    let Ok(mut child) = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };

    let wrote_stdin = child
        .stdin
        .take()
        .is_some_and(|mut stdin| stdin.write_all(text.as_bytes()).is_ok());

    matches!(child.wait(), Ok(status) if wrote_stdin && status.success())
}

/// Write `text` to the system clipboard (used by the OSC 52 write path). `primary`
/// selects the primary selection instead of the clipboard. Mirrors [`read_clipboard`]:
/// prefers Wayland's `wl-copy`, falls back to `xclip`.
///
/// Runs on a detached thread: `xclip` does not daemonize — it keeps serving the
/// selection until ownership changes — so waiting on it inline would block the caller
/// (the UI event loop) indefinitely.
pub fn write_clipboard(text: &str, primary: bool) {
    #[cfg(target_os = "linux")]
    {
        let text = text.to_string();
        std::thread::spawn(move || {
            let mut wl = std::process::Command::new("wl-copy");
            if primary {
                wl.arg("--primary");
            }
            if run_clipboard_command(wl, &text) {
                return;
            }
            let mut xclip = std::process::Command::new("xclip");
            xclip.args([
                "-i",
                "-selection",
                if primary { "primary" } else { "clipboard" },
            ]);
            run_clipboard_command(xclip, &text);
        });
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (text, primary);
}

/// Schemes we are willing to hand to `xdg-open`. A program can emit an arbitrary URI via
/// OSC 8, so we refuse anything outside this allowlist rather than launch a handler for an
/// attacker-chosen scheme on the user's click.
const OPENABLE_SCHEMES: [&str; 6] = ["http", "https", "ftp", "ftps", "file", "mailto"];

/// True if `url` begins with an allowlisted scheme (case-insensitive), e.g. `https://…`
/// or `mailto:…`.
fn url_scheme_is_openable(url: &str) -> bool {
    let Some((scheme, _)) = url.split_once(':') else {
        return false;
    };
    OPENABLE_SCHEMES
        .iter()
        .any(|s| scheme.eq_ignore_ascii_case(s))
}

/// Open a URL in the user's default handler via `xdg-open`, off the UI thread. Silently
/// ignores URLs whose scheme is not in [`OPENABLE_SCHEMES`].
pub fn open_url(url: &str) {
    if !url_scheme_is_openable(url) {
        tracing::debug!("refusing to open URL with disallowed scheme: {url}");
        return;
    }
    #[cfg(target_os = "linux")]
    {
        let url = url.to_string();
        std::thread::spawn(move || {
            use std::process::Stdio;
            let _ = std::process::Command::new("xdg-open")
                .arg(&url)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
        });
    }
    #[cfg(not(target_os = "linux"))]
    let _ = url;
}

fn encoding_modifiers(modifiers: ModifiersState) -> ModifiersState {
    (ModifiersState::SHIFT | ModifiersState::ALT | ModifiersState::CONTROL) & modifiers
}

fn modifier_param(modifiers: ModifiersState) -> u8 {
    let mut bits = 0u8;
    if modifiers.contains(ModifiersState::SHIFT) {
        bits |= 1;
    }
    if modifiers.contains(ModifiersState::ALT) {
        bits |= 2;
    }
    if modifiers.contains(ModifiersState::CONTROL) {
        bits |= 4;
    }
    1 + bits
}

fn csi_modified_letter(letter: u8, modifiers: ModifiersState) -> Vec<u8> {
    format!("\x1b[1;{}{}", modifier_param(modifiers), letter as char).into_bytes()
}

fn csi_modified_tilde(code: u8, modifiers: ModifiersState) -> Vec<u8> {
    format!("\x1b[{code};{}~", modifier_param(modifiers)).into_bytes()
}

fn csi_modified_u(code: u8, modifiers: ModifiersState) -> Vec<u8> {
    format!("\x1b[{code};{}u", modifier_param(modifiers)).into_bytes()
}

fn modify_other_keys_sequence(code: u8, modifiers: ModifiersState) -> Vec<u8> {
    format!("\x1b[27;{};{code}~", modifier_param(modifiers)).into_bytes()
}

type KeySeqSet<'a> = (&'a [u8], &'a [u8], &'a [u8], &'a [u8], &'a [u8], &'a [u8]);

fn encode_named_unmodified(key: NamedKey, application_cursor: bool) -> Option<Vec<u8>> {
    // In DEC application cursor mode (DECCKM, `?1`) the cursor and Home/End keys
    // emit SS3-prefixed sequences (`ESC O <letter>`) instead of the normal CSI
    // sequences (`ESC [ <letter>`). This only applies to unmodified presses.
    let (arrow_up, arrow_down, arrow_right, arrow_left, home, end): KeySeqSet<'_> =
        if application_cursor {
            (
                b"\x1bOA", b"\x1bOB", b"\x1bOC", b"\x1bOD", b"\x1bOH", b"\x1bOF",
            )
        } else {
            (
                b"\x1b[A", b"\x1b[B", b"\x1b[C", b"\x1b[D", b"\x1b[H", b"\x1b[F",
            )
        };
    match key {
        NamedKey::Enter => Some(b"\r".to_vec()),
        NamedKey::Backspace => Some(b"\x7f".to_vec()),
        NamedKey::Tab => Some(b"\t".to_vec()),
        NamedKey::Space => Some(b" ".to_vec()),
        NamedKey::Escape => Some(b"\x1b".to_vec()),
        NamedKey::ArrowUp => Some(arrow_up.to_vec()),
        NamedKey::ArrowDown => Some(arrow_down.to_vec()),
        NamedKey::ArrowRight => Some(arrow_right.to_vec()),
        NamedKey::ArrowLeft => Some(arrow_left.to_vec()),
        NamedKey::Home => Some(home.to_vec()),
        NamedKey::End => Some(end.to_vec()),
        NamedKey::PageUp => Some(b"\x1b[5~".to_vec()),
        NamedKey::PageDown => Some(b"\x1b[6~".to_vec()),
        NamedKey::Delete => Some(b"\x1b[3~".to_vec()),
        NamedKey::Insert => Some(b"\x1b[2~".to_vec()),
        _ => None,
    }
}

fn alt_prefix(mut bytes: Vec<u8>, modifiers: ModifiersState) -> Vec<u8> {
    if modifiers.contains(ModifiersState::ALT) {
        let mut prefixed = vec![0x1b];
        prefixed.append(&mut bytes);
        prefixed
    } else {
        bytes
    }
}

fn encode_legacy_modified_named(key: NamedKey, mods: ModifiersState) -> Option<Vec<u8>> {
    match key {
        NamedKey::Enter => Some(alt_prefix(b"\r".to_vec(), mods)),
        NamedKey::Backspace => {
            let byte = if mods.contains(ModifiersState::CONTROL) {
                b'\x08'
            } else {
                b'\x7f'
            };
            Some(alt_prefix(vec![byte], mods))
        }
        NamedKey::Tab if mods.contains(ModifiersState::SHIFT) => {
            Some(alt_prefix(b"\x1b[Z".to_vec(), mods))
        }
        NamedKey::Tab => Some(alt_prefix(b"\t".to_vec(), mods)),
        NamedKey::Space if mods.contains(ModifiersState::CONTROL) => {
            Some(alt_prefix(vec![0x00], mods))
        }
        NamedKey::Space => Some(alt_prefix(b" ".to_vec(), mods)),
        NamedKey::Escape => Some(alt_prefix(b"\x1b".to_vec(), mods)),
        _ => None,
    }
}

pub fn encode_named_with_mode(
    key: NamedKey,
    modifiers: ModifiersState,
    application_cursor: bool,
    keyboard_mode: KeyboardEncodingMode,
) -> Option<Vec<u8>> {
    let mods = encoding_modifiers(modifiers);
    if mods.is_empty() {
        return encode_named_unmodified(key, application_cursor);
    }

    match key {
        NamedKey::Enter if keyboard_mode == KeyboardEncodingMode::CsiU => {
            Some(csi_modified_u(13, mods))
        }
        NamedKey::Enter if keyboard_mode == KeyboardEncodingMode::ModifyOtherKeys => {
            Some(modify_other_keys_sequence(13, mods))
        }
        NamedKey::Backspace if keyboard_mode == KeyboardEncodingMode::CsiU => {
            Some(csi_modified_u(127, mods))
        }
        NamedKey::Backspace if keyboard_mode == KeyboardEncodingMode::ModifyOtherKeys => {
            Some(modify_other_keys_sequence(127, mods))
        }
        NamedKey::Tab if keyboard_mode == KeyboardEncodingMode::CsiU => {
            Some(csi_modified_u(9, mods))
        }
        NamedKey::Tab if keyboard_mode == KeyboardEncodingMode::ModifyOtherKeys => {
            Some(modify_other_keys_sequence(9, mods))
        }
        NamedKey::Space if mods == ModifiersState::CONTROL => Some(vec![0x00]),
        NamedKey::Space if keyboard_mode == KeyboardEncodingMode::CsiU => {
            Some(csi_modified_u(32, mods))
        }
        NamedKey::Space if keyboard_mode == KeyboardEncodingMode::ModifyOtherKeys => {
            Some(modify_other_keys_sequence(32, mods))
        }
        NamedKey::Escape if keyboard_mode == KeyboardEncodingMode::CsiU => {
            Some(csi_modified_u(27, mods))
        }
        NamedKey::Escape if keyboard_mode == KeyboardEncodingMode::ModifyOtherKeys => {
            Some(modify_other_keys_sequence(27, mods))
        }
        NamedKey::Enter
        | NamedKey::Backspace
        | NamedKey::Tab
        | NamedKey::Space
        | NamedKey::Escape => encode_legacy_modified_named(key, mods),
        NamedKey::ArrowUp => Some(csi_modified_letter(b'A', mods)),
        NamedKey::ArrowDown => Some(csi_modified_letter(b'B', mods)),
        NamedKey::ArrowRight => Some(csi_modified_letter(b'C', mods)),
        NamedKey::ArrowLeft => Some(csi_modified_letter(b'D', mods)),
        NamedKey::Home => Some(csi_modified_letter(b'H', mods)),
        NamedKey::End => Some(csi_modified_letter(b'F', mods)),
        NamedKey::PageUp => Some(csi_modified_tilde(5, mods)),
        NamedKey::PageDown => Some(csi_modified_tilde(6, mods)),
        NamedKey::Delete => Some(csi_modified_tilde(3, mods)),
        NamedKey::Insert => Some(csi_modified_tilde(2, mods)),
        _ => None,
    }
}

pub fn encode_named(
    key: NamedKey,
    modifiers: ModifiersState,
    application_cursor: bool,
) -> Option<Vec<u8>> {
    encode_named_with_mode(
        key,
        modifiers,
        application_cursor,
        KeyboardEncodingMode::Legacy,
    )
}

pub fn encode_text_with_modifiers(text: &str, modifiers: ModifiersState) -> Vec<u8> {
    if modifiers.contains(ModifiersState::CONTROL) {
        let bytes = text.as_bytes();
        if let Some(&b) = bytes.first() {
            let ch = b.to_ascii_lowercase();
            if ch.is_ascii_lowercase() {
                return vec![ch - b'a' + 1];
            }
        }
        text.as_bytes().to_vec()
    } else if modifiers.contains(ModifiersState::ALT) {
        let mut result = vec![0x1b];
        result.extend_from_slice(text.as_bytes());
        result
    } else {
        text.as_bytes().to_vec()
    }
}

pub fn encode_sgr_mouse(button: u8, col: u16, row: u16, release: bool) -> Vec<u8> {
    let terminator = if release { b'm' } else { b'M' };
    format!(
        "\x1b[<{};{};{}{}",
        button,
        col.saturating_add(1),
        row.saturating_add(1),
        terminator as char
    )
    .into_bytes()
}

pub fn encode_x10_mouse(button: u8, col: u16, row: u16) -> Vec<u8> {
    vec![
        0x1b,
        b'[',
        b'M',
        button.saturating_add(32).min(223),
        col.saturating_add(33).min(255) as u8,
        row.saturating_add(33).min(255) as u8,
    ]
}

/// URXVT extended encoding (DEC private mode 1015): `CSI button ; col ; row M`.
/// Like X10 the button is offset by 32, but every field is decimal text, so
/// coordinates beyond column/row 223 are not truncated. Release always uses
/// `M` (the button low bits carry the release sentinel `3`).
pub fn encode_urxvt_mouse(button: u8, col: u16, row: u16) -> Vec<u8> {
    format!(
        "\x1b[{};{};{}M",
        button.saturating_add(32),
        col.saturating_add(1),
        row.saturating_add(1),
    )
    .into_bytes()
}

pub fn encode_mouse_report(
    sgr_mouse: bool,
    urxvt_mouse: bool,
    button: u8,
    col: u16,
    row: u16,
    release: bool,
) -> Vec<u8> {
    if sgr_mouse {
        // SGR encoding carries press/release in the terminator, so the raw
        // button value passes through untouched.
        encode_sgr_mouse(button, col, row, release)
    } else {
        // X10 and URXVT both signal release by forcing the low two button bits
        // to the sentinel value 3.
        let button = if release {
            (button & !0x03) | 0x03
        } else {
            button
        };
        if urxvt_mouse {
            encode_urxvt_mouse(button, col, row)
        } else {
            encode_x10_mouse(button, col, row)
        }
    }
}

pub fn should_report_mouse_input(mouse_mode: MouseMode) -> bool {
    mouse_mode != MouseMode::None
}

pub fn motion_report_button(mouse_mode: MouseMode, pressed_button: Option<u8>) -> Option<u8> {
    match mouse_mode {
        MouseMode::AnyEvent => Some(pressed_button.unwrap_or(3)),
        MouseMode::ButtonEvent => pressed_button,
        MouseMode::None | MouseMode::Normal => None,
    }
}

pub fn mouse_cell_position(
    x: f64,
    y: f64,
    cell_width: f32,
    cell_height: f32,
    grid_cols: usize,
    grid_rows: usize,
) -> Option<(u16, u16)> {
    if cell_width <= 0.0 || cell_height <= 0.0 || grid_cols == 0 || grid_rows == 0 {
        return None;
    }

    let col = (x / cell_width as f64).floor().max(0.0) as usize;
    let row = (y / cell_height as f64).floor().max(0.0) as usize;
    Some((
        col.min(grid_cols.saturating_sub(1)) as u16,
        row.min(grid_rows.saturating_sub(1)) as u16,
    ))
}

pub fn mouse_button_with_mods(button: u8, modifiers: ModifiersState, motion: bool) -> u8 {
    let mut bits = button & 0x03;
    if modifiers.contains(ModifiersState::SHIFT) {
        bits |= 0x04;
    }
    if modifiers.contains(ModifiersState::ALT) {
        bits |= 0x08;
    }
    if modifiers.contains(ModifiersState::CONTROL) {
        bits |= 0x10;
    }
    if motion {
        bits |= 0x20;
    }
    bits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_scheme_allowlist_accepts_common_schemes() {
        assert!(url_scheme_is_openable("https://example.com"));
        assert!(url_scheme_is_openable("HTTP://example.com"));
        assert!(url_scheme_is_openable("mailto:a@b.com"));
        assert!(url_scheme_is_openable("file:///etc/hostname"));
    }

    #[test]
    fn url_scheme_allowlist_rejects_dangerous_and_schemeless() {
        assert!(!url_scheme_is_openable("javascript:alert(1)"));
        assert!(!url_scheme_is_openable("data:text/html,<x>"));
        assert!(!url_scheme_is_openable("vscode://evil"));
        assert!(!url_scheme_is_openable("no-scheme-here"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn clipboard_command_reports_child_exit_failure() {
        let mut cmd = std::process::Command::new("sh");
        cmd.args(["-c", "cat >/dev/null; exit 1"]);

        assert!(!run_clipboard_command(cmd, "payload"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn clipboard_command_reports_child_exit_success() {
        let mut cmd = std::process::Command::new("sh");
        cmd.args(["-c", "cat >/dev/null; exit 0"]);

        assert!(run_clipboard_command(cmd, "payload"));
    }
}
