use super::*;
use rpmh::{Command, Layout, Rsc};
use std::{cell::Cell, collections::BTreeMap, vec::Vec};
use ufs::{State, UfsPower};

pub(crate) fn database() -> Vec<u8> {
    let groups: [(u16, &[(&str, &[u8])]); 3] = [
        (
            3,
            &[
                ("mx.lvl", &[0, 0, 48, 0, 128, 0, 0, 1]),
                ("cx.lvl", &[0, 0, 48, 0, 128, 0, 0, 1]),
                ("xo.lvl", &[]),
            ],
        ),
        (
            4,
            &[
                ("smpa7", &[]),
                ("smpa3", &[]),
                ("bobb1", &[]),
                ("ldoa1", &[]),
                ("ldoa26", &[]),
                ("ldoa20", &[]),
                ("ldoa28", &[]),
                ("ldoa5", &[]),
                ("ldoa7", &[]),
                ("ldoa17", &[]),
                ("ldoa25", &[]),
                ("rfclka2", &[]),
                ("ldoa12", &[]),
                ("ldoa24", &[]),
            ],
        ),
        (
            5,
            &[
                ("MC0", &[1, 0, 0, 0, 1, 0, 0, 0]),
                ("SH0", &[1, 0, 0, 0, 1, 0, 1, 0]),
                ("SN0", &[1, 0, 0, 0, 1, 0, 2, 0]),
                ("SN9", &[1, 0, 0, 0, 1, 0, 2, 0]),
                ("ACV", &[0x40, 0x42, 0x0f, 0, 0, 0, 11, 0]),
                ("SN12", &[1, 0, 0, 0, 1, 0, 2, 0]),
                ("SN3", &[1, 0, 0, 0, 1, 0, 2, 0]),
                ("CN0", &[1, 0, 0, 0, 1, 0, 2, 0]),
                ("QUP0", &[1, 0, 0, 0, 1, 0, 4, 0]),
                ("SN11", &[1, 0, 0, 0, 1, 0, 2, 0]),
                // The IPA's imem path (MASTER_IPA to SLAVE_IMEM) is SN1's only member on this SoC.
                ("SN1", &[1, 0, 0, 0, 1, 0, 2, 0]),
                // RPMH_IPA_CLK: clk-rpmh.c DEFINE_CLK_RPMH_BCM(ipa, "IP0"), a BCM resource as the phone reports it.
                ("IP0", &[1, 0, 0, 0, 1, 0, 7, 0]),
            ],
        ),
    ];
    let mut b = std::vec![0;1024];
    b[..4].copy_from_slice(&1u32.to_le_bytes());
    b[4..8].copy_from_slice(&[0xdb, 0x30, 3, 12]);
    let mut at = 144;
    for (group, (kind, resources)) in groups.into_iter().enumerate() {
        let header = 8 + group * 16;
        b[header..header + 2].copy_from_slice(&kind.to_le_bytes());
        b[header + 2..header + 4].copy_from_slice(&((at - 144) as u16).to_le_bytes());
        let aux = at + resources.len() * 24;
        b[header + 4..header + 6].copy_from_slice(&((aux - 144) as u16).to_le_bytes());
        b[header + 6..header + 8].copy_from_slice(&(resources.len() as u16).to_le_bytes());
        let mut auxiliary = aux;
        for (index, (name, data)) in resources.iter().enumerate() {
            let p = at + index * 24;
            b[p..p + name.len()].copy_from_slice(name.as_bytes());
            let address = (kind as u32) << 16 | (index as u32 + 1) * 16;
            b[p + 16..p + 20].copy_from_slice(&address.to_le_bytes());
            b[p + 20..p + 22].copy_from_slice(&(data.len() as u16).to_le_bytes());
            b[p + 22..p + 24].copy_from_slice(&((auxiliary - aux) as u16).to_le_bytes());
            b[auxiliary..auxiliary + data.len()].copy_from_slice(data);
            auxiliary += data.len();
        }
        at = auxiliary;
    }
    b
}

