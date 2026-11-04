//! A mouse's report format, read from its HID report descriptor, since the boot format has no wheel.
//! The descriptor comes from the device, so nothing here trusts it: a format it can't describe is
//! `None`, and the driver stays with the boot format.
use alloc::vec::Vec;

const USAGE_PAGE_DESKTOP: u32 = 1;
const USAGE_PAGE_BUTTON: u32 = 9;
const USAGE_X: u32 = 0x30;
const USAGE_Y: u32 = 0x31;
const USAGE_WHEEL: u32 = 0x38;
/// More than this in one descriptor isn't a mouse.
const MAX_LOCAL_USAGES: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Field {
    /// From the start of the report, after any report ID.
    offset: u32,
    size: u32,
    signed: bool,
}
impl Field {
    fn read(self, data: &[u8]) -> Option<i32> {
        if self.size == 0 || self.size > 32 {
            return None;
        }
        let mut value = 0u64;
        for bit in 0..self.size {
            let at = self.offset + bit;
            let byte = *data.get(at as usize / 8)? as u64;
            value |= ((byte >> (at % 8)) & 1) << bit;
        }
        if self.signed && self.size < 64 && value >> (self.size - 1) & 1 != 0 {
            value |= u64::MAX << self.size;
        }
        Some(value as i32)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MouseReport {
    /// Bit 0 is the main button.
    pub buttons: u8,
    pub dx: i32,
    pub dy: i32,
    /// Positive turns away from the user.
    pub wheel: i32,
}

/// Where a mouse's report keeps what matters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MouseFormat {
    report_id: Option<u8>,
    buttons: Vec<Field>,
    x: Field,
    y: Field,
    wheel: Option<Field>,
}

impl MouseFormat {
    /// Whether it says where a wheel is.
    pub fn has_wheel(&self) -> bool {
        self.wheel.is_some()
    }
    /// One report from the device. `None` for another report, or one too short.
    pub fn read(&self, report: &[u8]) -> Option<MouseReport> {
        let data = match self.report_id {
            Some(id) => {
                if *report.first()? != id {
                    return None;
                }
                &report[1..]
            }
            None => report,
        };
        let mut buttons = 0;
        for (index, field) in self.buttons.iter().enumerate().take(8) {
            if field.read(data)? != 0 {
                buttons |= 1 << index;
            }
        }
        Some(MouseReport {
            buttons,
            dx: self.x.read(data)?,
            dy: self.y.read(data)?,
            wheel: match self.wheel {
                Some(field) => field.read(data)?,
                None => 0,
            },
        })
    }
}

#[derive(Clone, Copy, Default)]
struct Globals {
    page: u32,
    minimum: i32,
    size: u32,
    count: u32,
    id: Option<u8>,
}

/// One input item's use.
fn usage_of(usages: &[u32], range: Option<(u32, u32)>, index: u32) -> Option<u32> {
    if let Some(usage) = usages.get(index as usize) {
        return Some(*usage);
    }
    if let Some((first, last)) = range {
        let usage = first.checked_add(index)?;
        return (usage <= last).then_some(usage);
    }
    usages.last().copied()
}

/// Reads the format of a relative mouse. `None` if there's no such thing here.
pub fn parse_mouse(descriptor: &[u8]) -> Option<MouseFormat> {
    let mut globals = Globals::default();
    let mut usages: Vec<u32> = Vec::new();
    let mut range: (Option<u32>, Option<u32>) = (None, None);
    // Bits used so far by each report ID.
    let mut positions: Vec<(Option<u8>, u32)> = Vec::new();
    let (mut x, mut y, mut wheel) = (None, None, None);
    let mut buttons: Vec<(Option<u8>, u32, Field)> = Vec::new();
    let mut at = 0;
    while at < descriptor.len() {
        let prefix = descriptor[at];
        at += 1;
        if prefix == 0xfe {
            // A long item, which no mouse needs. Its second byte is its size.
            let size = *descriptor.get(at)? as usize;
            at = at.checked_add(size + 2)?;
            continue;
        }
        let size = [0, 1, 2, 4][(prefix & 3) as usize];
        let bytes = descriptor.get(at..at.checked_add(size)?)?;
        at += size;
        let mut value = 0u32;
        for (index, byte) in bytes.iter().enumerate() {
            value |= (*byte as u32) << (index * 8);
        }
        let signed = match size {
            1 => value as u8 as i8 as i32,
            2 => value as u16 as i16 as i32,
            _ => value as i32,
        };
        match (prefix >> 2) & 3 {
            // Global items.
            1 => match prefix >> 4 {
                0 => globals.page = value,
                1 => globals.minimum = signed,
                7 => globals.size = value,
                8 => globals.id = Some(u8::try_from(value).ok()?),
                9 => globals.count = value,
                // Saved states aren't used by mice, and getting them wrong misreads everything.
                10 | 11 => return None,
                _ => {}
            },
            // Local items.
            2 => match prefix >> 4 {
                0 if usages.len() < MAX_LOCAL_USAGES => usages.push(value),
                1 => range.0 = Some(value),
                2 => range.1 = Some(value),
                _ => {}
            },
            // Main items.
            0 => {
                if prefix >> 4 == 8 {
                    let total = globals.size.checked_mul(globals.count)?;
                    let position = match positions.iter_mut().find(|p| p.0 == globals.id) {
                        Some(position) => position,
                        None => {
                            positions.push((globals.id, 0));
                            positions.last_mut()?
                        }
                    };
                    let start = position.1;
                    position.1 = start.checked_add(total)?;
                    let (constant, variable, relative) =
                        (value & 1 != 0, value & 2 != 0, value & 4 != 0);
                    if !constant && variable {
                        let span = range.0.zip(range.1);
                        for index in 0..globals.count.min(64) {
                            let field = Field {
                                offset: start + index * globals.size,
                                size: globals.size,
                                signed: globals.minimum < 0,
                            };
                            let Some(usage) = usage_of(&usages, span, index) else {
                                break;
                            };
                            match (globals.page, usage) {
                                (USAGE_PAGE_BUTTON, 1..=8) => {
                                    buttons.push((globals.id, usage, field));
                                }
                                (USAGE_PAGE_DESKTOP, USAGE_X) if relative && x.is_none() => {
                                    x = Some((globals.id, field));
                                }
                                (USAGE_PAGE_DESKTOP, USAGE_Y) if relative && y.is_none() => {
                                    y = Some((globals.id, field));
                                }
                                (USAGE_PAGE_DESKTOP, USAGE_WHEEL)
                                    if relative && wheel.is_none() =>
                                {
                                    wheel = Some((globals.id, field));
                                }
                                _ => {}
                            }
                        }
                    }
                }
                usages.clear();
                range = (None, None);
            }
            _ => {}
        }
    }
    let (id, x) = x?;
    let (id_y, y) = y?;
    if id != id_y {
        return None;
    }
    buttons.retain(|button| button.0 == id);
    buttons.sort_by_key(|button| button.1);
    Some(MouseFormat {
        report_id: id,
        buttons: buttons.into_iter().map(|button| button.2).collect(),
        x,
        y,
        wheel: wheel.filter(|wheel| wheel.0 == id).map(|wheel| wheel.1),
    })
}
