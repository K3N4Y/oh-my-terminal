//! Configurable keybinding core types.
//!
//! This module owns the `Action` enum, the `KeySpec`/`Keybinding` chord representation,
//! and the `Keymap` lookup table. It is pure data + parsing: it does not read config or
//! dispatch input. Parsing returns `Option`/`None`; the caller decides whether to warn.

use winit::keyboard::{Key, ModifiersState, NamedKey};

/// A bindable terminal action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Split,
    CycleFocus,
    ClosePane,
    Copy,
    Paste,
    ScrollPageUp,
    ScrollPageDown,
    NewTab,
    NextTab,
    PrevTab,
    CloseTab,
    /// Toggle the scrollback search overlay on the focused pane.
    Search,
    /// Scroll the viewport to the previous (older) shell prompt (OSC 133;A).
    PrevPrompt,
    /// Scroll the viewport to the next (newer) shell prompt (OSC 133;A).
    NextPrompt,
    /// Jump to the `n`-th tab (1-based). Only `1..=9` are bindable via `from_name`.
    GoToTab(u8),
}

impl Action {
    /// Maps a case-insensitive snake_case action name to an `Action`.
    pub fn from_name(name: &str) -> Option<Action> {
        match name.to_ascii_lowercase().as_str() {
            "split" => Some(Action::Split),
            "cycle_focus" => Some(Action::CycleFocus),
            "close_pane" => Some(Action::ClosePane),
            "copy" => Some(Action::Copy),
            "paste" => Some(Action::Paste),
            "scroll_page_up" => Some(Action::ScrollPageUp),
            "scroll_page_down" => Some(Action::ScrollPageDown),
            "new_tab" => Some(Action::NewTab),
            "next_tab" => Some(Action::NextTab),
            "prev_tab" => Some(Action::PrevTab),
            "close_tab" => Some(Action::CloseTab),
            "search" => Some(Action::Search),
            "prev_prompt" => Some(Action::PrevPrompt),
            "next_prompt" => Some(Action::NextPrompt),
            // `go_to_tab_1`..`go_to_tab_9`: parse the single-digit suffix. `0`, multi-digit,
            // empty, and non-digit suffixes all fall through to `None`.
            other => other
                .strip_prefix("go_to_tab_")
                .and_then(|suffix| {
                    let mut chars = suffix.chars();
                    let digit = chars.next()?;
                    if chars.next().is_some() {
                        return None;
                    }
                    digit.to_digit(10).filter(|&d| d >= 1).map(|d| d as u8)
                })
                .map(Action::GoToTab),
        }
    }
}

/// The trigger key of a chord, independent of modifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeySpec {
    /// A named (non-character) key such as Enter or PageUp.
    Named(NamedKey),
    /// A character key. The stored char is always ASCII-lowercased.
    Char(char),
}

/// A modifier + key chord.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Keybinding {
    pub mods: ModifiersState,
    pub key: KeySpec,
}

impl Keybinding {
    /// Parses a chord string such as `"ctrl+shift+c"` or `"pageup"`.
    ///
    /// Syntax: `+`-separated, case-insensitive, modifier tokens first and exactly one key
    /// token last. Returns `None` on any malformed input (see the rejection rules in the
    /// task spec).
    pub fn parse(s: &str) -> Option<Keybinding> {
        if s.is_empty() {
            return None;
        }

        let mut mods = ModifiersState::empty();
        let mut key: Option<KeySpec> = None;

        for token in s.split('+') {
            // Reject empty tokens (e.g. `"ctrl+"` or `"ctrl++a"`).
            if token.is_empty() {
                return None;
            }
            let token = token.to_ascii_lowercase();

            if let Some(modifier) = parse_modifier(&token) {
                // A duplicate modifier is invalid (e.g. `"ctrl+ctrl+a"`).
                if mods.contains(modifier) {
                    return None;
                }
                mods |= modifier;
                continue;
            }

            // Not a modifier: it must be the (single) key token. More than one key token
            // is invalid.
            if key.is_some() {
                return None;
            }
            key = Some(parse_key(&token)?);
        }

        Some(Keybinding { mods, key: key? })
    }
}

