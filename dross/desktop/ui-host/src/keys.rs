//! Keys as winit reports them, as dross's window server reports them: a USB HID usage for the physical key, what the
//! layout makes of it, and what it types, if anything.
use oscar_ui::{Key, KeyState, Mods};
use winit::keyboard::{Key as WinitKey, KeyCode, ModifiersState, NamedKey, PhysicalKey};

/// The USB HID keyboard usage of a physical key, or 0 if it has none.
pub fn usage(key: PhysicalKey) -> u8 {
    let PhysicalKey::Code(code) = key else {
        return 0;
    };
    use KeyCode::*;
    match code {
        KeyA => 0x04,
        KeyB => 0x05,
        KeyC => 0x06,
        KeyD => 0x07,
        KeyE => 0x08,
        KeyF => 0x09,
        KeyG => 0x0a,
        KeyH => 0x0b,
        KeyI => 0x0c,
        KeyJ => 0x0d,
        KeyK => 0x0e,
        KeyL => 0x0f,
        KeyM => 0x10,
        KeyN => 0x11,
        KeyO => 0x12,
        KeyP => 0x13,
        KeyQ => 0x14,
        KeyR => 0x15,
        KeyS => 0x16,
        KeyT => 0x17,
        KeyU => 0x18,
        KeyV => 0x19,
        KeyW => 0x1a,
        KeyX => 0x1b,
        KeyY => 0x1c,
        KeyZ => 0x1d,
        Digit1 => 0x1e,
        Digit2 => 0x1f,
        Digit3 => 0x20,
        Digit4 => 0x21,
        Digit5 => 0x22,
        Digit6 => 0x23,
        Digit7 => 0x24,
        Digit8 => 0x25,
        Digit9 => 0x26,
        Digit0 => 0x27,
        Enter => 0x28,
        Escape => 0x29,
        Backspace => 0x2a,
        Tab => 0x2b,
        Space => 0x2c,
        Minus => 0x2d,
        Equal => 0x2e,
        BracketLeft => 0x2f,
        BracketRight => 0x30,
        Backslash => 0x31,
        Semicolon => 0x33,
        Quote => 0x34,
        Backquote => 0x35,
        Comma => 0x36,
        Period => 0x37,
        Slash => 0x38,
        CapsLock => 0x39,
        F1 => 0x3a,
        F2 => 0x3b,
        F3 => 0x3c,
        F4 => 0x3d,
        F5 => 0x3e,
        F6 => 0x3f,
        F7 => 0x40,
        F8 => 0x41,
        F9 => 0x42,
        F10 => 0x43,
        F11 => 0x44,
        F12 => 0x45,
        PrintScreen => 0x46,
        ScrollLock => 0x47,
        Pause => 0x48,
        Insert => 0x49,
        Home => 0x4a,
        PageUp => 0x4b,
        Delete => 0x4c,
        End => 0x4d,
        PageDown => 0x4e,
        ArrowRight => 0x4f,
        ArrowLeft => 0x50,
        ArrowDown => 0x51,
        ArrowUp => 0x52,
        NumLock => 0x53,
        NumpadDivide => 0x54,
        NumpadMultiply => 0x55,
        NumpadSubtract => 0x56,
        NumpadAdd => 0x57,
        NumpadEnter => 0x58,
        Numpad1 => 0x59,
        Numpad2 => 0x5a,
        Numpad3 => 0x5b,
        Numpad4 => 0x5c,
        Numpad5 => 0x5d,
        Numpad6 => 0x5e,
        Numpad7 => 0x5f,
        Numpad8 => 0x60,
        Numpad9 => 0x61,
        Numpad0 => 0x62,
        NumpadDecimal => 0x63,
        IntlBackslash => 0x64,
        ContextMenu => 0x65,
        Power => 0x66,
        NumpadEqual => 0x67,
        F13 => 0x68,
        F14 => 0x69,
        F15 => 0x6a,
        F16 => 0x6b,
        F17 => 0x6c,
        F18 => 0x6d,
        F19 => 0x6e,
        F20 => 0x6f,
        F21 => 0x70,
        F22 => 0x71,
        F23 => 0x72,
        F24 => 0x73,
        AudioVolumeMute => 0x7f,
        AudioVolumeUp => 0x80,
        AudioVolumeDown => 0x81,
        NumpadComma => 0x85,
        IntlRo => 0x87,
        KanaMode => 0x88,
        IntlYen => 0x89,
        Convert => 0x8a,
        NonConvert => 0x8b,
        Lang1 => 0x90,
        Lang2 => 0x91,
        ControlLeft => 0xe0,
        ShiftLeft => 0xe1,
        AltLeft => 0xe2,
        SuperLeft => 0xe3,
        ControlRight => 0xe4,
        ShiftRight => 0xe5,
        AltRight => 0xe6,
        SuperRight => 0xe7,
        _ => 0,
    }
}

