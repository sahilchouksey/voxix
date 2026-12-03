//! Linux key conversion utilities for evdev key codes
//!
//! Maps kernel input event codes (`include/uapi/linux/input-event-codes.h`,
//! exposed as `evdev::KeyCode` constants) to the cross-platform `Key` and
//! `Modifiers` types. Codes are layout-independent: they describe the
//! physical key position, matching how the macOS and Windows backends map
//! virtual keycodes.

use evdev::KeyCode;

use crate::types::{Key, Modifiers};

/// Convert an evdev key code to our Key type
pub fn key_code_to_key(code: KeyCode) -> Option<Key> {
    match code {
        // Letters
        KeyCode::KEY_A => Some(Key::A),
        KeyCode::KEY_B => Some(Key::B),
        KeyCode::KEY_C => Some(Key::C),
        KeyCode::KEY_D => Some(Key::D),
        KeyCode::KEY_E => Some(Key::E),
        KeyCode::KEY_F => Some(Key::F),
        KeyCode::KEY_G => Some(Key::G),
        KeyCode::KEY_H => Some(Key::H),
        KeyCode::KEY_I => Some(Key::I),
        KeyCode::KEY_J => Some(Key::J),
        KeyCode::KEY_K => Some(Key::K),
        KeyCode::KEY_L => Some(Key::L),
        KeyCode::KEY_M => Some(Key::M),
        KeyCode::KEY_N => Some(Key::N),
        KeyCode::KEY_O => Some(Key::O),
        KeyCode::KEY_P => Some(Key::P),
        KeyCode::KEY_Q => Some(Key::Q),
        KeyCode::KEY_R => Some(Key::R),
        KeyCode::KEY_S => Some(Key::S),
        KeyCode::KEY_T => Some(Key::T),
        KeyCode::KEY_U => Some(Key::U),
        KeyCode::KEY_V => Some(Key::V),
        KeyCode::KEY_W => Some(Key::W),
        KeyCode::KEY_X => Some(Key::X),
        KeyCode::KEY_Y => Some(Key::Y),
        KeyCode::KEY_Z => Some(Key::Z),

        // Numbers
        KeyCode::KEY_0 => Some(Key::Num0),
        KeyCode::KEY_1 => Some(Key::Num1),
        KeyCode::KEY_2 => Some(Key::Num2),
        KeyCode::KEY_3 => Some(Key::Num3),
        KeyCode::KEY_4 => Some(Key::Num4),
        KeyCode::KEY_5 => Some(Key::Num5),
        KeyCode::KEY_6 => Some(Key::Num6),
        KeyCode::KEY_7 => Some(Key::Num7),
        KeyCode::KEY_8 => Some(Key::Num8),
        KeyCode::KEY_9 => Some(Key::Num9),

        // Function keys. F13-F24 (codes 183-194) matter for dictation
        // hotkeys: foot pedals and macro pads emit them.
        KeyCode::KEY_F1 => Some(Key::F1),
        KeyCode::KEY_F2 => Some(Key::F2),
        KeyCode::KEY_F3 => Some(Key::F3),
        KeyCode::KEY_F4 => Some(Key::F4),
        KeyCode::KEY_F5 => Some(Key::F5),
        KeyCode::KEY_F6 => Some(Key::F6),
        KeyCode::KEY_F7 => Some(Key::F7),
        KeyCode::KEY_F8 => Some(Key::F8),
        KeyCode::KEY_F9 => Some(Key::F9),
        KeyCode::KEY_F10 => Some(Key::F10),
        KeyCode::KEY_F11 => Some(Key::F11),
        KeyCode::KEY_F12 => Some(Key::F12),
        KeyCode::KEY_F13 => Some(Key::F13),
        KeyCode::KEY_F14 => Some(Key::F14),
        KeyCode::KEY_F15 => Some(Key::F15),
        KeyCode::KEY_F16 => Some(Key::F16),
        KeyCode::KEY_F17 => Some(Key::F17),
        KeyCode::KEY_F18 => Some(Key::F18),
        KeyCode::KEY_F19 => Some(Key::F19),
        KeyCode::KEY_F20 => Some(Key::F20),
        KeyCode::KEY_F21 => Some(Key::F21),
        KeyCode::KEY_F22 => Some(Key::F22),
        KeyCode::KEY_F23 => Some(Key::F23),
        KeyCode::KEY_F24 => Some(Key::F24),

        // Special keys
        KeyCode::KEY_SPACE => Some(Key::Space),
        KeyCode::KEY_ENTER => Some(Key::Return),
        KeyCode::KEY_TAB => Some(Key::Tab),
        KeyCode::KEY_ESC => Some(Key::Escape),
        KeyCode::KEY_BACKSPACE => Some(Key::Delete),
        KeyCode::KEY_DELETE => Some(Key::ForwardDelete),
        KeyCode::KEY_INSERT => Some(Key::Insert),
        KeyCode::KEY_HOME => Some(Key::Home),
        KeyCode::KEY_END => Some(Key::End),
        KeyCode::KEY_PAGEUP => Some(Key::PageUp),
        KeyCode::KEY_PAGEDOWN => Some(Key::PageDown),

        // Arrow keys
        KeyCode::KEY_LEFT => Some(Key::LeftArrow),
        KeyCode::KEY_RIGHT => Some(Key::RightArrow),
        KeyCode::KEY_UP => Some(Key::UpArrow),
        KeyCode::KEY_DOWN => Some(Key::DownArrow),

        // Punctuation and symbols
        KeyCode::KEY_MINUS => Some(Key::Minus),
        KeyCode::KEY_EQUAL => Some(Key::Equal),
        KeyCode::KEY_LEFTBRACE => Some(Key::LeftBracket),
        KeyCode::KEY_RIGHTBRACE => Some(Key::RightBracket),
        KeyCode::KEY_BACKSLASH => Some(Key::Backslash),
        KeyCode::KEY_SEMICOLON => Some(Key::Semicolon),
        KeyCode::KEY_APOSTROPHE => Some(Key::Quote),
        KeyCode::KEY_COMMA => Some(Key::Comma),
        KeyCode::KEY_DOT => Some(Key::Period),
        KeyCode::KEY_SLASH => Some(Key::Slash),
        KeyCode::KEY_GRAVE => Some(Key::Grave),
        // The extra key on ISO layouts next to left shift; macOS reports
        // the same physical key as Section on its ISO keyboards.
        KeyCode::KEY_102ND => Some(Key::Section),

        // JIS keyboard keys
        KeyCode::KEY_YEN => Some(Key::JisYen),
        KeyCode::KEY_RO => Some(Key::JisUnderscore),

        // Keypad
        KeyCode::KEY_KP0 => Some(Key::Keypad0),
        KeyCode::KEY_KP1 => Some(Key::Keypad1),
        KeyCode::KEY_KP2 => Some(Key::Keypad2),
        KeyCode::KEY_KP3 => Some(Key::Keypad3),
        KeyCode::KEY_KP4 => Some(Key::Keypad4),
        KeyCode::KEY_KP5 => Some(Key::Keypad5),
        KeyCode::KEY_KP6 => Some(Key::Keypad6),
        KeyCode::KEY_KP7 => Some(Key::Keypad7),
        KeyCode::KEY_KP8 => Some(Key::Keypad8),
        KeyCode::KEY_KP9 => Some(Key::Keypad9),
        KeyCode::KEY_KPDOT => Some(Key::KeypadDecimal),
        KeyCode::KEY_KPASTERISK => Some(Key::KeypadMultiply),
        KeyCode::KEY_KPPLUS => Some(Key::KeypadPlus),
        KeyCode::KEY_KPSLASH => Some(Key::KeypadDivide),
        KeyCode::KEY_KPENTER => Some(Key::KeypadEnter),
        KeyCode::KEY_KPMINUS => Some(Key::KeypadMinus),
        KeyCode::KEY_KPEQUAL => Some(Key::KeypadEquals),
        KeyCode::KEY_KPCOMMA | KeyCode::KEY_KPJPCOMMA => Some(Key::KeypadComma),

        // Lock keys
        KeyCode::KEY_CAPSLOCK => Some(Key::CapsLock),
        KeyCode::KEY_SCROLLLOCK => Some(Key::ScrollLock),
        KeyCode::KEY_NUMLOCK => Some(Key::NumLock),

        // Mouse buttons
        KeyCode::BTN_LEFT => Some(Key::MouseLeft),
        KeyCode::BTN_RIGHT => Some(Key::MouseRight),
        KeyCode::BTN_MIDDLE => Some(Key::MouseMiddle),
        KeyCode::BTN_SIDE => Some(Key::MouseX1),
        KeyCode::BTN_EXTRA => Some(Key::MouseX2),

        _ => None,
    }
}

