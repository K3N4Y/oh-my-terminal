use winit::keyboard::{ModifiersState, NamedKey};

pub fn encode_text(text: &str) -> Vec<u8> {
    text.as_bytes().to_vec()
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

fn encode_named_unmodified(key: NamedKey) -> Option<Vec<u8>> {
    match key {
        NamedKey::Enter => Some(b"\r".to_vec()),
        NamedKey::Backspace => Some(b"\x7f".to_vec()),
        NamedKey::Tab => Some(b"\t".to_vec()),
        NamedKey::Space => Some(b" ".to_vec()),
        NamedKey::Escape => Some(b"\x1b".to_vec()),
        NamedKey::ArrowUp => Some(b"\x1b[A".to_vec()),
        NamedKey::ArrowDown => Some(b"\x1b[B".to_vec()),
        NamedKey::ArrowRight => Some(b"\x1b[C".to_vec()),
        NamedKey::ArrowLeft => Some(b"\x1b[D".to_vec()),
        NamedKey::Home => Some(b"\x1b[H".to_vec()),
        NamedKey::End => Some(b"\x1b[F".to_vec()),
        NamedKey::PageUp => Some(b"\x1b[5~".to_vec()),
        NamedKey::PageDown => Some(b"\x1b[6~".to_vec()),
        NamedKey::Delete => Some(b"\x1b[3~".to_vec()),
        NamedKey::Insert => Some(b"\x1b[2~".to_vec()),
        _ => None,
    }
}

pub fn encode_named(key: NamedKey, modifiers: ModifiersState) -> Option<Vec<u8>> {
    let mods = encoding_modifiers(modifiers);
    if mods.is_empty() {
        return encode_named_unmodified(key);
    }

    match key {
        NamedKey::Enter => Some(csi_modified_u(13, mods)),
        NamedKey::Backspace => Some(csi_modified_u(127, mods)),
        NamedKey::Tab => Some(csi_modified_u(9, mods)),
        NamedKey::Space if mods == ModifiersState::CONTROL => Some(vec![0x00]),
        NamedKey::Space => Some(csi_modified_u(32, mods)),
        NamedKey::Escape => Some(csi_modified_u(27, mods)),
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