/// Maps a lowercased modifier token to its `ModifiersState` flag, or `None` if unknown.
fn parse_modifier(token: &str) -> Option<ModifiersState> {
    match token {
        "ctrl" | "control" => Some(ModifiersState::CONTROL),
        "shift" => Some(ModifiersState::SHIFT),
        "alt" | "opt" | "option" => Some(ModifiersState::ALT),
        "super" | "cmd" | "logo" => Some(ModifiersState::SUPER),
        _ => None,
    }
}

/// Maps a lowercased key token to a `KeySpec`. Named keys map to `NamedKey`; any other
/// token of exactly one char becomes a `KeySpec::Char`. Everything else is `None`.
///
/// Only F1–F12 are recognized as function keys; tokens like `"f0"` or `"f13"` are
/// intentionally rejected (they fall through to the single-char rule and fail).
///
/// `"space"` maps to `KeySpec::Char(' ')` rather than a named key, because winit delivers
/// the space bar as `Key::Character(" ")`. `key_to_spec` normalizes the named-space form to
/// the same canonical char so a `"space"` binding matches regardless of how winit delivers it.
fn parse_key(token: &str) -> Option<KeySpec> {
    // Space is canonicalized to a char so it matches winit's `Key::Character(" ")` delivery.
    if token == "space" {
        return Some(KeySpec::Char(' '));
    }
    let named = match token {
        "enter" | "return" => NamedKey::Enter,
        "tab" => NamedKey::Tab,
        "insert" => NamedKey::Insert,
        "delete" => NamedKey::Delete,
        "backspace" => NamedKey::Backspace,
        "escape" | "esc" => NamedKey::Escape,
        "home" => NamedKey::Home,
        "end" => NamedKey::End,
        "pageup" => NamedKey::PageUp,
        "pagedown" => NamedKey::PageDown,
        "up" => NamedKey::ArrowUp,
        "down" => NamedKey::ArrowDown,
        "left" => NamedKey::ArrowLeft,
        "right" => NamedKey::ArrowRight,
        "f1" => NamedKey::F1,
        "f2" => NamedKey::F2,
        "f3" => NamedKey::F3,
        "f4" => NamedKey::F4,
        "f5" => NamedKey::F5,
        "f6" => NamedKey::F6,
        "f7" => NamedKey::F7,
        "f8" => NamedKey::F8,
        "f9" => NamedKey::F9,
        "f10" => NamedKey::F10,
        "f11" => NamedKey::F11,
        "f12" => NamedKey::F12,
        _ => {
            // Any other token must be exactly one character to be a Char key.
            let mut chars = token.chars();
            let c = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            return Some(KeySpec::Char(c.to_ascii_lowercase()));
        }
    };
    Some(KeySpec::Named(named))
}

/// Translates an incoming winit `Key` into a `KeySpec`, or `None` if it can't be a chord
/// trigger (e.g. a multi-char character or a dead/unidentified key).
fn key_to_spec(key: &Key) -> Option<KeySpec> {
    match key {
        // Normalize named-space to the canonical char form so it matches a `"space"` binding
        // regardless of whether winit delivers space as Named or Character (it uses Character).
        Key::Named(NamedKey::Space) => Some(KeySpec::Char(' ')),
        Key::Named(named) => Some(KeySpec::Named(*named)),
        Key::Character(s) => {
            let mut chars = s.chars();
            let c = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            Some(KeySpec::Char(c.to_ascii_lowercase()))
        }
        _ => None,
    }
}

/// An ordered table of chord → action bindings.
#[derive(Clone, Debug)]
pub struct Keymap {
    bindings: Vec<(Keybinding, Action)>,
}

impl Keymap {
    /// Looks up the action bound to the given modifiers + key, matching the modifier set
    /// exactly (not via `.contains`).
    pub fn lookup(&self, mods: ModifiersState, key: &Key) -> Option<Action> {
        let spec = key_to_spec(key)?;
        self.bindings
            .iter()
            .find(|(bind, _)| bind.mods == mods && bind.key == spec)
            .map(|(_, action)| *action)
    }

