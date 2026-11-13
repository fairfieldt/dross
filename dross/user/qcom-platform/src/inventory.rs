// SPDX-License-Identifier: GPL-2.0-only
//! Non-mutating inherited UFS observation. A successful read gate is not a power lease.
use crate::{Block, Registers, Result};

/// Read the controller only when CFG_GDSCR reports power-up complete and both
/// standard register/AXI branches are enabled and not halted. The closure (including
/// creation of its MMIO mapping) is never invoked on an unqualified state.
pub fn if_inherited_ufs_readable<R: Registers, T>(
    io: &R,
    read: impl FnOnce() -> Result<T>,
) -> Result<Option<T>> {
    let cfg = io.read(Block::Gcc, 0x77008)?;
    let ahb = io.read(Block::Gcc, 0x77010)?;
    let axi = io.read(Block::Gcc, 0x7700c)?;
    let branch_on = |value: u32| value & ((1 << 31) | 1) == 1;
    if cfg & (1 << 16) == 0 || !branch_on(ahb) || !branch_on(axi) {
        return Ok(None);
    }
    read().map(Some)
}

/// Standard UFSHCI read-only snapshot offsets. IS is W1C on write; reads do not acknowledge it.
/// No error-history, UIC command, clear register, descriptor pointer or vendor/ICE window is read.
pub const UFS_REGISTERS: [u32; 9] = [0x00, 0x08, 0x34, 0x30, 0x60, 0x58, 0x80, 0x78, 0x20];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Block, Error};
    use core::cell::Cell;
    struct Cold {
        cfg: u32,
        ahb: u32,
        axi: u32,
    }
    impl Registers for Cold {
        fn read(&self, b: Block, o: u32) -> Result<u32> {
            assert_eq!(b, Block::Gcc);
            Ok(match o {
                0x77008 => self.cfg,
                0x77010 => self.ahb,
                0x7700c => self.axi,
                _ => panic!("unexpected cold read"),
            })
        }
        fn write(&mut self, _: Block, _: u32, _: u32) -> Result<()> {
            panic!("inventory may not write")
        }
        fn now_us(&self) -> u64 {
            0
        }
        fn pause(&mut self) {
            panic!("inventory may not wait")
        }
    }
    #[test]
    fn cold_or_halted_state_never_maps_or_reads_ufs() {
        for (cfg, ahb, axi) in [
            (0, 1, 1),
            (1 << 16, 0, 1),
            (1 << 16, 1, 0),
            (1 << 16, 0x80000001, 1),
            (1 << 16, 1, 0x80000001),
        ] {
            let invoked = Cell::new(false);
            assert_eq!(
                if_inherited_ufs_readable(&Cold { cfg, ahb, axi }, || {
                    invoked.set(true);
                    Ok(())
                }),
                Ok(None)
            );
            assert!(!invoked.get());
        }
    }
    #[test]
    fn observed_live_gcc_state_allows_read_closure_only() {
        let io = Cold {
            cfg: 0x74400,
            ahb: 1,
            axi: 0x4221,
        };
        assert_eq!(
            if_inherited_ufs_readable(&io, || Ok(0x1234)),
            Ok(Some(0x1234))
        );
        assert_eq!(
            if_inherited_ufs_readable::<_, ()>(&io, || Err(Error::Mapping)),
            Err(Error::Mapping)
        );
    }
}