/// What the key means on the user's layout, at the modifier level it was pressed at. A key Windows can't name but
/// that types, as text sent with SendInput or from an on-screen keyboard is, is what it types: on dross a key that
/// types is always a `Character`, and the toolkit treats any other key as a command.
pub fn logical(key: &WinitKey, text: Option<&str>) -> Key {
    let typed = text.and_then(|t| t.chars().next()).filter(|c| !c.is_control());
    match key {
        WinitKey::Unidentified(_) if let Some(c) = typed => Key::Character(c),
        WinitKey::Character(text) => text.chars().next().map_or(Key::Unidentified, Key::Character),
        WinitKey::Dead(_) => Key::Dead,
        WinitKey::Named(named) => match named {
            NamedKey::Enter => Key::Enter,
            NamedKey::Backspace => Key::Backspace,
            NamedKey::Delete => Key::Delete,
            NamedKey::ArrowLeft => Key::Left,
            NamedKey::ArrowRight => Key::Right,
            NamedKey::ArrowUp => Key::Up,
            NamedKey::ArrowDown => Key::Down,
            NamedKey::Home => Key::Home,
            NamedKey::End => Key::End,
            NamedKey::Tab => Key::Tab,
            NamedKey::Escape => Key::Escape,
            NamedKey::PageUp => Key::PageUp,
            NamedKey::PageDown => Key::PageDown,
            NamedKey::Insert => Key::Insert,
            NamedKey::Space => Key::Character(' '),
            NamedKey::PrintScreen => Key::PrintScreen,
            NamedKey::ScrollLock => Key::ScrollLock,
            NamedKey::Pause => Key::Pause,
            NamedKey::ContextMenu => Key::Menu,
            NamedKey::BrowserBack => Key::Back,
            NamedKey::BrowserForward => Key::Forward,
            NamedKey::AudioVolumeUp => Key::VolumeUp,
            NamedKey::AudioVolumeDown => Key::VolumeDown,
            NamedKey::Power => Key::Power,
            NamedKey::CapsLock => Key::CapsLock,
            NamedKey::NumLock => Key::NumLock,
            NamedKey::Shift => Key::Shift,
            NamedKey::Control => Key::Control,
            NamedKey::Alt | NamedKey::AltGraph => Key::Alt,
            NamedKey::Super | NamedKey::Meta => Key::Super,
            named => function(*named).map_or(Key::Unidentified, Key::Function),
        },
        _ => Key::Unidentified,
    }
}

fn function(key: NamedKey) -> Option<u8> {
    use NamedKey::*;
    let keys = [
        F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12, F13, F14, F15, F16, F17, F18, F19, F20, F21, F22, F23, F24,
    ];
    keys.iter().position(|f| *f == key).map(|at| at as u8 + 1)
}

/// What a key types, and the modifiers to report with it. As on dross, a key with Ctrl, Super or Alt held is a command
/// and types nothing, except where the OS types with those held: AltGr on Windows, which it reports as Ctrl and Alt,
/// and Option on a Mac. Those keys type, and report without the modifiers that typed them, so no shortcut fires too.
pub fn typed(text: Option<&str>, state: ModifiersState, key: KeyState) -> (Option<String>, Mods) {
    let mods = super::mods(state);
    let text = text.filter(|t| !t.is_empty() && !t.chars().any(char::is_control));
    let Some(text) = text.filter(|_| key != KeyState::Release) else {
        return (None, mods);
    };
    let (ctrl, alt, command) = (mods.has(Mods::CTRL), mods.has(Mods::ALT), mods.has(Mods::SUPER));
    let plain = Mods(mods.0 & (Mods::SHIFT | Mods::CAPS));
    if cfg!(windows) && ctrl && alt && !command {
        return (Some(text.into()), plain);
    }
    if cfg!(target_os = "macos") && alt && !ctrl && !command {
        return (Some(text.into()), plain);
    }
    if ctrl || alt || command {
        return (None, mods);
    }
    (Some(text.into()), mods)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_type_nothing() {
        assert_eq!(typed(Some("c"), ModifiersState::CONTROL, KeyState::Press), (None, Mods(Mods::CTRL)));
        assert_eq!(typed(Some("c"), ModifiersState::SUPER, KeyState::Press), (None, Mods(Mods::SUPER)));
    }

    #[test]
    fn control_characters_are_keys() {
        assert_eq!(typed(Some("\r"), ModifiersState::empty(), KeyState::Press).0, None);
        assert_eq!(typed(Some("\u{8}"), ModifiersState::empty(), KeyState::Press).0, None);
        assert_eq!(typed(Some("\t"), ModifiersState::empty(), KeyState::Press).0, None);
    }

    #[test]
    fn letters_type() {
        assert_eq!(typed(Some("A"), ModifiersState::SHIFT, KeyState::Press), (Some("A".into()), Mods(Mods::SHIFT)));
        assert_eq!(typed(Some("a"), ModifiersState::empty(), KeyState::Repeat).0.as_deref(), Some("a"));
        assert_eq!(typed(Some("a"), ModifiersState::empty(), KeyState::Release).0, None);
    }

    #[test]
    #[cfg(windows)]
    fn altgr_types_without_shortcut_modifiers() {
        let altgr = ModifiersState::CONTROL | ModifiersState::ALT;
        assert_eq!(typed(Some("€"), altgr, KeyState::Press), (Some("€".into()), Mods(0)));
    }

    #[test]
    fn unnamed_keys_that_type_are_characters() {
        use winit::keyboard::NativeKey;
        let packet = WinitKey::Unidentified(NativeKey::Windows(0xe7));
        assert_eq!(logical(&packet, Some(" ")), Key::Character(' '));
        assert_eq!(logical(&packet, Some("é")), Key::Character('é'));
        assert_eq!(logical(&packet, None), Key::Unidentified);
    }

    #[test]
    fn function_keys() {
        assert_eq!(logical(&WinitKey::Named(NamedKey::F5), None), Key::Function(5));
        assert_eq!(logical(&WinitKey::Named(NamedKey::F24), None), Key::Function(24));
        assert_eq!(usage(PhysicalKey::Code(KeyCode::KeyA)), 0x04);
        assert_eq!(usage(PhysicalKey::Code(KeyCode::NumpadEnter)), 0x58);
    }
}
