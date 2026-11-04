// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2018-2019 Realtek Corporation
// Copyright(c) 2026 Tom Fairfield
//! RTL8822C PCIe power sequence, translated from rtw88/mac.c and rtw8822c.c.
use crate::{Error, Io, Result, poll8};

#[derive(Clone, Copy)]
enum Command {
    Write(u16, u8, u8),
    Poll(u16, u8, u8),
}
use Command::{Poll as P, Write as W};
// USB/SDIO entries are omitted. Every retained entry applies to all silicon cuts.
const ENABLE: &[Command] = &[
    W(0x002e, 4, 4),
    W(0x002d, 1, 0),
    W(0x007f, 0x80, 0),
    W(0x0005, 0x98, 0),
    W(0x0005, 0x1c, 0),
    W(0x0075, 1, 1),
    P(0x0006, 2, 2),
    W(0x0075, 1, 0),
    W(0x002e, 8, 0),
    W(0x0006, 1, 1),
    W(0x0005, 0x18, 0),
    W(0x1018, 4, 4),
    W(0x0005, 1, 1),
    P(0x0005, 1, 0),
    W(0x0074, 0x20, 0x20),
    W(0x0071, 0x10, 0),
    W(0x0062, 0xe0, 0xe0),
    W(0x0061, 0xe0, 0),
    W(0x001f, 0xc0, 0x80),
    W(0x00ef, 0xc0, 0x80),
    W(0x1045, 0x10, 0x10),
    W(0x0010, 4, 4),
    W(0x1064, 2, 2),
];
const DISABLE: &[Command] = &[
    W(0x0093, 8, 0),
    W(0x001f, 0xff, 0),
    W(0x00ef, 0xff, 0),
    W(0x1045, 0x10, 0),
    W(0x0049, 2, 0),
    W(0x0006, 1, 1),
    W(0x0002, 2, 0),
    W(0x0005, 2, 2),
    P(0x0005, 2, 0),
    W(0x0067, 0x20, 0),
    W(0x0081, 0xc0, 0),
    W(0x0090, 2, 0),
    W(0x0092, 0xff, 0x20),
    W(0x0093, 0xff, 4),
    W(0x0005, 4, 4),
];
fn sequence(io: &mut impl Io, commands: &[Command], deadline: u64) -> Result<()> {
    for command in commands {
        if io.now_us() >= deadline {
            return Err(Error::Deadline);
        }
        match *command {
            W(r, m, v) => io.update8(r, m, v),
            P(r, m, v) => {
                if poll8(io, r, m, v, 1_000_000, deadline).is_err() {
                    // Linux retries a stuck PCIe power transition after toggling PFM_WOWL.
                    let value = io.read8(4);
                    io.write8(4, value | 8);
                    io.write8(4, value & !8);
                    poll8(io, r, m, v, 1_000_000, deadline)?;
                }
            }
        }
    }
    Ok(())
}

fn pre_system_config(io: &mut impl Io) {
    io.write8(0x001c, 0);
    io.update32(0x0074, 1 << 8, 1 << 8);
    io.update32(0x0064, (1 << 29) | (1 << 28), (1 << 29) | (1 << 28));
    io.update32(0x004c, (1 << 26) | (1 << 25), 0);
    io.update32(0x0040, 4, 4);
    io.update8(0x0002, 3, 0);
    io.update8(0x001f, 7, 0);
    io.update32(0x00ec, 7 << 24, 0);
}

/// Turns on MAC clocks, holding BB/RF in reset. The caller must keep PCI bus
/// mastering disabled unless it has installed its own valid DMA rings.
pub fn on(io: &mut impl Io, deadline: u64) -> Result<()> {
    if io.read32(0xf0) == u32::MAX {
        return Err(Error::DeviceGone);
    }
    pre_system_config(io);
    if io.read8(0x0100) != 0xea {
        off(io, deadline)?;
        pre_system_config(io);
    }
    sequence(io, ENABLE, deadline)?;
    // rtw_mac_init_system_cfg(): DDMA and CPU platform reset; no radio enable.
    io.update32(0x1080, (1 << 16) | (1 << 8), (1 << 16) | (1 << 8));
    io.update8(0x0003, 0xd8, 0xd8);
    io.update8(0x1103, 0x0f, 0x0c);
    if io.read32(0x0080) & (1 << 20) != 0 {
        io.update32(0x0080, 1 << 20, 0);
        io.update32(0x0040, 1 << 19, 0);
    }
    Ok(())
}

pub fn off(io: &mut impl Io, deadline: u64) -> Result<()> {
    // RPWM handshake if the 3081 firmware was still running.
    if io.read16(0x0080) == 0xc078 {
        let rpwm = io.read8(0x03d9);
        io.write8(0x03d9, (rpwm ^ 0x80) & 0x80);
    }
    sequence(io, DISABLE, deadline)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_io::Mock;
    #[test]
    fn power_transition_keeps_radio_reset_and_never_starts_dma() {
        let mut io = Mock { power: true, ..Default::default() };
        io.registers.insert(0x100, 0xea);
        on(&mut io, 1_000_000).unwrap();
        assert_eq!(io.read8(2) & 3, 0);
        assert_eq!(io.read8(0x1f) & 7, 0);
        assert_eq!(io.read32(0xec) & (7 << 24), 0);
        assert!(!io.writes.iter().any(|&(r, _, _)| r == 0x100));
        off(&mut io, 2_000_000).unwrap();
    }
    #[test]
    fn stuck_poll_exits_at_total_deadline() {
        let mut io = Mock { stuck: true, ..Default::default() };
        io.registers.insert(0x100, 0xea);
        assert!(on(&mut io, 100_000).is_err());
        assert!(io.now_us() <= 100_100);
    }
}
