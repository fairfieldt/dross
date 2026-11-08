//! Native seat reports translated to Richter's event types, without a winit window.
use anyhow::{Result, anyhow};
use oscar_desktop::protocol::{Input as Native, Key, KeyState};
use richter::client::input::Input;
use winit::event::{
    DeviceEvent, ElementState, Event, KeyboardInput, ModifiersState, MouseScrollDelta,
    VirtualKeyCode as V, WindowEvent,
};
#[derive(Default)]
pub struct NativeInput {
    keys: [u8; 6],
    modifiers: u8,
    pointer: Option<(i32, i32)>,
    down: bool,
    buttons: u32,
    axes: [i16; 6],
    held: std::collections::HashSet<V>,
}
impl NativeInput {
    fn event(input: &mut Input, event: WindowEvent<'_>) -> Result<()> {
        input
            .handle_event::<()>(Event::WindowEvent {
                window_id: unsafe { winit::window::WindowId::dummy() },
                event,
            })
            .map_err(|e| anyhow!("input: {e}"))
    }
    fn key(input: &mut Input, key: V, down: bool) -> Result<()> {
        #[allow(deprecated)]
        Self::event(
            input,
            WindowEvent::KeyboardInput {
                device_id: unsafe { winit::event::DeviceId::dummy() },
                input: KeyboardInput {
                    scancode: 0,
                    state: if down {
                        ElementState::Pressed
                    } else {
                        ElementState::Released
                    },
                    virtual_keycode: Some(key),
                    modifiers: ModifiersState::empty(),
                },
                is_synthetic: false,
            },
        )
    }
    pub fn release(&mut self, input: &mut Input) -> Result<()> {
        self.keys = [0; 6];
        self.modifiers = 0;
        self.buttons = 0;
        self.axes = [0; 6];
        self.down = false;
        self.pointer = None;
        // Release game bindings even if focus changed to menu/console before
        // the physical release arrived. Those input handlers ignore key-up.
        let focus = input.focus();
        input.set_focus(richter::client::input::InputFocus::Game);
        let result = self.sync_keys(input);
        input.set_focus(focus);
        result
    }

    pub fn text(&mut self, input: &mut Input, text: &str) -> Result<()> {
        for character in text.chars() {
            Self::event(input, WindowEvent::ReceivedCharacter(character))?;
        }
        Ok(())
    }

