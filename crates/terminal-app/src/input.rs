use winit::keyboard::{ModifiersState, NamedKey};

pub fn encode_text(text: &str) -> Vec<u8> {
    text.as_bytes().to_vec()
}

pub fn encode_named(key: NamedKey, modifiers: ModifiersState) -> Option<Vec<u8>> {
    if modifiers.is_empty() {
        match key {
            NamedKey::Enter => Some(b"\r".to_vec()),
            NamedKey::Backspace => Some(b"\x7f".to_vec()),
            NamedKey::Tab => Some(b"\t".to_vec()),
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
    } else {
        None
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
