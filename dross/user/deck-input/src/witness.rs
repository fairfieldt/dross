//! Passive Seat witness. Source/HID contact IDs are not part of this protocol.
use oscar_desktop::protocol::{Fault, Input, Message, Packet};

pub const READY: &[u8] = b"deck-inputcheck ready\n";
pub const POINTER_MOTION: u32 = 1;
pub const POINTER_DOWN: u32 = 2;
pub const POINTER_UP: u32 = 4;
pub const GAMEPAD_DOWN: u32 = 8;
pub const GAMEPAD_UP: u32 = 16;
pub const LEFT_STICK: u32 = 32;
pub const RIGHT_STICK: u32 = 64;
pub const LEFT_TRIGGER: u32 = 128;
pub const RIGHT_TRIGGER: u32 = 256;
pub const ALL_CLASSES: u32 = 0x1ff;
pub const BUTTON_NAMES: [&str; 24] = [
    "A",
    "B",
    "X",
    "Y",
    "L1",
    "R1",
    "Select",
    "Start",
    "Steam",
    "QAM",
    "L3",
    "R3",
    "Up",
    "Right",
    "Down",
    "Left",
    "L4",
    "L5",
    "R4",
    "R5",
    "left-pad",
    "right-pad",
    "L2",
    "R2",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IdCount {
    pub serial: u32,
    pub window: u32,
    pub count: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PointerChange {
    pub first: bool,
    pub first_motion: bool,
    pub first_down: bool,
    pub first_up: bool,
    pub x: i32,
    pub y: i32,
    pub down: bool,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GamepadChange {
    pub first: bool,
    pub buttons: u32,
    pub pressed: u32,
    pub released: u32,
    pub first_pressed: u32,
    pub first_released: u32,
    pub axes: [i16; 6],
    pub first_axis_groups: u8,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Pointer(PointerChange),
    Gamepad(GamepadChange),
    Other,
}

#[derive(Clone, Copy, Debug)]
pub struct Witness {
    pub packets: u64,
    pub malformed: u64,
    pub non_input: u64,
    pub pointer_packets: u64,
    pub gamepad_packets: u64,
    pub keyboard_packets: u64,
    pub key_packets: u64,
    pub wheel_packets: u64,
    pub classes: u32,
    pub buttons_down: u32,
    pub buttons_up: u32,
    pub initial_buttons: u32,
    pub button_down_counts: [u64; 24],
    pub button_up_counts: [u64; 24],
    pub axis_group_changes: [u64; 4],
    pub axis_min: [i16; 6],
    pub axis_max: [i16; 6],
    pub opcodes: [u64; 32],
    pub ids: [IdCount; 8],
    pub id_count: usize,
    pub id_overflow: u64,
    pointer: Option<(i32, i32, bool)>,
    gamepad: Option<(u32, [i16; 6])>,
    pointer_down: bool,
}
impl Default for Witness {
    fn default() -> Self {
        Self {
            packets: 0,
            malformed: 0,
            non_input: 0,
            pointer_packets: 0,
            gamepad_packets: 0,
            keyboard_packets: 0,
            key_packets: 0,
            wheel_packets: 0,
            classes: 0,
            buttons_down: 0,
            buttons_up: 0,
            initial_buttons: 0,
            button_down_counts: [0; 24],
            button_up_counts: [0; 24],
            axis_group_changes: [0; 4],
            axis_min: [0; 6],
            axis_max: [0; 6],
            opcodes: [0; 32],
            ids: [IdCount::default(); 8],
            id_count: 0,
            id_overflow: 0,
            pointer: None,
            gamepad: None,
            pointer_down: false,
        }
    }
}
impl Witness {
    pub fn complete(&self, required: u32) -> bool {
        required != 0 && required & !ALL_CLASSES == 0 && self.classes & required == required
    }
    /// Runs the actual desktop wire decoder; attached capabilities are refused.
    pub fn packet(&mut self, bytes: &[u8], handles: usize) -> Result<Change, Fault> {
        self.packets += 1;
        if handles != 0 {
            self.malformed += 1;
            return Err(Fault::Ownership);
        }
        let packet = match Packet::decode(bytes) {
            Ok(packet) => packet,
            Err(error) => {
                self.malformed += 1;
                return Err(error);
            }
        };
        let op = u16::from_le_bytes([bytes[6], bytes[7]]) as usize;
        if op < self.opcodes.len() {
            self.opcodes[op] += 1;
        }
        if let Some(id) = self.ids[..self.id_count]
            .iter_mut()
            .find(|id| id.serial == packet.serial && id.window == packet.window)
        {
            id.count += 1;
        } else if self.id_count < self.ids.len() {
            self.ids[self.id_count] = IdCount {
                serial: packet.serial,
                window: packet.window,
                count: 1,
            };
            self.id_count += 1;
        } else {
            self.id_overflow += 1;
        }
        // A seat's relative motion (`SeatMotion`) is a pointer at the position it adds up to.
        let message = match packet.message {
            Message::SeatMotion { dx, dy, down } => {
                let (x, y, _) = self.pointer.unwrap_or((0, 0, false));
                Message::Input(Input::Pointer { x: x.saturating_add(dx), y: y.saturating_add(dy), down })
            }
            Message::SeatWheel { .. } => Message::Input(Input::Wheel { x: 0, y: 0, delta: 0 }),
            message => message,
        };
        match message {
            Message::Input(Input::Pointer { x, y, down }) => {
                self.pointer_packets += 1;
                let first = self.pointer.is_none();
                let motion = self
                    .pointer
                    .is_some_and(|(old_x, old_y, _)| (old_x, old_y) != (x, y));
                // Initial state is a baseline, never a down/up transition.
                let pressed = self.pointer.is_some_and(|(_, _, old)| !old && down);
                let released =
                    self.pointer.is_some_and(|(_, _, old)| old && !down) && self.pointer_down;
                self.pointer_down |= pressed;
                let change = PointerChange {
                    first,
                    first_motion: motion && self.classes & POINTER_MOTION == 0,
                    first_down: pressed && self.classes & POINTER_DOWN == 0,
                    first_up: released && self.classes & POINTER_UP == 0,
                    x,
                    y,
                    down,
                };
                if motion {
                    self.classes |= POINTER_MOTION;
                }
                if pressed {
                    self.classes |= POINTER_DOWN;
                }
                if released {
                    self.classes |= POINTER_UP;
                }
                self.pointer = Some((x, y, down));
                Ok(Change::Pointer(change))
            }
            Message::Input(Input::Gamepad { buttons, axes }) => {
                self.gamepad_packets += 1;
                let first = self.gamepad.is_none();
                let (pressed, released) = self
                    .gamepad
                    .map_or((0, 0), |(old, _)| (buttons & !old, old & !buttons));
                if first {
                    self.initial_buttons = buttons;
                    self.axis_min = axes;
                    self.axis_max = axes;
                }
                let mut groups = 0;
                if let Some((_, previous)) = self.gamepad {
                    for i in 0..6 {
                        self.axis_min[i] = self.axis_min[i].min(axes[i]);
                        self.axis_max[i] = self.axis_max[i].max(axes[i]);
                    }
                    for (i, (begin, end)) in
                        [(0, 2), (2, 4), (4, 5), (5, 6)].into_iter().enumerate()
                    {
                        if axes[begin..end] != previous[begin..end] {
                            let class = LEFT_STICK << i;
                            if self.classes & class == 0 {
                                groups |= 1 << i;
                            }
                            self.axis_group_changes[i] += 1;
                            self.classes |= class;
                        }
                    }
                }
                let change = GamepadChange {
                    first,
                    buttons,
                    pressed,
                    released,
                    first_pressed: pressed & !self.buttons_down,
                    first_released: released & !self.buttons_up,
                    axes,
                    first_axis_groups: groups,
                };
                for i in 0..24 {
                    if pressed & (1 << i) != 0 {
                        self.button_down_counts[i] += 1;
                    }
                    if released & (1 << i) != 0 {
                        self.button_up_counts[i] += 1;
                    }
                }
                self.buttons_down |= pressed;
                self.buttons_up |= released;
                if pressed != 0 {
                    self.classes |= GAMEPAD_DOWN;
                }
                if released & self.buttons_down != 0 {
                    self.classes |= GAMEPAD_UP;
                }
                self.gamepad = Some((buttons, axes));
                Ok(Change::Gamepad(change))
            }
            Message::Input(Input::KeyboardState { .. }) => {
                self.keyboard_packets += 1;
                Ok(Change::Other)
            }
            Message::Input(Input::Key { .. } | Input::SeatKey { .. }) => {
                self.key_packets += 1;
                Ok(Change::Other)
            }
            Message::Input(Input::Wheel { .. }) => {
                self.wheel_packets += 1;
                Ok(Change::Other)
            }
            _ => {
                self.non_input += 1;
                Ok(Change::Other)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn send(w: &mut Witness, input: Input) -> Change {
        w.packet(
            &Packet::new(0, 0, Message::Input(input)).encode().unwrap(),
            0,
        )
        .unwrap()
    }
    #[test]
    fn initial_held_buttons_do_not_claim_an_observed_press_release() {
        let mut w = Witness::default();
        send(
            &mut w,
            Input::Pointer {
                x: 1,
                y: 1,
                down: true,
            },
        );
        send(
            &mut w,
            Input::Pointer {
                x: 1,
                y: 1,
                down: false,
            },
        );
        send(
            &mut w,
            Input::Gamepad {
                buttons: 1 << 8,
                axes: [0; 6],
            },
        );
        send(
            &mut w,
            Input::Gamepad {
                buttons: 0,
                axes: [0; 6],
            },
        );
        assert_eq!(w.classes, 0);
        assert_eq!(w.initial_buttons, 1 << 8);
        assert_eq!(w.buttons_down, 0);
        assert!(!w.complete(POINTER_DOWN | POINTER_UP | GAMEPAD_DOWN | GAMEPAD_UP));
    }
    #[test]
    fn actual_wire_transitions_record_press_release_and_each_axis_group() {
        let mut w = Witness::default();
        send(
            &mut w,
            Input::Pointer {
                x: 1,
                y: 1,
                down: false,
            },
        );
        send(
            &mut w,
            Input::Pointer {
                x: 5,
                y: 6,
                down: true,
            },
        );
        send(
            &mut w,
            Input::Pointer {
                x: 5,
                y: 6,
                down: false,
            },
        );
        send(
            &mut w,
            Input::Gamepad {
                buttons: 0,
                axes: [0; 6],
            },
        );
        send(
            &mut w,
            Input::Gamepad {
                buttons: (1 << 8) | (1 << 9),
                axes: [100, -100, 200, -200, 300, 400],
            },
        );
        send(
            &mut w,
            Input::Gamepad {
                buttons: 0,
                axes: [0; 6],
            },
        );
        assert!(w.complete(ALL_CLASSES));
        assert!(!w.complete(0));
        assert_eq!(w.buttons_down, (1 << 8) | (1 << 9));
        assert_eq!(w.buttons_up, w.buttons_down);
        assert_eq!(w.axis_group_changes, [2; 4]);
        assert_eq!(w.button_down_counts[8], 1);
        assert_eq!(w.button_up_counts[9], 1);
        assert_eq!(w.opcodes[10], 3);
        assert_eq!(w.opcodes[25], 3);
        assert_eq!(w.ids[0].count, 6);
        assert_eq!(w.id_count, 1);
        assert_eq!(w.axis_min, [0, -100, 0, -200, 0, 0]);
    }
    #[test]
    fn a_seats_relative_motion_and_its_wheel_count_as_pointer_and_wheel() {
        let mut w = Witness::default();
        let mut seat = |message| w.packet(&Packet::new(0, 0, message).encode().unwrap(), 0).unwrap();
        seat(Message::SeatMotion { dx: 0, dy: 0, down: false });
        seat(Message::SeatMotion { dx: 4, dy: -2, down: false });
        seat(Message::SeatMotion { dx: 0, dy: 0, down: true });
        seat(Message::SeatMotion { dx: 0, dy: 0, down: false });
        seat(Message::SeatWheel { delta: 1, trackpad: false });
        assert_eq!(w.classes & (POINTER_MOTION | POINTER_DOWN | POINTER_UP), POINTER_MOTION | POINTER_DOWN | POINTER_UP);
        assert_eq!((w.pointer_packets, w.wheel_packets), (4, 1));
    }

    #[test]
    fn malformed_or_capability_packets_never_count_as_input() {
        let mut w = Witness::default();
        assert!(w.packet(b"bad", 0).is_err());
        let bytes = Packet::new(
            0,
            0,
            Message::Input(Input::Pointer {
                x: 1,
                y: 1,
                down: true,
            }),
        )
        .encode()
        .unwrap();
        assert_eq!(w.packet(&bytes, 1), Err(Fault::Ownership));
        assert_eq!(w.malformed, 2);
        assert_eq!(w.classes, 0);
        assert_eq!(w.id_count, 0);
        assert_eq!(w.pointer_packets, 0);
    }
    #[test]
    fn packet_identity_tracking_is_bounded_without_source_id_claims() {
        let mut w = Witness::default();
        for i in 0..20 {
            let bytes = Packet::new(
                i,
                i + 1,
                Message::Input(Input::Wheel {
                    x: 0,
                    y: 0,
                    delta: 1,
                }),
            )
            .encode()
            .unwrap();
            w.packet(&bytes, 0).unwrap();
        }
        assert_eq!(w.id_count, 8);
        assert_eq!(w.id_overflow, 12);
        assert_eq!(w.classes, 0);
    }
}