    /// Inserts a binding, or replaces the action if the exact chord is already bound.
    pub fn set(&mut self, bind: Keybinding, action: Action) {
        if let Some(existing) = self.bindings.iter_mut().find(|(b, _)| *b == bind) {
            existing.1 = action;
        } else {
            self.bindings.push((bind, action));
        }
    }

    /// Removes any binding with the given exact chord.
    pub fn unbind(&mut self, bind: &Keybinding) {
        self.bindings.retain(|(b, _)| b != bind);
    }
}

impl Default for Keymap {
    fn default() -> Self {
        // These reproduce the previously-hardcoded shortcuts exactly. `parse` cannot fail
        // for these literals, but `unwrap`-free construction keeps the default total.
        let defaults: &[(&str, Action)] = &[
            ("ctrl+shift+enter", Action::Split),
            ("ctrl+tab", Action::NextTab),
            ("ctrl+shift+tab", Action::PrevTab),
            ("ctrl+shift+j", Action::CycleFocus),
            ("ctrl+shift+t", Action::NewTab),
            ("ctrl+shift+w", Action::ClosePane),
            ("ctrl+shift+c", Action::Copy),
            ("ctrl+shift+f", Action::Search),
            ("ctrl+shift+up", Action::PrevPrompt),
            ("ctrl+shift+down", Action::NextPrompt),
            ("shift+insert", Action::Paste),
            ("pageup", Action::ScrollPageUp),
            ("pagedown", Action::ScrollPageDown),
        ];

        // Room for the literal defaults plus the nine `ctrl+shift+N` GoToTab chords.
        let mut bindings = Vec::with_capacity(defaults.len() + 9);
        for (chord, action) in defaults {
            if let Some(bind) = Keybinding::parse(chord) {
                bindings.push((bind, *action));
            }
        }
        // `ctrl+shift+1`..`ctrl+shift+9` jump to tabs 1..9. (No `ctrl+shift+0`.)
        for n in 1u8..=9 {
            let chord = format!("ctrl+shift+{n}");
            if let Some(bind) = Keybinding::parse(&chord) {
                bindings.push((bind, Action::GoToTab(n)));
            }
        }
        Keymap { bindings }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::keyboard::SmolStr;

    fn ch(c: char) -> KeySpec {
        KeySpec::Char(c)
    }

    fn char_key(s: &str) -> Key {
        Key::Character(SmolStr::new(s))
    }

    // --- Keybinding::parse ---

    #[test]
    fn parse_ctrl_shift_c() {
        let b = Keybinding::parse("ctrl+shift+c").unwrap();
        assert_eq!(b.mods, ModifiersState::CONTROL | ModifiersState::SHIFT);
        assert_eq!(b.key, ch('c'));
    }

    #[test]
    fn parse_shift_insert() {
        let b = Keybinding::parse("shift+insert").unwrap();
        assert_eq!(b.mods, ModifiersState::SHIFT);
        assert_eq!(b.key, KeySpec::Named(NamedKey::Insert));
    }

    #[test]
    fn parse_pageup_no_mods() {
        let b = Keybinding::parse("pageup").unwrap();
        assert_eq!(b.mods, ModifiersState::empty());
        assert_eq!(b.key, KeySpec::Named(NamedKey::PageUp));
    }

    #[test]
    fn parse_ctrl_shift_enter() {
        let b = Keybinding::parse("ctrl+shift+enter").unwrap();
        assert_eq!(b.mods, ModifiersState::CONTROL | ModifiersState::SHIFT);
        assert_eq!(b.key, KeySpec::Named(NamedKey::Enter));
    }

    #[test]
    fn parse_is_case_insensitive() {
        let upper = Keybinding::parse("CTRL+SHIFT+C").unwrap();
        let lower = Keybinding::parse("ctrl+shift+c").unwrap();
        assert_eq!(upper, lower);
    }

    #[test]
    fn parse_modifier_aliases() {
        assert_eq!(
            Keybinding::parse("control+a").unwrap().mods,
            ModifiersState::CONTROL
        );
        assert_eq!(
            Keybinding::parse("opt+a").unwrap().mods,
            ModifiersState::ALT
        );
        assert_eq!(
            Keybinding::parse("cmd+a").unwrap().mods,
            ModifiersState::SUPER
        );
    }

    #[test]
    fn parse_char_is_lowercased() {
        assert_eq!(Keybinding::parse("ctrl+C").unwrap().key, ch('c'));
    }

    #[test]
    fn parse_function_key() {
        assert_eq!(
            Keybinding::parse("f5").unwrap().key,
            KeySpec::Named(NamedKey::F5)
        );
    }

    #[test]
    fn parse_super_and_logo_aliases() {
        assert_eq!(
            Keybinding::parse("super+a").unwrap().mods,
            ModifiersState::SUPER
        );
        assert_eq!(
            Keybinding::parse("logo+a").unwrap().mods,
            ModifiersState::SUPER
        );
    }

    #[test]
    fn parse_space_is_canonical_char() {
        // "space" canonicalizes to a char so it matches winit's `Key::Character(" ")` delivery.
        assert_eq!(Keybinding::parse("space").unwrap().key, ch(' '));
    }

    #[test]
    fn parse_does_not_trim_whitespace() {
        // Whitespace around tokens is intentionally not trimmed.
        assert_eq!(Keybinding::parse("ctrl + c"), None);
    }

    #[test]
    fn parse_rejects_empty() {
        assert_eq!(Keybinding::parse(""), None);
    }

    #[test]
    fn parse_rejects_trailing_plus() {
        assert_eq!(Keybinding::parse("ctrl+"), None);
    }

    #[test]
    fn parse_rejects_unknown_word() {
        assert_eq!(Keybinding::parse("notakey"), None);
    }

    #[test]
    fn parse_rejects_duplicate_modifier() {
        assert_eq!(Keybinding::parse("ctrl+ctrl+a"), None);
    }

    #[test]
    fn parse_rejects_multi_char_non_named() {
        assert_eq!(Keybinding::parse("ctrl+shift+ab"), None);
    }

    #[test]
    fn parse_rejects_unknown_modifier() {
        // "hyper" is not a recognized modifier, and there's already a key token after it.
        assert_eq!(Keybinding::parse("hyper+a"), None);
    }

    #[test]
    fn parse_rejects_two_key_tokens() {
        assert_eq!(Keybinding::parse("ctrl+a+b"), None);
    }

    // --- Action::from_name ---

    #[test]
    fn action_from_name_all() {
        assert_eq!(Action::from_name("split"), Some(Action::Split));
        assert_eq!(Action::from_name("cycle_focus"), Some(Action::CycleFocus));
        assert_eq!(Action::from_name("close_pane"), Some(Action::ClosePane));
        assert_eq!(Action::from_name("copy"), Some(Action::Copy));
        assert_eq!(Action::from_name("paste"), Some(Action::Paste));
        assert_eq!(
            Action::from_name("scroll_page_up"),
            Some(Action::ScrollPageUp)
        );
        assert_eq!(
            Action::from_name("scroll_page_down"),
            Some(Action::ScrollPageDown)
        );
    }

    #[test]
    fn action_from_name_tab_actions() {
        assert_eq!(Action::from_name("new_tab"), Some(Action::NewTab));
        assert_eq!(Action::from_name("next_tab"), Some(Action::NextTab));
        assert_eq!(Action::from_name("prev_tab"), Some(Action::PrevTab));
        assert_eq!(Action::from_name("close_tab"), Some(Action::CloseTab));
    }

    #[test]
    fn action_from_name_search() {
        assert_eq!(Action::from_name("search"), Some(Action::Search));
    }

    #[test]
    fn action_from_name_prompt_navigation() {
        assert_eq!(Action::from_name("prev_prompt"), Some(Action::PrevPrompt));
        assert_eq!(Action::from_name("next_prompt"), Some(Action::NextPrompt));
    }

    #[test]
    fn lookup_default_prompt_navigation() {
        let m = Keymap::default();
        let mods = ModifiersState::CONTROL | ModifiersState::SHIFT;
        assert_eq!(
            m.lookup(mods, &Key::Named(NamedKey::ArrowUp)),
            Some(Action::PrevPrompt)
        );
        assert_eq!(
            m.lookup(mods, &Key::Named(NamedKey::ArrowDown)),
            Some(Action::NextPrompt)
        );
    }

    #[test]
    fn lookup_default_search() {
        let m = Keymap::default();
        let mods = ModifiersState::CONTROL | ModifiersState::SHIFT;
        assert_eq!(m.lookup(mods, &char_key("f")), Some(Action::Search));
    }

    #[test]
    fn action_from_name_go_to_tab() {
        assert_eq!(Action::from_name("go_to_tab_1"), Some(Action::GoToTab(1)));
        assert_eq!(Action::from_name("go_to_tab_3"), Some(Action::GoToTab(3)));
        assert_eq!(Action::from_name("go_to_tab_9"), Some(Action::GoToTab(9)));
    }

    #[test]
    fn action_from_name_go_to_tab_rejects_out_of_range() {
        assert_eq!(Action::from_name("go_to_tab_0"), None);
        assert_eq!(Action::from_name("go_to_tab_10"), None);
        assert_eq!(Action::from_name("go_to_tab_"), None);
    }

    #[test]
    fn action_from_name_case_insensitive() {
        assert_eq!(Action::from_name("Split"), Some(Action::Split));
        assert_eq!(Action::from_name("CYCLE_FOCUS"), Some(Action::CycleFocus));
        assert_eq!(Action::from_name("NEW_TAB"), Some(Action::NewTab));
    }

    #[test]
    fn action_from_name_unknown() {
        assert_eq!(Action::from_name("frobnicate"), None);
    }

    // --- Keymap::default().lookup ---

    #[test]
    fn lookup_default_split() {
        let m = Keymap::default();
        let mods = ModifiersState::CONTROL | ModifiersState::SHIFT;
        assert_eq!(
            m.lookup(mods, &Key::Named(NamedKey::Enter)),
            Some(Action::Split)
        );
    }

    #[test]
    fn lookup_default_cycle_focus() {
        // CycleFocus moved off ctrl+shift+tab to ctrl+shift+j.
        let m = Keymap::default();
        let mods = ModifiersState::CONTROL | ModifiersState::SHIFT;
        assert_eq!(m.lookup(mods, &char_key("j")), Some(Action::CycleFocus));
    }

    #[test]
    fn lookup_default_next_tab() {
        let m = Keymap::default();
        assert_eq!(
            m.lookup(ModifiersState::CONTROL, &Key::Named(NamedKey::Tab)),
            Some(Action::NextTab)
        );
    }

    #[test]
    fn lookup_default_prev_tab() {
        let m = Keymap::default();
        let mods = ModifiersState::CONTROL | ModifiersState::SHIFT;
        assert_eq!(
            m.lookup(mods, &Key::Named(NamedKey::Tab)),
            Some(Action::PrevTab)
        );
    }

    #[test]
    fn lookup_ctrl_shift_tab_no_longer_cycle_focus() {
        // Regression: ctrl+shift+tab was reassigned from CycleFocus to PrevTab.
        let m = Keymap::default();
        let mods = ModifiersState::CONTROL | ModifiersState::SHIFT;
        assert_ne!(
            m.lookup(mods, &Key::Named(NamedKey::Tab)),
            Some(Action::CycleFocus)
        );
    }

    #[test]
    fn lookup_default_new_tab() {
        let m = Keymap::default();
        let mods = ModifiersState::CONTROL | ModifiersState::SHIFT;
        assert_eq!(m.lookup(mods, &char_key("t")), Some(Action::NewTab));
    }

    #[test]
    fn lookup_default_go_to_tab_1() {
        let m = Keymap::default();
        let mods = ModifiersState::CONTROL | ModifiersState::SHIFT;
        assert_eq!(m.lookup(mods, &char_key("1")), Some(Action::GoToTab(1)));
    }

    #[test]
    fn lookup_default_close_pane() {
        let m = Keymap::default();
        let mods = ModifiersState::CONTROL | ModifiersState::SHIFT;
        assert_eq!(m.lookup(mods, &char_key("w")), Some(Action::ClosePane));
        // Uppercase character input still matches (lowercased in key_to_spec).
        assert_eq!(m.lookup(mods, &char_key("W")), Some(Action::ClosePane));
    }

    #[test]
    fn lookup_default_copy() {
        let m = Keymap::default();
        let mods = ModifiersState::CONTROL | ModifiersState::SHIFT;
        assert_eq!(m.lookup(mods, &char_key("c")), Some(Action::Copy));
    }

    #[test]
    fn lookup_default_paste() {
        let m = Keymap::default();
        assert_eq!(
            m.lookup(ModifiersState::SHIFT, &Key::Named(NamedKey::Insert)),
            Some(Action::Paste)
        );
    }

    #[test]
    fn lookup_default_scroll_page_up() {
        let m = Keymap::default();
        assert_eq!(
            m.lookup(ModifiersState::empty(), &Key::Named(NamedKey::PageUp)),
            Some(Action::ScrollPageUp)
        );
    }

    #[test]
    fn lookup_default_scroll_page_down() {
        let m = Keymap::default();
        assert_eq!(
            m.lookup(ModifiersState::empty(), &Key::Named(NamedKey::PageDown)),
            Some(Action::ScrollPageDown)
        );
    }

    #[test]
    fn lookup_space_binding_matches_character_delivery() {
        // winit delivers the space bar as `Key::Character(" ")`, NOT `Key::Named(Space)`.
        // A "space" binding must match that real-input form.
        let mut m = Keymap::default();
        let bind = Keybinding::parse("space").unwrap();
        m.set(bind, Action::ScrollPageDown);
        assert_eq!(
            m.lookup(ModifiersState::empty(), &char_key(" ")),
            Some(Action::ScrollPageDown)
        );
        // It must also match if winit happens to deliver the named-space form.
        assert_eq!(
            m.lookup(ModifiersState::empty(), &Key::Named(NamedKey::Space)),
            Some(Action::ScrollPageDown)
        );
    }

    // --- Exact-match semantics ---

    #[test]
    fn lookup_requires_exact_mods_for_copy() {
        let m = Keymap::default();
        let mods = ModifiersState::CONTROL | ModifiersState::SHIFT | ModifiersState::ALT;
        assert_eq!(m.lookup(mods, &char_key("c")), None);
    }

    #[test]
    fn lookup_requires_exact_mods_for_pageup() {
        let m = Keymap::default();
        assert_eq!(
            m.lookup(ModifiersState::SHIFT, &Key::Named(NamedKey::PageUp)),
            None
        );
    }

    #[test]
    fn lookup_rejects_multi_char_character() {
        let m = Keymap::default();
        let mods = ModifiersState::CONTROL | ModifiersState::SHIFT;
        assert_eq!(m.lookup(mods, &char_key("ab")), None);
    }

    // --- set / unbind ---

    #[test]
    fn set_replaces_existing_binding() {
        let mut m = Keymap::default();
        let bind = Keybinding::parse("ctrl+shift+c").unwrap();
        m.set(bind, Action::Paste);
        let mods = ModifiersState::CONTROL | ModifiersState::SHIFT;
        assert_eq!(m.lookup(mods, &char_key("c")), Some(Action::Paste));
    }

    #[test]
    fn set_inserts_new_binding() {
        let mut m = Keymap::default();
        let bind = Keybinding::parse("ctrl+shift+v").unwrap();
        m.set(bind, Action::Paste);
        let mods = ModifiersState::CONTROL | ModifiersState::SHIFT;
        assert_eq!(m.lookup(mods, &char_key("v")), Some(Action::Paste));
    }

    #[test]
    fn unbind_removes_binding() {
        let mut m = Keymap::default();
        let bind = Keybinding::parse("ctrl+shift+c").unwrap();
        m.unbind(&bind);
        let mods = ModifiersState::CONTROL | ModifiersState::SHIFT;
        assert_eq!(m.lookup(mods, &char_key("c")), None);
    }
}
