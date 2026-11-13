//! Translate Oscar's physical keys, committed text and pointer stream once.
//! Ordinary key text is already inserted by Servo's keyboard default action;
//! Oscar's paired Text message is consumed rather than inserted a second time.
use oscar_desktop::protocol::{Input, Key as OscarKey, KeyState as OscarState, Mods, Preedit};
use servo::input_events::{
    ImeEvent, InputEvent, InputStateSnapshot, KeyboardEvent, MouseButton, MouseButtonAction,
    MouseButtonEvent, MouseButtons, MouseMoveEvent, WheelDelta, WheelEvent, WheelMode,
};
use servo::{
    Code, CompositionEvent, CompositionState, DevicePoint, Key, KeyState, Location, Modifiers,
    NamedKey, WebView,
};

#[path = "seat.rs"]
mod seat;
use seat::OwnedKeys;
pub use seat::Seat;

impl Seat {
    pub fn snapshot(&self) -> InputStateSnapshot {
        let mut pressed_mouse_buttons = MouseButtons::empty();
        for (pressed, flag) in [
            (self.primary, MouseButtons::Primary),
            (self.back, MouseButtons::Back),
            (self.forward, MouseButtons::Forward),
        ] {
            if pressed {
                pressed_mouse_buttons.insert(flag);
            }
        }
        InputStateSnapshot {
            modifiers: modifiers(self.modifiers()),
            pressed_mouse_buttons,
        }
    }

    pub fn reconcile(&self, view: &WebView) {
        view.notify_input_state(self.snapshot());
    }
}

// Match Servo's desktop shell notch distance. The renderer consumes pixel
// deltas; passing raw notches as DeltaLine would move only one pixel each.
const WHEEL_NOTCH_PIXELS: f64 = 76.0;

#[derive(Default)]
pub struct InputState {
    down: bool,
    composing: bool,
    paired_text: Option<String>,
    modifiers: Modifiers,
    pointer: (i32, i32),
    pressed: OwnedKeys,
    pointer_suppressed: bool,
}

impl InputState {
    pub fn input(&mut self, view: &WebView, input: Input, seat: &Seat) {
        self.modifiers = modifiers(seat.modifiers());
        match input {
            Input::Pointer { x, y, down } => {
                self.pointer = (x, y);
                let down = if self.pointer_suppressed {
                    if !down {
                        self.pointer_suppressed = false;
                    }
                    false
                } else {
                    down
                };
                let point = DevicePoint::new(x as f32, y as f32).into();
                view.notify_input_event(InputEvent::MouseMove(MouseMoveEvent::new(point)));
                if down != self.down {
                    view.notify_input_event(InputEvent::MouseButton(MouseButtonEvent::new(
                        if down {
                            MouseButtonAction::Down
                        } else {
                            MouseButtonAction::Up
                        },
                        MouseButton::Primary,
                        point,
                    )));
                }
                self.down = down;
            }
            Input::SecondaryPress { x, y } => {
                let point = DevicePoint::new(x as f32, y as f32).into();
                // Oscar reports a secondary activation rather than a held
                // secondary state, so dispatch the complete button gesture.
                for action in [MouseButtonAction::Down, MouseButtonAction::Up] {
                    view.notify_input_event(InputEvent::MouseButton(MouseButtonEvent::new(
                        action,
                        MouseButton::Secondary,
                        point,
                    )));
                }
            }
            Input::Wheel { x, y, delta } => {
                view.notify_input_event(InputEvent::Wheel(WheelEvent::new(
                    WheelDelta {
                        x: 0.0,
                        y: delta as f64 * WHEEL_NOTCH_PIXELS,
                        z: 0.0,
                        mode: WheelMode::DeltaPixel,
                    },
                    DevicePoint::new(x as f32, y as f32).into(),
                    self.modifiers,
                )));
            }
            Input::Key {
                usage,
                logical,
                state,
                mods,
            } => {
                // A new tab or focus owner never received an old keydown.
                // Its later repeat/release must not be retargeted there.
                if !self.pressed.transition(usage, logical, state) {
                    self.paired_text = None;
                    if state == OscarState::Repeat && !mods.shortcut() && !mods.has(Mods::ALT) {
                        if let OscarKey::Character(character) = logical {
                            self.paired_text = Some(character.to_string());
                        }
                    }
                    return;
                }
                self.paired_text = None;
                if state != OscarState::Release && !mods.shortcut() && !mods.has(Mods::ALT) {
                    if let OscarKey::Character(character) = logical {
                        self.paired_text = Some(character.to_string());
                    }
                }
                let key = if self.composing && matches!(logical, OscarKey::Character(_)) {
                    NamedKey::Process.into()
                } else {
                    key(logical)
                };
                view.notify_input_event(InputEvent::Keyboard(KeyboardEvent::new_without_event(
                    if state == OscarState::Release {
                        KeyState::Up
                    } else {
                        KeyState::Down
                    },
                    key,
                    physical_code(usage),
                    Location::Standard,
                    self.modifiers,
                    state == OscarState::Repeat,
                    self.composing,
                )));
            }
            // Native windowd converts the trusted seat's raw reports into the
            // per-window events above. Raw seat/gamepad streams need their own
            // negotiated API and are not treated as keyboard input here.
            _ => {}
        }
    }