/// Convert an evdev modifier key to our side-specific Modifiers type
pub fn key_code_to_modifier(code: KeyCode) -> Option<Modifiers> {
    match code {
        KeyCode::KEY_LEFTSHIFT => Some(Modifiers::SHIFT_LEFT),
        KeyCode::KEY_RIGHTSHIFT => Some(Modifiers::SHIFT_RIGHT),
        KeyCode::KEY_LEFTCTRL => Some(Modifiers::CTRL_LEFT),
        KeyCode::KEY_RIGHTCTRL => Some(Modifiers::CTRL_RIGHT),
        KeyCode::KEY_LEFTALT => Some(Modifiers::OPT_LEFT),
        KeyCode::KEY_RIGHTALT => Some(Modifiers::OPT_RIGHT),
        KeyCode::KEY_LEFTMETA => Some(Modifiers::CMD_LEFT),
        KeyCode::KEY_RIGHTMETA => Some(Modifiers::CMD_RIGHT),
        _ => None,
    }
}

/// Reverse of [`key_code_to_key`] for the keys with a **stable physical
/// position**: letters, digits, F1–F24, and the punctuation set the Hyprland
/// sink supports. Media/jis/mouse/navigational keys return `None` and callers
/// fall back to keysym binds (their evdev positions are not portable enough
/// to bake into a compositor bind, or the sink has no keysym for them).
///
/// Used to derive `code:<xkb keycode>` runtime binds, which are
/// keyboard-layout independent (xkb keycode = evdev code + 8).
pub fn key_to_key_code(key: Key) -> Option<u32> {
    let code = match key {
        // Letters
        Key::A => KeyCode::KEY_A,
        Key::B => KeyCode::KEY_B,
        Key::C => KeyCode::KEY_C,
        Key::D => KeyCode::KEY_D,
        Key::E => KeyCode::KEY_E,
        Key::F => KeyCode::KEY_F,
        Key::G => KeyCode::KEY_G,
        Key::H => KeyCode::KEY_H,
        Key::I => KeyCode::KEY_I,
        Key::J => KeyCode::KEY_J,
        Key::K => KeyCode::KEY_K,
        Key::L => KeyCode::KEY_L,
        Key::M => KeyCode::KEY_M,
        Key::N => KeyCode::KEY_N,
        Key::O => KeyCode::KEY_O,
        Key::P => KeyCode::KEY_P,
        Key::Q => KeyCode::KEY_Q,
        Key::R => KeyCode::KEY_R,
        Key::S => KeyCode::KEY_S,
        Key::T => KeyCode::KEY_T,
        Key::U => KeyCode::KEY_U,
        Key::V => KeyCode::KEY_V,
        Key::W => KeyCode::KEY_W,
        Key::X => KeyCode::KEY_X,
        Key::Y => KeyCode::KEY_Y,
        Key::Z => KeyCode::KEY_Z,

        // Numbers
        Key::Num0 => KeyCode::KEY_0,
        Key::Num1 => KeyCode::KEY_1,
        Key::Num2 => KeyCode::KEY_2,
        Key::Num3 => KeyCode::KEY_3,
        Key::Num4 => KeyCode::KEY_4,
        Key::Num5 => KeyCode::KEY_5,
        Key::Num6 => KeyCode::KEY_6,
        Key::Num7 => KeyCode::KEY_7,
        Key::Num8 => KeyCode::KEY_8,
        Key::Num9 => KeyCode::KEY_9,

        // Function keys (F13-F24 = codes 183-194)
        Key::F1 => KeyCode::KEY_F1,
        Key::F2 => KeyCode::KEY_F2,
        Key::F3 => KeyCode::KEY_F3,
        Key::F4 => KeyCode::KEY_F4,
        Key::F5 => KeyCode::KEY_F5,
        Key::F6 => KeyCode::KEY_F6,
        Key::F7 => KeyCode::KEY_F7,
        Key::F8 => KeyCode::KEY_F8,
        Key::F9 => KeyCode::KEY_F9,
        Key::F10 => KeyCode::KEY_F10,
        Key::F11 => KeyCode::KEY_F11,
        Key::F12 => KeyCode::KEY_F12,
        Key::F13 => KeyCode::KEY_F13,
        Key::F14 => KeyCode::KEY_F14,
        Key::F15 => KeyCode::KEY_F15,
        Key::F16 => KeyCode::KEY_F16,
        Key::F17 => KeyCode::KEY_F17,
        Key::F18 => KeyCode::KEY_F18,
        Key::F19 => KeyCode::KEY_F19,
        Key::F20 => KeyCode::KEY_F20,
        Key::F21 => KeyCode::KEY_F21,
        Key::F22 => KeyCode::KEY_F22,
        Key::F23 => KeyCode::KEY_F23,
        Key::F24 => KeyCode::KEY_F24,

        // Punctuation with a stable position across layouts (the same set
        // the Hyprland sink maps to keysyms). Navigational/special keys are
        // deliberately absent: XKB names them stably, so keysym binds are
        // already safe there.
        Key::Minus => KeyCode::KEY_MINUS,
        Key::Equal => KeyCode::KEY_EQUAL,
        Key::LeftBracket => KeyCode::KEY_LEFTBRACE,
        Key::RightBracket => KeyCode::KEY_RIGHTBRACE,
        Key::Backslash => KeyCode::KEY_BACKSLASH,
        Key::Semicolon => KeyCode::KEY_SEMICOLON,
        Key::Quote => KeyCode::KEY_APOSTROPHE,
        Key::Comma => KeyCode::KEY_COMMA,
        Key::Period => KeyCode::KEY_DOT,
        Key::Slash => KeyCode::KEY_SLASH,
        Key::Grave => KeyCode::KEY_GRAVE,

        _ => return None,
    };
    Some(u32::from(code.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_common_keyboard_keys() {
        assert_eq!(key_code_to_key(KeyCode::KEY_A), Some(Key::A));
        assert_eq!(key_code_to_key(KeyCode::KEY_SPACE), Some(Key::Space));
        assert_eq!(key_code_to_key(KeyCode::KEY_ENTER), Some(Key::Return));
        assert_eq!(key_code_to_key(KeyCode::KEY_INSERT), Some(Key::Insert));
    }

    #[test]
    fn delete_keys_follow_mac_naming() {
        // Backspace is Key::Delete, Delete is Key::ForwardDelete (macOS
        // convention used across all backends).
        assert_eq!(key_code_to_key(KeyCode::KEY_BACKSPACE), Some(Key::Delete));
        assert_eq!(
            key_code_to_key(KeyCode::KEY_DELETE),
            Some(Key::ForwardDelete)
        );
    }

    #[test]
    fn maps_extended_function_keys() {
        // F13-F24 were unreachable with the old rdev backend.
        assert_eq!(key_code_to_key(KeyCode::KEY_F13), Some(Key::F13));
        assert_eq!(key_code_to_key(KeyCode::KEY_F20), Some(Key::F20));
        assert_eq!(key_code_to_key(KeyCode::KEY_F21), Some(Key::F21));
        assert_eq!(key_code_to_key(KeyCode::KEY_F24), Some(Key::F24));
        // Raw code sanity check: KEY_F13..KEY_F24 are 183..194.
        assert_eq!(KeyCode::KEY_F13.0, 183);
        assert_eq!(KeyCode::KEY_F24.0, 194);
    }

    #[test]
    fn maps_mouse_buttons() {
        assert_eq!(key_code_to_key(KeyCode::BTN_LEFT), Some(Key::MouseLeft));
        assert_eq!(key_code_to_key(KeyCode::BTN_MIDDLE), Some(Key::MouseMiddle));
        assert_eq!(key_code_to_key(KeyCode::BTN_SIDE), Some(Key::MouseX1));
        assert_eq!(key_code_to_key(KeyCode::BTN_EXTRA), Some(Key::MouseX2));
    }

    #[test]
    fn modifier_keys_are_not_keys() {
        // Modifier keys must map through key_code_to_modifier only, so the
        // listener never emits them as regular key events.
        for code in [
            KeyCode::KEY_LEFTSHIFT,
            KeyCode::KEY_RIGHTSHIFT,
            KeyCode::KEY_LEFTCTRL,
            KeyCode::KEY_RIGHTCTRL,
            KeyCode::KEY_LEFTALT,
            KeyCode::KEY_RIGHTALT,
            KeyCode::KEY_LEFTMETA,
            KeyCode::KEY_RIGHTMETA,
        ] {
            assert!(key_code_to_key(code).is_none(), "{code:?}");
            assert!(key_code_to_modifier(code).is_some(), "{code:?}");
        }
    }

    #[test]
    fn maps_side_specific_modifiers() {
        assert_eq!(
            key_code_to_modifier(KeyCode::KEY_LEFTSHIFT),
            Some(Modifiers::SHIFT_LEFT)
        );
        assert_eq!(
            key_code_to_modifier(KeyCode::KEY_RIGHTALT),
            Some(Modifiers::OPT_RIGHT)
        );
        assert_eq!(
            key_code_to_modifier(KeyCode::KEY_LEFTMETA),
            Some(Modifiers::CMD_LEFT)
        );
    }

    #[test]
    fn reverse_map_round_trips_every_stable_key() {
        // Every key the forward map knows with a stable physical position
        // must survive `key_to_key_code` -> `key_code_to_key` unchanged.
        let stable = [
            Key::A,
            Key::B,
            Key::C,
            Key::D,
            Key::E,
            Key::F,
            Key::G,
            Key::H,
            Key::I,
            Key::J,
            Key::K,
            Key::L,
            Key::M,
            Key::N,
            Key::O,
            Key::P,
            Key::Q,
            Key::R,
            Key::S,
            Key::T,
            Key::U,
            Key::V,
            Key::W,
            Key::X,
            Key::Y,
            Key::Z,
            Key::Num0,
            Key::Num1,
            Key::Num2,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num6,
            Key::Num7,
            Key::Num8,
            Key::Num9,
            Key::F1,
            Key::F2,
            Key::F3,
            Key::F4,
            Key::F5,
            Key::F6,
            Key::F7,
            Key::F8,
            Key::F9,
            Key::F10,
            Key::F11,
            Key::F12,
            Key::F13,
            Key::F14,
            Key::F15,
            Key::F16,
            Key::F17,
            Key::F18,
            Key::F19,
            Key::F20,
            Key::F21,
            Key::F22,
            Key::F23,
            Key::F24,
            Key::Minus,
            Key::Equal,
            Key::LeftBracket,
            Key::RightBracket,
            Key::Backslash,
            Key::Semicolon,
            Key::Quote,
            Key::Comma,
            Key::Period,
            Key::Slash,
            Key::Grave,
        ];
        for key in stable {
            let code = key_to_key_code(key)
                .unwrap_or_else(|| panic!("stable key {key:?} must have an evdev code"));
            assert_eq!(
                key_code_to_key(KeyCode::new(code as u16)),
                Some(key),
                "round trip failed for {key:?} (code {code})"
            );
        }
    }

    #[test]
    fn reverse_map_anchors() {
        // Physical-position anchors: KEY_SLASH.0 == 53, KEY_A.0 == 30,
        // KEY_F13.0 == 183 (the same anchor the forward-map test pins).
        assert_eq!(key_to_key_code(Key::Slash), Some(53));
        assert_eq!(key_to_key_code(Key::A), Some(30));
        assert_eq!(key_to_key_code(Key::F13), Some(183));
        assert_eq!(key_to_key_code(Key::F24), Some(194));
    }

    #[test]
    fn reverse_map_rejects_unstable_keys() {
        // Media, mouse, jis, navigational, and modifier-ish keys must NOT
        // map: callers fall back to keysym binds for those.
        let unstable = [
            Key::PlayPause,
            Key::Stop,
            Key::PrevTrack,
            Key::NextTrack,
            Key::Space,
            Key::Return,
            Key::Tab,
            Key::Escape,
            Key::Delete,
            Key::ForwardDelete,
            Key::Insert,
            Key::Home,
            Key::End,
            Key::PageUp,
            Key::PageDown,
            Key::LeftArrow,
            Key::RightArrow,
            Key::UpArrow,
            Key::DownArrow,
            Key::Section,
            Key::JisYen,
            Key::JisUnderscore,
            Key::MouseLeft,
            Key::MouseRight,
            Key::MouseMiddle,
            Key::MouseX1,
            Key::MouseX2,
            Key::Keypad0,
            Key::KeypadEnter,
            Key::CapsLock,
        ];
        for key in unstable {
            assert_eq!(
                key_to_key_code(key),
                None,
                "{key:?} must not claim a stable evdev code"
            );
        }
    }
}
