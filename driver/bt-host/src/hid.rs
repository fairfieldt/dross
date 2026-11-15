//! HID over GATT in boot protocol (HOGP 1.0 §4.4, HIDS 1.0): a keyboard's and a mouse's input reports as notifications
//! in the boot layouts (HID 1.11 Appendix B), so no report map needs reading. Sans-I/O: the caller makes each request
//! [`Hid`] asks for and hands it the answer, on a link that is already encrypted (HIDS requires it).
//!
//! The steps: every characteristic declaration (Read By Type 0x2803, page by page); for each boot input report
//! (Boot Keyboard Input 0x2A22, Boot Mouse Input 0x2A33) its Client Characteristic Configuration (Find Information
//! over its descriptors, 0x2902), written to notify; then the HID service's Protocol Mode (0x2A4E) set to boot by Write
//! Command, where the device has one. A device with neither boot input report is not one this host can read.
use alloc::vec::Vec;

use crate::att::{AttributeData, ErrorResponse, Uuid, error_code};

pub const CHARACTERISTIC: u16 = 0x2803;
pub const CLIENT_CONFIGURATION: u16 = 0x2902;
pub const BOOT_KEYBOARD_INPUT: u16 = 0x2A22;
pub const BOOT_MOUSE_INPUT: u16 = 0x2A33;
pub const PROTOCOL_MODE: u16 = 0x2A4E;
/// Protocol Mode's value for boot protocol (HIDS §3.1).
const BOOT: u8 = 0;
/// Client Characteristic Configuration: notifications on (Vol 3 Part G §3.3.3.3).
const NOTIFY: [u8; 2] = [1, 0];
/// The longest characteristic list read: a keyboard has some 20.
const MAX_CHARACTERISTICS: usize = 128;

/// What to send next.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Request {
    ReadByType { start: u16, end: u16 },
    FindInformation { start: u16, end: u16 },
    /// A Write Request; its Write Response (or error) goes to [`Hid::written`].
    Write { handle: u16, value: Vec<u8> },
    /// A Write Command: nothing comes back; call [`Hid::sent`] once it is queued.
    WriteCommand { handle: u16, value: Vec<u8> },
}

/// The device's boot input reports, by the handle their notifications carry.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Inputs {
    pub keyboard: Option<u16>,
    pub mouse: Option<u16>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    /// Send this.
    Send,
    /// Notifications are on: these reports will arrive.
    Ready(Inputs),
    /// No boot keyboard or mouse input report, or one whose notifications can't be turned on.
    Unsupported,
    /// An answer this procedure didn't ask for, or one out of its layout.
    Malformed,
}

#[derive(Clone, Copy, Debug)]
struct Characteristic {
    declaration: u16,
    properties: u8,
    value: u16,
    uuid: Option<u16>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Characteristics,
    /// Looking for the configuration of `inputs[index]` from `start`.
    Configuration { index: usize, start: u16 },
    Enable { index: usize },
    Mode,
    Done,
}

/// One discovery and set-up of a device's boot reports.
pub struct Hid {
    phase: Phase,
    characteristics: Vec<Characteristic>,
    /// The boot input reports found: (value handle, is keyboard, last handle of its descriptors).
    inputs: Vec<(u16, bool, u16)>,
    enabled: Inputs,
    next: Option<Request>,
}

/// Characteristic Properties: Notify (Vol 3 Part G §3.3.1.1).
const NOTIFY_PROPERTY: u8 = 0x10;
const WRITE_WITHOUT_RESPONSE: u8 = 0x04;

impl Hid {
    pub fn new() -> Self {
        Self {
            phase: Phase::Characteristics,
            characteristics: Vec::new(),
            inputs: Vec::new(),
            enabled: Inputs::default(),
            next: Some(Request::ReadByType { start: 1, end: 0xFFFF }),
        }
    }
    /// The request to send now, once per [`Outcome::Send`].
    pub fn request(&mut self) -> Option<Request> {
        self.next.take()
    }
    fn send(&mut self, request: Request) -> Outcome {
        self.next = Some(request);
        Outcome::Send
    }

    pub fn read_by_type(&mut self, list: &[AttributeData]) -> Outcome {
        if self.phase != Phase::Characteristics {
            return Outcome::Malformed;
        }
        let mut last = 0;
        for a in list {
            // Properties, value handle, then a 2- or 16-octet type.
            let uuid = match a.value.len() {
                5 => Some(u16::from_le_bytes([a.value[3], a.value[4]])),
                19 => None,
                _ => return Outcome::Malformed,
            };
            let value = u16::from_le_bytes([a.value[1], a.value[2]]);
            if a.handle <= last || value <= a.handle || self.characteristics.last().is_some_and(|c| a.handle <= c.declaration) {
                return Outcome::Malformed;
            }
            last = a.handle;
            if self.characteristics.len() == MAX_CHARACTERISTICS {
                return Outcome::Unsupported;
            }
            self.characteristics.push(Characteristic { declaration: a.handle, properties: a.value[0], value, uuid });
        }
        if last == 0xFFFF {
            return self.plan();
        }
        self.send(Request::ReadByType { start: last + 1, end: 0xFFFF })
    }