pub(crate) struct Bus {
    pub(crate) registers: BTreeMap<(u8, u32), u32>,
    pub(crate) writes: Vec<(Block, u32, u32)>,
    time: Cell<u64>,
    pub(crate) fail: usize,
}
impl Bus {
    pub(crate) fn new() -> Self {
        let mut registers = BTreeMap::new();
        registers.insert((1, 0), 0x00010100);
        registers.insert((1, 12), 0x80008104);
        registers.insert((0, 0x77004), 0xa5a50007);
        registers.insert((1, 0xd18), 1);
        registers.insert((1, 0xd18 + 672), 1);
        for offset in gcc::ROOTS {
            registers.insert((0, offset + 4), 0x12345678);
        }
        Self {
            registers,
            writes: Vec::new(),
            time: Cell::new(0),
            fail: usize::MAX,
        }
    }
}
impl Registers for Bus {
    fn read(&self, b: Block, o: u32) -> Result<u32> {
        Ok(*self.registers.get(&(b as u8, o)).unwrap_or(&0))
    }
    fn write(&mut self, b: Block, o: u32, v: u32) -> Result<()> {
        if self.writes.len() == self.fail {
            return Err(Error::Mapping);
        }
        self.writes.push((b, o, v));
        // An RCG's update bit clears once the new configuration has taken (usb.rs).
        let v = if b == Block::Gcc && (o == usb::MASTER_RCG || o == usb::MOCK_UTMI_RCG) { v & !1 } else { v };
        self.registers.insert((b as u8, o), v);
        if b == Block::Rsc && o == 0xd08 {
            self.registers.insert((1, 0xd04), 0);
        }
        if b == Block::Rsc && o == 0xd14 && v & (1 << 24) != 0 {
            self.registers.insert((1, 0xd04), 1);
            for index in 0..16 {
                self.registers
                    .insert((1, 0xd3c + 20 * index), 1 << 8 | 1 << 16);
            }
        }
        if b == Block::Gcc && o == 0x77004 && v & 7 == 0 {
            self.registers.insert((0, 0x77008), 1 << 16);
        }
        Ok(())
    }
    fn now_us(&self) -> u64 {
        self.time.get()
    }
    fn pause(&mut self) {
        self.time.set(self.time.get() + 100);
    }
}
pub(crate) fn layout() -> Layout {
    Layout {
        driver: 2,
        tcs_offset: 0xd00,
        active_first: 0,
        active_count: 2,
        total_count: 8,
    }
}

#[test]
fn power_plan_uses_db_addresses_corners_and_one_commit_per_vcd() {
    let bytes = database();
    let db = cmd_db::Database::parse(&bytes).unwrap();
    let plan = UfsPower::prepare(&db).unwrap();
    assert_eq!(
        plan.planned_power()[0],
        Command {
            address: db.find("mx.lvl").unwrap().address,
            data: 3
        }
    );
    assert_eq!(plan.planned_power()[1].data, 3);
    assert_eq!(plan.planned_power()[3].data, 1028);
    assert_eq!(plan.planned_power()[6].data, 1352);
    assert_eq!(plan.planned_power()[9].data, 3600);
    assert_eq!(plan.planned_power()[12].data, 880);
    assert_eq!(plan.planned_power()[15].data, 1200);
    assert_eq!(plan.planned_power()[18].data, 2960);
    assert_eq!(
        plan.planned_buses()
            .iter()
            .filter(|command| command.data & (1 << 30) != 0)
            .count(),
        4
    );
    for command in plan.planned_buses() {
        let acv = db.find("ACV").unwrap().address;
        assert_eq!(
            command.data & !(1 << 30),
            if command.address == acv {
                0x2000_0008
            } else {
                0x2fff_ffff
            }
        );
    }
    let mut bus = Bus::new();
    let mut rsc = Rsc::claim(&bus, layout()).unwrap();
    let mut owner = plan;
    owner.hold(&mut bus, &mut rsc).unwrap();
    assert!(owner.owned());
    assert_eq!(rsc.completed(), 22);
    for offset in gcc::ROOTS {
        assert_eq!(bus.read(Block::Gcc, offset + 4), Ok(0x12345678));
    }
    assert_eq!(bus.read(Block::Gcc, 0x77004), Ok(0xa5a50000));
    assert!(
        bus.writes
            .iter()
            .filter(|&&(block, _, _)| block == Block::Gcc)
            .all(|&(_, offset, _)| offset == 0x52000
                || offset == 0x77004
                || gcc::ROOTS.contains(&offset)
                || gcc::BRANCHES.contains(&offset))
    );
    let writes = bus.writes.len();
    owner.hold(&mut bus, &mut rsc).unwrap();
    assert_eq!(writes, bus.writes.len());
}

#[test]
fn every_partial_mutation_failure_retains_uncertainty_and_permits_no_retry() {
    let bytes = database();
    let db = cmd_db::Database::parse(&bytes).unwrap();
    let mut complete = Bus::new();
    let mut rsc = Rsc::claim(&complete, layout()).unwrap();
    UfsPower::prepare(&db)
        .unwrap()
        .hold(&mut complete, &mut rsc)
        .unwrap();
    for fail in 0..complete.writes.len() {
        let mut bus = Bus::new();
        bus.fail = fail;
        let mut rsc = Rsc::claim(&bus, layout()).unwrap();
        let mut owner = UfsPower::prepare(&db).unwrap();
        assert!(owner.hold(&mut bus, &mut rsc).is_err());
        assert_eq!(owner.state(), State::Uncertain);
        assert!(!owner.owned());
        let count = bus.writes.len();
        assert_eq!(owner.hold(&mut bus, &mut rsc), Err(Error::Poisoned));
        assert_eq!(bus.writes.len(), count);
    }
}
