// SPDX-License-Identifier: GPL-2.0-only
//! SDM845 UFS clock ownership preserving firmware's mux/dividers and PHY.
//! No PLL rate, branch disable, reset, or GDSC collapse is issued here.
use crate::{Block, Registers, Result, update, wait};

const GDSCR: u32 = 0x77004;
pub const ROOTS: [u32; 4] = [0x7701c, 0x77074, 0x7705c, 0x77090];
pub const BRANCHES: [u32; 7] = [
    0x77010, 0x7700c, 0x82024, 0x77054, 0x77058, 0x7708c, 0x8c000,
];

/// Caller has acknowledged CX/MX, XO, regulator and interconnect votes first.
/// On error the caller retains all prior votes and refuses controller access.
pub fn hold_ufs<R: Registers>(io: &mut R) -> Result<()> {
    // GPLL0 source vote; never reconfigure a shared PLL used by other blocks.
    update(io, Block::Gcc, 0x52000, 1, 1)?;
    wait(io, Block::Gcc, 0x52000, 1, 1, 1000)?;
    // Software controls collapse, while the hardware state machine sequences
    // the transition. Clear HW_CONTROL and SW_OVERRIDE as Linux gdsc_init does.
    update(io, Block::Gcc, GDSCR, 7, 0)?;
    wait(io, Block::Gcc, GDSCR + 4, 1 << 16, 1 << 16, 1500)?;
    let after = io
        .now_us()
        .checked_add(1)
        .ok_or(crate::Error::Unsupported)?;
    while io.now_us() < after {
        io.pause();
    }
    for offset in ROOTS {
        // Keep existing parent and divisor. ROOT_EN is the documented RCG2
        // force-enable operation; holding it avoids firmware parking the root.
        update(io, Block::Gcc, offset, 1 << 1, 1 << 1)?;
        wait(io, Block::Gcc, offset, 1 << 31, 0, 500)?;
    }
    for offset in BRANCHES {
        update(io, Block::Gcc, offset, 1, 1)?;
        wait(io, Block::Gcc, offset, 1, 1, 1000)?;
        let state = io.read(Block::Gcc, offset)?;
        // Linux skips halt polling when hardware clock gating is active.
        // Preserve that mode; branch ownership is still the retained bit0.
        if state & 2 == 0 {
            wait(io, Block::Gcc, offset, 1 << 31, 0, 200)?;
        }
    }
    Ok(())
}
