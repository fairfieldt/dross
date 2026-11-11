// SPDX-License-Identifier: GPL-2.0-only
//! TAS2764 read addresses: TI SLOS998A §§8.9.4/6/100/102. SN012776 is the
//! pinned J413 compatible, not an identity inferred from a generic reset ID.
use crate::i2c::{Controller, Fault, Register, Registers};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Transport(Fault),
    NonzeroPage(u8),
    NonzeroBook(u8),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Codec {
    pub address: u8,
    pub revision_and_pg: u8,
    pub power_control: u8,
}
impl Codec {
    pub const fn revision(self) -> u8 {
        self.revision_and_pg >> 4
    }
    pub const fn pg_id(self) -> u8 {
        self.revision_and_pg & 15
    }
    /// An observation of the mode bits, not a mute, safety or quiescence proof.
    pub const fn software_shutdown_observed(self) -> bool {
        self.power_control & 7 == 2
    }
}
pub fn codec<R: Registers>(bus: &mut Controller<R>, address: u8) -> Result<Codec, Error> {
    let mut read = |r| bus.read_register(address, r).map_err(Error::Transport);
    let page = read(Register::Page)?;
    if page != 0 {
        return Err(Error::NonzeroPage(page));
    }
    let book = read(Register::Book)?;
    if book != 0 {
        return Err(Error::NonzeroBook(book));
    }
    let revision_and_pg = read(Register::Revision)?;
    let power_control = read(Register::PowerControl)?;
    Ok(Codec {
        address,
        revision_and_pg,
        power_control,
    })
}