    pub fn att_error(&mut self, error: &ErrorResponse) -> Outcome {
        match self.phase {
            // The end of the list.
            Phase::Characteristics if error.code == error_code::ATTRIBUTE_NOT_FOUND => self.plan(),
            // No descriptors there: this report can't notify; try the other.
            Phase::Configuration { index, .. } if error.code == error_code::ATTRIBUTE_NOT_FOUND => self.configuration(index + 1),
            // A refused CCCD write: the same.
            Phase::Enable { index } => self.configuration(index + 1),
            _ => Outcome::Unsupported,
        }
    }

    fn plan(&mut self) -> Outcome {
        let list = &self.characteristics;
        for (i, c) in list.iter().enumerate() {
            let keyboard = match c.uuid {
                Some(BOOT_KEYBOARD_INPUT) => true,
                Some(BOOT_MOUSE_INPUT) => false,
                _ => continue,
            };
            if c.properties & NOTIFY_PROPERTY == 0 || self.inputs.iter().any(|&(_, k, _)| k == keyboard) {
                continue;
            }
            // Its descriptors run to the next declaration.
            let end = list.get(i + 1).map_or(0xFFFF, |n| n.declaration - 1);
            if end > c.value {
                self.inputs.push((c.value, keyboard, end));
            }
        }
        self.configuration(0)
    }

    fn configuration(&mut self, index: usize) -> Outcome {
        match self.inputs.get(index) {
            Some(&(value, _, end)) => {
                self.phase = Phase::Configuration { index, start: value + 1 };
                self.send(Request::FindInformation { start: value + 1, end })
            }
            None if self.enabled == Inputs::default() => Outcome::Unsupported,
            None => self.mode(),
        }
    }

    pub fn information(&mut self, list: &[(u16, Uuid)]) -> Outcome {
        let Phase::Configuration { index, start } = self.phase else { return Outcome::Malformed };
        let (_, _, end) = self.inputs[index];
        if list.iter().any(|&(h, _)| h < start || h > end) || list.windows(2).any(|w| w[1].0 <= w[0].0) {
            return Outcome::Malformed;
        }
        if let Some(&(handle, _)) = list.iter().find(|(_, u)| *u == Uuid::Uuid16(CLIENT_CONFIGURATION)) {
            self.phase = Phase::Enable { index };
            return self.send(Request::Write { handle, value: NOTIFY.to_vec() });
        }
        match list.last() {
            Some(&(h, _)) if h < end => {
                self.phase = Phase::Configuration { index, start: h + 1 };
                self.send(Request::FindInformation { start: h + 1, end })
            }
            // No configuration: this report can't notify; try the other.
            _ => self.configuration(index + 1),
        }
    }

    pub fn written(&mut self, ok: bool) -> Outcome {
        let Phase::Enable { index } = self.phase else { return Outcome::Malformed };
        if ok {
            let (value, keyboard, _) = self.inputs[index];
            if keyboard {
                self.enabled.keyboard = Some(value);
            } else {
                self.enabled.mouse = Some(value);
            }
        }
        self.configuration(index + 1)
    }

    fn mode(&mut self) -> Outcome {
        let mode = self
            .characteristics
            .iter()
            .find(|c| c.uuid == Some(PROTOCOL_MODE) && c.properties & WRITE_WITHOUT_RESPONSE != 0)
            .map(|c| c.value);
        match mode {
            Some(handle) => {
                self.phase = Phase::Mode;
                self.send(Request::WriteCommand { handle, value: alloc::vec![BOOT] })
            }
            None => self.done(),
        }
    }

    /// The Write Command is queued.
    pub fn sent(&mut self) -> Outcome {
        if self.phase != Phase::Mode {
            return Outcome::Malformed;
        }
        self.done()
    }

    fn done(&mut self) -> Outcome {
        self.phase = Phase::Done;
        Outcome::Ready(self.enabled)
    }
}

impl Default for Hid {
    fn default() -> Self {
        Self::new()
    }
}

/// A boot mouse report (HID 1.11 Appendix B.2): buttons, X and Y, and the wheel where the device sends a fourth byte.
pub fn mouse(report: &[u8]) -> Option<(u8, i32, i32, i32)> {
    if report.len() < 3 {
        return None;
    }
    let wheel = report.get(3).map_or(0, |&w| w as i8 as i32);
    Some((report[0] & 7, report[1] as i8 as i32, report[2] as i8 as i32, wheel))
}

/// A boot keyboard report (Appendix B.1): modifiers, a reserved byte, six key usages. A shorter one is refused.
pub fn keyboard(report: &[u8]) -> Option<[u8; 8]> {
    report.get(..8)?.try_into().ok()
}