    pub fn handle(&mut self, input: &mut Input, event: Native) -> Result<()> {
        match event {
            Native::KeyboardState { keys, modifiers } => {
                self.keys = keys;
                self.modifiers = modifiers;
                self.sync_keys(input)?;
            }

            Native::Key {
                logical,
                state,
                mods,
                ..
            } if state != KeyState::Release && !mods.shortcut() => {
                // OSCR v3 commits printable text separately, after layout/composition.
                let character = match logical {
                    Key::Enter => Some('\r'),
                    Key::Backspace => Some('\x08'),
                    Key::Tab => Some('\t'),
                    _ => None,
                };
                if let Some(c) = character {
                    Self::event(input, WindowEvent::ReceivedCharacter(c))?;
                }
            }
            Native::Pointer { x, y, down } => {
                if let Some((oldx, oldy)) = self.pointer {
                    input
                        .handle_event::<()>(Event::DeviceEvent {
                            device_id: unsafe { winit::event::DeviceId::dummy() },
                            event: DeviceEvent::MouseMotion {
                                delta: ((x - oldx) as f64, (y - oldy) as f64),
                            },
                        })
                        .map_err(|e| anyhow!("mouse: {e}"))?;
                }
                if self.down != down {
                    self.down = down;
                    self.sync_keys(input)?;
                }

                self.pointer = Some((x, y));
                self.down = down;
            }
            Native::Wheel { delta, .. } => {
                #[allow(deprecated)]
                Self::event(
                    input,
                    WindowEvent::MouseWheel {
                        device_id: unsafe { winit::event::DeviceId::dummy() },
                        delta: MouseScrollDelta::LineDelta(0., delta as f32),
                        phase: winit::event::TouchPhase::Moved,
                        modifiers: ModifiersState::empty(),
                    },
                )?;
            }
            Native::Gamepad { buttons, axes } => {
                self.buttons = buttons;
                self.axes = axes;
                self.sync_keys(input)?;
            }

            _ => {}
        }
        Ok(())
    }
    pub fn console_key(
        &mut self,
        input: &mut Input,
        key: Key,
        mods: oscar_desktop::protocol::Mods,
    ) -> Result<bool> {
        if mods.shortcut() {
            return Ok(false);
        }
        let character = match key {
            Key::Enter => Some('\r'),
            Key::Backspace => Some('\x08'),
            Key::Tab => Some('\t'),
            _ => None,
        };
        if let Some(c) = character {
            Self::event(input, WindowEvent::ReceivedCharacter(c))?;
            return Ok(true);
        }
        let key = match key {
            Key::Left => V::Left,
            Key::Right => V::Right,
            Key::Up => V::Up,
            Key::Down => V::Down,
            Key::Escape => V::Escape,
            _ => return Ok(false),
        };
        Self::key(input, key, true)?;
        Self::key(input, key, false)?;
        Ok(true)
    }
    fn sync_keys(&mut self, input: &mut Input) -> Result<()> {
        let mut desired: std::collections::HashSet<V> =
            self.keys.into_iter().filter_map(hid).collect();
        for (bit, key) in [
            (0, V::LControl),
            (1, V::LShift),
            (2, V::LAlt),
            (3, V::LWin),
            (4, V::RControl),
            (5, V::RShift),
            (6, V::RAlt),
            (7, V::RWin),
        ] {
            if self.modifiers & (1 << bit) != 0 {
                desired.insert(key);
            }
        }
        for (bit, key) in [
            (
                0,
                if input.focus() == richter::client::input::InputFocus::Menu {
                    V::Return
                } else {
                    V::Space
                },
            ),
            (2, V::E),
            (7, V::Escape),
            (12, V::Up),
            (13, V::Right),
            (14, V::Down),
            (15, V::Left),
            (23, V::LControl),
        ] {
            if self.buttons & (1 << bit) != 0 {
                desired.insert(key);
            }
        }
        if input.focus() == richter::client::input::InputFocus::Menu && self.buttons & (1 << 1) != 0
        {
            desired.insert(V::Escape);
        }
        for (axis, positive, key) in [
            (0, false, V::A),
            (0, true, V::D),
            (1, false, V::W),
            (1, true, V::S),
        ] {
            if if positive {
                self.axes[axis] > 8000
            } else {
                self.axes[axis] < -8000
            } {
                desired.insert(key);
            }
        }
        if self.down {
            desired.insert(V::LControl);
        }
        for key in self.held.difference(&desired) {
            Self::key(input, *key, false)?;
        }
        for key in desired.difference(&self.held) {
            Self::key(input, *key, true)?;
        }
        self.held = desired;
        Ok(())
    }
    pub fn frame(&self, input: &mut Input, dt: f64) -> Result<()> {
        let axis = |x: i16| {
            if x.unsigned_abs() < 6000 {
                0.
            } else {
                x as f64 / 32767.
            }
        };
        input
            .handle_event::<()>(Event::DeviceEvent {
                device_id: unsafe { winit::event::DeviceId::dummy() },
                event: DeviceEvent::MouseMotion {
                    delta: (
                        axis(self.axes[2]) * dt * 900.,
                        axis(self.axes[3]) * dt * 900.,
                    ),
                },
            })
            .map_err(|e| anyhow!("stick: {e}"))
    }
}
fn hid(code: u8) -> Option<V> {
    Some(match code {
        4 => V::A,
        5 => V::B,
        6 => V::C,
        7 => V::D,
        8 => V::E,
        9 => V::F,
        10 => V::G,
        11 => V::H,
        12 => V::I,
        13 => V::J,
        14 => V::K,
        15 => V::L,
        16 => V::M,
        17 => V::N,
        18 => V::O,
        19 => V::P,
        20 => V::Q,
        21 => V::R,
        22 => V::S,
        23 => V::T,
        24 => V::U,
        25 => V::V,
        26 => V::W,
        27 => V::X,
        28 => V::Y,
        29 => V::Z,
        30 => V::Key1,
        31 => V::Key2,
        32 => V::Key3,
        33 => V::Key4,
        34 => V::Key5,
        35 => V::Key6,
        36 => V::Key7,
        37 => V::Key8,
        38 => V::Key9,
        39 => V::Key0,
        40 => V::Return,
        41 => V::Escape,
        42 => V::Back,
        43 => V::Tab,
        44 => V::Space,
        53 => V::Grave,
        79 => V::Right,
        80 => V::Left,
        81 => V::Down,
        82 => V::Up,
        _ => return None,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use richter::{
        client::{
            input::{InputFocus, game::Action},
            menu::{MenuBodyView, MenuBuilder, MenuView},
        },
        common::console::{CmdRegistry, Console, CvarRegistry},
    };
    use std::{cell::RefCell, rc::Rc};
    pub(crate) fn input_with_console() -> (Input, Rc<RefCell<Console>>) {
        let names = Rc::new(RefCell::new(Vec::new()));
        let commands = Rc::new(RefCell::new(CmdRegistry::new(names.clone())));
        let cvars = Rc::new(RefCell::new(CvarRegistry::new(names)));
        let console = Rc::new(RefCell::new(Console::new(commands, cvars)));
        let menu = Rc::new(RefCell::new(
            MenuBuilder::new()
                .add_action("Quit", Box::new(|| ()))
                .build(MenuView {
                    draw_plaque: false,
                    title_path: String::new(),
                    body: MenuBodyView::Dynamic,
                }),
        ));
        let mut input = Input::new(InputFocus::Game, console.clone(), menu);
        input.bind_defaults();
        (input, console)
    }
    fn input() -> Input {
        input_with_console().0
    }
    #[test]
    fn committed_text_is_not_duplicated_by_key_or_release() {
        use oscar_desktop::protocol::Mods;
        let (mut input, console) = input_with_console();
        input.set_focus(InputFocus::Console);
        let mut native = NativeInput::default();
        for state in [KeyState::Press, KeyState::Release] {
            native
                .handle(
                    &mut input,
                    Native::Key {
                        usage: 8,
                        logical: Key::Character('e'),
                        state,
                        mods: Mods(0),
                    },
                )
                .unwrap();
        }
        assert_eq!(console.borrow().get_string(), "");
        native.text(&mut input, "é").unwrap();
        native
            .handle(
                &mut input,
                Native::Key {
                    usage: 42,
                    logical: Key::Backspace,
                    state: KeyState::Release,
                    mods: Mods(0),
                },
            )
            .unwrap();
        assert_eq!(console.borrow().get_string(), "é");
        native
            .handle(
                &mut input,
                Native::Key {
                    usage: 42,
                    logical: Key::Backspace,
                    state: KeyState::Press,
                    mods: Mods(0),
                },
            )
            .unwrap();
        assert_eq!(console.borrow().get_string(), "");
    }
    #[test]
    fn keyboard_and_gamepad_holds_merge() {
        let mut input = input();
        let mut native = NativeInput::default();
        native
            .handle(
                &mut input,
                Native::KeyboardState {
                    keys: [26, 0, 0, 0, 0, 0],
                    modifiers: 0,
                },
            )
            .unwrap();
        native
            .handle(
                &mut input,
                Native::Gamepad {
                    buttons: 0,
                    axes: [0, -20000, 0, 0, 0, 0],
                },
            )
            .unwrap();
        native
            .handle(
                &mut input,
                Native::KeyboardState {
                    keys: [0; 6],
                    modifiers: 0,
                },
            )
            .unwrap();
        assert!(input.game_input().unwrap().action_state(Action::Forward));
        native
            .handle(
                &mut input,
                Native::Gamepad {
                    buttons: 0,
                    axes: [0; 6],
                },
            )
            .unwrap();
        assert!(!input.game_input().unwrap().action_state(Action::Forward));
    }
    #[test]
    fn focus_loss_releases_attack_and_pointer_history() {
        let mut input = input();
        let mut native = NativeInput::default();
        native
            .handle(
                &mut input,
                Native::Pointer {
                    x: 20,
                    y: 20,
                    down: true,
                },
            )
            .unwrap();
        assert!(input.game_input().unwrap().action_state(Action::Attack));
        native.release(&mut input).unwrap();
        assert!(!input.game_input().unwrap().action_state(Action::Attack));
        assert!(native.pointer.is_none());
        native
            .handle(
                &mut input,
                Native::Pointer {
                    x: 300,
                    y: 300,
                    down: false,
                },
            )
            .unwrap();
        assert_eq!(input.game_input().unwrap().mouse_delta(), (0., 0.));
    }
    #[test]
    fn opening_menu_then_losing_focus_releases_game_bindings() {
        let mut input = input();
        let mut native = NativeInput::default();
        native
            .handle(
                &mut input,
                Native::KeyboardState {
                    keys: [26, 0, 0, 0, 0, 0],
                    modifiers: 0,
                },
            )
            .unwrap();
        assert!(input.game_input().unwrap().action_state(Action::Forward));
        input.set_focus(InputFocus::Menu);
        native.release(&mut input).unwrap();
        assert_eq!(input.focus(), InputFocus::Menu);
        input.set_focus(InputFocus::Game);
        assert!(!input.game_input().unwrap().action_state(Action::Forward));
    }
}
