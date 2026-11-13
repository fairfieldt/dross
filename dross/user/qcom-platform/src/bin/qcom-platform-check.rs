//! Read-only platform inventory: cold clocks and, only if physically qualified, inherited standard UFS registers.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, println};
use qcom_platform::{
    Block, Registers,
    native::{CommandDbMapping, NativeRegisters, command_db_pointer, inherited_ufs_snapshot},
};
dross_rt::main!(main);
fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("Qualcomm inventory bootstrap");
    let (base, size) = match command_db_pointer(&boot) {
        Ok(value) => value,
        Err(error) => {
            println!("qcom-platform-check: cmd-db pointer failed {error:?}");
            return 1;
        }
    };
    println!("qcom-platform-check: cmd-db base={base:08x} bytes={size:08x}");
    let registers = match NativeRegisters::map_read_only(&boot) {
        Ok(registers) => registers,
        Err(error) => {
            println!("qcom-platform-check: cold mappings failed {error:?}");
            return 1;
        }
    };
    let check = || -> qcom_platform::Result<()> {
        let version = registers.read(Block::Rsc, 0)?;
        let config = registers.read(Block::Rsc, 12)?;
        println!("RSC version={version:08x} config={config:08x}");
        for offset in [
            0x52000, 0x77004, 0x77008, 0x77010, 0x7700c, 0x82024, 0x77054, 0x77058, 0x7708c,
            0x8c000,
        ] {
            println!(
                "GCC {offset:05x}={:08x}",
                registers.read(Block::Gcc, offset)?
            );
        }
        for offset in qcom_platform::gcc::ROOTS {
            println!(
                "RCG {offset:05x} cmd={:08x} cfg={:08x}",
                registers.read(Block::Gcc, offset)?,
                registers.read(Block::Gcc, offset + 4)?
            );
        }
        let (enable, status, control) = match (version >> 16 & 255, version >> 8 & 255) {
            (1, 1) => (0x1c, 0x18, 0x14),
            _ => return Err(qcom_platform::Error::Unsupported),
        };
        for tcs in 0..2 {
            let base = 0xd00 + 672 * tcs;
            println!(
                "TCS{tcs} enable={:08x} status={:08x}",
                registers.read(Block::Rsc, base + enable)?,
                registers.read(Block::Rsc, base + status)?
            );
            println!(
                "TCS{tcs} control={:08x}",
                registers.read(Block::Rsc, base + control)?
            );
        }
        println!("RSC IRQ={:08x}", registers.read(Block::Rsc, 0xd04)?);
        if boot.handle("resource/qcom-ufs-regs").is_some() {
            match inherited_ufs_snapshot(&boot, &registers)? {
                Some(v) => {
                    println!("UFS inherited RO CAP={:08x} VER={:08x}", v[0], v[1]);
                    println!("UFS inherited RO HCE={:08x} HCS={:08x}", v[2], v[3]);
                    println!("UFS inherited RO TR run={:08x} doorbell={:08x}", v[4], v[5]);
                    println!("UFS inherited RO TM run={:08x} doorbell={:08x}", v[6], v[7]);
                    println!("UFS inherited RO IS={:08x}; no acknowledgements", v[8]);
                }
                None => println!("UFS inherited RO skipped: GCC power/branches not qualified"),
            }
        }
        if boot.handle("hardware/qcom-cmd-db").is_some() {
            let snapshot = CommandDbMapping::map(&boot)?;
            if snapshot.bytes().len() != size as usize {
                return Err(qcom_platform::Error::MalformedDb);
            }
            let raw = snapshot.bytes();
            let word = |at: usize| {
                raw.get(at..at + 4)
                    .map(|v| u32::from_le_bytes(v.try_into().unwrap()))
                    .unwrap_or(u32::MAX)
            };
            println!(
                "DB words {:08x} {:08x} {:08x} {:08x}",
                word(0),
                word(4),
                word(8),
                word(12)
            );
            for i in 0..8 {
                let h = 8 + i * 16;
                let a = word(h);
                let b = word(h + 4);
                if a == 0 && b == 0 {
                    break;
                }
                println!(
                    "DB slave{} {:08x} {:08x} {:08x} {:08x}",
                    i,
                    a,
                    b,
                    word(h + 8),
                    word(h + 12)
                );
                let offset = 144 + (a >> 16) as usize;
                let count = (b >> 16) as usize;
                for e in 0..count.min(128) {
                    let at = offset + e * 24;
                    let address = word(at + 16);
                    let aux = word(at + 20);
                    let end = 144usize
                        + (b & 0xffff) as usize
                        + (aux >> 16) as usize
                        + (aux & 0xffff) as usize;
                    if e == 0
                        || address == 0
                        || (address >> 16) & 7 != a & 0xffff
                        || end > raw.len()
                    {
                        println!(
                            "DB entry{} @{:04x} id={:08x}:{:08x} addr={:08x} aux={:08x}",
                            e,
                            at,
                            word(at + 4),
                            word(at),
                            address,
                            aux
                        );
                        if e != 0 {
                            break;
                        }
                    }
                }
            }
            let db = qcom_platform::cmd_db::Database::parse(raw)?;
            println!("DB structure valid");
            for name in ["MC0", "SH0", "SN0", "SN9", "ACV", "SN12", "SN3", "CN0"] {
                let resource = db.find(name)?;
                let a = resource.auxiliary;
                let first = a
                    .get(..4)
                    .map(|v| u32::from_le_bytes(v.try_into().unwrap()))
                    .unwrap_or(u32::MAX);
                let second = a
                    .get(4..8)
                    .map(|v| u32::from_le_bytes(v.try_into().unwrap()))
                    .unwrap_or(u32::MAX);
                println!(
                    "DB {} addr={:08x} aux{}={:08x}:{:08x}",
                    name,
                    resource.address,
                    a.len(),
                    first,
                    second
                );
            }
            let plan = qcom_platform::ufs::UfsPower::prepare(&db)?;
            println!(
                "cmd-db validated; {} power commands, {} BCM votes resolved",
                plan.planned_power().len(),
                plan.planned_buses().len()
            );
            println!(
                "ARC max corners MX={} CX={}",
                plan.planned_power()[0].data,
                plan.planned_power()[1].data
            );
        }
        Ok(())
    };
    match check() {
        Ok(()) => {
            println!("qcom-platform-check: read-only inventory complete");
            0
        }
        Err(error) => {
            println!("qcom-platform-check: inventory failed {error:?}");
            1
        }
    }
}