    pub fn text(&mut self, view: &WebView, text: String) {
        if self.composing {
            self.composing = false;
            self.paired_text = None;
            view.notify_input_event(InputEvent::Ime(ImeEvent::Composition(CompositionEvent {
                state: CompositionState::End,
                data: text,
            })));
        } else if self.paired_text.take().as_ref() != Some(&text) {
            view.notify_input_event(InputEvent::Ime(ImeEvent::Commit(text)));
        }
    }

    pub fn preedit(&mut self, view: &WebView, preedit: Preedit) {
        self.paired_text = None;
        if preedit.utf8.is_empty() {
            if self.composing {
                self.composing = false;
                view.notify_input_event(InputEvent::Ime(ImeEvent::Composition(CompositionEvent {
                    state: CompositionState::End,
                    data: String::new(),
                })));
            }
            return;
        }
        if !self.composing {
            self.composing = true;
            view.notify_input_event(InputEvent::Ime(ImeEvent::Composition(CompositionEvent {
                state: CompositionState::Start,
                data: String::new(),
            })));
        }
        view.notify_input_event(InputEvent::Ime(ImeEvent::Composition(CompositionEvent {
            state: CompositionState::Update,
            data: preedit.utf8,
        })));
    }

    fn focus_lost(&mut self, view: &WebView) {
        // Composition ends after cancel() releases this page's owned gestures.
        self.preedit(view, Preedit::default());
        self.modifiers = Modifiers::empty();
    }

    /// End input ownership before switching tabs or moving focus into chrome.
    /// Later physical releases must not finish an old gesture in another page.
    pub fn cancel(&mut self, view: &WebView, seat: &Seat) {
        seat.reconcile(view);
        self.modifiers = modifiers(seat.modifiers());
        if self.down {
            self.pointer_suppressed = true;
            view.notify_input_event(InputEvent::MouseButton(MouseButtonEvent::new(
                MouseButtonAction::Up,
                MouseButton::Primary,
                DevicePoint::new(self.pointer.0 as f32, self.pointer.1 as f32).into(),
            )));
            self.down = false;
        }
        for (usage, logical) in self.pressed.take() {
            let key = if self.composing && matches!(logical, OscarKey::Character(_)) {
                NamedKey::Process.into()
            } else {
                key(logical)
            };
            view.notify_input_event(InputEvent::Keyboard(KeyboardEvent::new_without_event(
                KeyState::Up,
                key,
                physical_code(usage),
                Location::Standard,
                self.modifiers,
                false,
                self.composing,
            )));
        }
        self.focus_lost(view);
        self.paired_text = None;
        // Cancellation may emit several ordinary keyups. Their legacy modifier
        // heuristics must not replace the actual still-held physical state.
        seat.reconcile(view);
    }

    pub fn suppress_pointer_until_release(&mut self, held: bool) {
        self.pointer_suppressed = held;
    }

    /// The previous document is no longer an event target. Do not synthesize
    /// its mouseup, keyup or composition-end into the newly committed page.
    pub fn document_changed(&mut self) {
        let pointer_suppressed = self.down || self.pointer_suppressed;
        let paired_text = self.paired_text.take();
        *self = Self {
            pointer_suppressed,
            // Consume a queued Text paired with an old physical key once.
            paired_text,
            ..Self::default()
        };
    }
}

