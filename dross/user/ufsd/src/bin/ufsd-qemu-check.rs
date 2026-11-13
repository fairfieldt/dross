//! A cross-check against QEMU's `-device ufs`, an independent model of a controller and device: what ufsd can't show by
//! serving fsd. Selections that must be refused are refused, and a controller left running can be inherited. Expects the
//! logical units tests/qemu-test.sh makes. Only ever reads.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use dma_memory::DmaMemory;
use dross_rt::bootstrap::Bootstrap;
use dross_rt::pci::Pci;
use dross_rt::{Handle, println};
use ufsd::native::{Buffer, PCI_CLASS, Registers};
use ufsd::safety::{Disk, Selection};
use ufsd::ufs::{CONTROL_BYTES, NoPlatform, Ufs, WINDOW_BYTES};
use ufsd::{Error, Refusal, hci::Hci};
dross_rt::main!(main);

type Driver = Ufs<Registers, Buffer, Buffer>;

fn select(lun: u8, partition: &str, writable: bool) -> Selection {
    Selection { lun, partition: partition.into(), range: None, writable }
}

/// Opens it, expecting a refusal, and hands back a driver on the same running controller.
fn refused(ufs: Driver, selection: &Selection, expected: Refusal) -> Driver {
    match Disk::open(ufs, selection) {
        Ok(disk) => {
            println!("ufsd-qemu-check: FAIL: LUN {} {} opened", selection.lun, selection.partition);
            let (hci, control, window) = disk.into_parts();
            Ufs::inherit(hci, control, window).expect("inherit")
        }
        Err((ufs, error)) => {
            assert_eq!(error, Error::Refused(expected), "LUN {} {}", selection.lun, selection.partition);
            println!("ufsd-qemu-check: LUN {} {}: {error:?}", selection.lun, selection.partition);
            let (hci, control, window) = ufs.into_parts();
            Ufs::inherit(hci, control, window).expect("inherit")
        }
    }
}

fn first_blocks(disk: &mut Disk<Registers, Buffer, Buffer>, bytes: usize) -> Vec<u8> {
    let count = (bytes / disk.view().block_size as usize) as u32;
    disk.read(0, count).expect("read");
    let mut data = alloc::vec![0; bytes];
    disk.window().read(0, &mut data);
    data
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("bootstrap");
    let pci = Pci::with_timeout(b.handle("pci").expect("pci"), 10_000);
    let device = pci.find_class(PCI_CLASS).and_then(|bdf| pci.open(bdf)).expect("no controller");
    device.enable().expect("enable");
    let registers = device.map_bar(0).expect("registers");
    let mut space = device.dma_space().expect("DMA domain");
    let control = Buffer::new(&mut space, CONTROL_BYTES).expect("control");
    let window = Buffer::new(&mut space, WINDOW_BYTES).expect("window");

    let mut ufs = Ufs::bring_up(Hci::new(Registers::pci(registers)), control, window, &mut NoPlatform).expect("bring-up");
    let info = ufs.device_info().expect("device descriptor");
    println!("ufsd-qemu-check: UFS {:#x}, {} logical units", info.specification, info.logical_units);
    assert_eq!(info.logical_units, 4);
    for lun in 0..4 {
        let unit = ufs.unit_info(lun).expect("unit descriptor");
        println!("ufsd-qemu-check: LUN {lun}: {} blocks of {} bytes, boot {}", unit.blocks, unit.block_size, unit.boot_lun);
    }

    let (hci, control, window) = ufs.into_parts();
    let ufs = Ufs::inherit(hci, control, window).expect("inherit");
    println!("ufsd-qemu-check: inherited a running controller");

    let ufs = refused(ufs, &select(1, "xbl_a", false), Refusal::FirmwareOnLun("xbl_a".into()));
    let ufs = refused(ufs, &select(1, "userdata", true), Refusal::FirmwareOnLun("xbl_a".into()));
    let ufs = refused(ufs, &select(2, "tz_a", false), Refusal::FirmwareOnLun("abl_a".into()));
    let ufs = refused(ufs, &select(3, "userdata", true), Refusal::FirmwareOnLun("modemst1".into()));
    let ufs = refused(ufs, &select(0, "persist", false), Refusal::ForbiddenPartition("persist".into()));
    let ufs = refused(ufs, &select(0, "persist", true), Refusal::ForbiddenPartition("persist".into()));
    let ufs = refused(ufs, &select(0, "scratch", true), Refusal::NotWritable("scratch".into()));
    let ufs = refused(ufs, &select(0, "nothing", false), Refusal::NotInGpt("nothing".into()));
    let ufs = refused(ufs, &select(7, "userdata", false), Refusal::NoSuchLun);
    let ufs = refused(ufs, &Selection { range: Some((0, 1)), ..select(0, "userdata", false) }, Refusal::BadRange);

    let mut disk = match Disk::open(ufs, &select(0, "userdata", false)) {
        Ok(disk) => disk,
        Err((_, error)) => panic!("userdata: {error:?}"),
    };
    println!("ufsd-qemu-check: {:?}", disk.view());
    let before = first_blocks(&mut disk, 256 << 10);
    assert_eq!(disk.write(0, 1), Err(Error::ReadOnly));
    assert_eq!(disk.read(disk.view().blocks, 1), Err(Error::OutOfRange));

    // A superblock's magic, where a filesystem starts: whatever else, this is the right place on the logical unit.
    assert_eq!(before[1024 + 0x38..1024 + 0x3a], [0x53, 0xef], "ext4 magic");

    let (hci, control, window) = disk.into_parts();
    let ufs = Ufs::inherit(hci, control, window).expect("inherit");
    let mut disk = match Disk::open(ufs, &select(0, "userdata", false)) {
        Ok(disk) => disk,
        Err((_, error)) => panic!("userdata again: {error:?}"),
    };
    assert!(first_blocks(&mut disk, 256 << 10) == before, "same bytes after inheriting");
    disk.stop().expect("stop");
    println!("ufsd-qemu-check: ok");
    0
}