fn modifiers(mods: Mods) -> Modifiers {
    let mut result = Modifiers::empty();
    for (source, target) in [
        (Mods::SHIFT, Modifiers::SHIFT),
        (Mods::CTRL, Modifiers::CONTROL),
        (Mods::ALT, Modifiers::ALT),
        (Mods::SUPER, Modifiers::META),
        (Mods::CAPS, Modifiers::CAPS_LOCK),
    ] {
        if mods.has(source) {
            result.insert(target);
        }
    }
    result
}

fn key(key: OscarKey) -> Key {
    use OscarKey as O;
    let name = match key {
        O::Character(character) => return Key::Character(character.to_string()),
        O::Function(number) => {
            return format!("F{number}")
                .parse()
                .unwrap_or(NamedKey::Unidentified.into());
        }
        O::Enter => NamedKey::Enter,
        O::Backspace => NamedKey::Backspace,
        O::Delete => NamedKey::Delete,
        O::Left => NamedKey::ArrowLeft,
        O::Right => NamedKey::ArrowRight,
        O::Up => NamedKey::ArrowUp,
        O::Down => NamedKey::ArrowDown,
        O::Home => NamedKey::Home,
        O::End => NamedKey::End,
        O::Tab => NamedKey::Tab,
        O::Escape => NamedKey::Escape,
        O::PageUp => NamedKey::PageUp,
        O::PageDown => NamedKey::PageDown,
        O::Insert => NamedKey::Insert,
        O::PrintScreen => NamedKey::PrintScreen,
        O::ScrollLock => NamedKey::ScrollLock,
        O::Pause => NamedKey::Pause,
        O::Menu => NamedKey::ContextMenu,
        O::Back => NamedKey::BrowserBack,
        O::Forward => NamedKey::BrowserForward,
        O::CapsLock => NamedKey::CapsLock,
        O::NumLock => NamedKey::NumLock,
        O::Shift => NamedKey::Shift,
        O::Control => NamedKey::Control,
        O::Alt => NamedKey::Alt,
        O::Super => NamedKey::Meta,
        O::Dead => NamedKey::Dead,
        O::VolumeUp => NamedKey::AudioVolumeUp,
        O::VolumeDown => NamedKey::AudioVolumeDown,
        O::Power => NamedKey::Power,
        O::Unidentified => NamedKey::Unidentified,
    };
    name.into()
}

fn physical_code(usage: u8) -> Code {
    let name = match usage {
        0x04..=0x1d => {
            return format!("Key{}", (b'A' + usage - 4) as char)
                .parse()
                .unwrap();
        }
        0x1e..=0x26 => return format!("Digit{}", usage - 0x1d).parse().unwrap(),
        0x27 => "Digit0",
        0x28 => "Enter",
        0x29 => "Escape",
        0x2a => "Backspace",
        0x2b => "Tab",
        0x2c => "Space",
        0x2d => "Minus",
        0x2e => "Equal",
        0x2f => "BracketLeft",
        0x30 => "BracketRight",
        0x31 => "Backslash",
        0x33 => "Semicolon",
        0x34 => "Quote",
        0x35 => "Backquote",
        0x36 => "Comma",
        0x37 => "Period",
        0x38 => "Slash",
        0x39 => "CapsLock",
        0x3a..=0x45 => return format!("F{}", usage - 0x39).parse().unwrap(),
        0x46 => "PrintScreen",
        0x47 => "ScrollLock",
        0x48 => "Pause",
        0x49 => "Insert",
        0x4a => "Home",
        0x4b => "PageUp",
        0x4c => "Delete",
        0x4d => "End",
        0x4e => "PageDown",
        0x4f => "ArrowRight",
        0x50 => "ArrowLeft",
        0x51 => "ArrowDown",
        0x52 => "ArrowUp",
        0xe0 => "ControlLeft",
        0xe1 => "ShiftLeft",
        0xe2 => "AltLeft",
        0xe3 => "MetaLeft",
        0xe4 => "ControlRight",
        0xe5 => "ShiftRight",
        0xe6 => "AltRight",
        0xe7 => "MetaRight",
        _ => "Unidentified",
    };
    name.parse().unwrap_or(Code::Unidentified)
}
