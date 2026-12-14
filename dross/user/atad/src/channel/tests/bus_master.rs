//! The channel with a bus-master engine: which disks go by DMA and in which mode, the proof against programmed I/O
//! before any request goes by it, how transfers are cut and moved, and how a DMA command that fails, never ends or
//! moves the wrong bytes hands the run to programmed I/O.
use super::*;

/// QEMU's PIIX3 as the firmware left it: commands of 256 sectors, EXT ones too.
fn as_left() -> Engine {
    engine(Modes::AsLeft, true, task::MOST)
}

/// The C1MSX's ALi M5229 at revision C4: modes the driver sets, up to Ultra DMA 5 (2 on a 40-wire cable), 255
/// sectors a command, EXT commands in programmed I/O.
fn ali(most: u8) -> Engine {
    engine(Modes::Set(most), false, 255)
}

fn with_engine(devices: [Option<Device>; 2], engine: Engine) -> Channel<Fake> {
    with_plan(devices, engine, Reach::All, 1)
}

/// A channel started with what it moves by DMA and the sectors its proof reads.
fn with_plan(devices: [Option<Device>; 2], engine: Engine, reach: Reach, proof_sectors: u64) -> Channel<Fake> {
    let mut hw = fake(devices);
    hw.engine = Some(engine);
    let mut channel = Channel::new(hw);
    (channel.reach, channel.proof_sectors) = (reach, proof_sectors);
    channel.start();
    channel
}

/// A channel started as `with_engine` starts it, with a write proof of `sectors`.
fn with_write_proof(devices: [Option<Device>; 2], engine: Engine, sectors: u64) -> Channel<Fake> {
    let mut hw = fake(devices);
    hw.engine = Some(engine);
    let mut channel = Channel::new(hw);
    channel.write_proof_sectors = sectors;
    channel.start();
    channel
}

/// The log's two lines of a proof that passed, for `mode` and `sectors`.
fn proven(log: &[String], mode: u8, sectors: &str) {
    assert_eq!(log[0], format!("master: Ultra DMA {mode} next: {sectors} from sector 0 by DMA, checked against programmed I/O"));
    let passed = format!("master: Ultra DMA {mode} proven: {sectors} by DMA match programmed I/O byte for byte; DMA ");
    assert!(log[1].starts_with(&passed), "{}", log[1]);
}

fn timings(channel: &Channel<Fake>) -> &[(usize, Option<u8>)] {
    &channel.hw.engine.as_ref().unwrap().timings
}

#[test]
fn a_disk_on_a_controller_as_the_firmware_left_it_goes_by_dma_in_the_mode_it_is_set_to() {
    let mut channel = with_engine([Some(disk(modern(1 << 20))), Some(cdrom())], as_left());
    assert_eq!(drive(&channel, 0).udma, Some(5));
    proven(&channel.hw.log, 5, "1 sector");
    assert_eq!(channel.hw.log.len(), 2);
    assert_eq!(channel.hw.given(1)[channel.hw.commands.len() - 3..], [(0, READ_MULTIPLE), (0, READ_DMA)], "sector 0 both ways, last");
    assert!(matches!(channel.position(1), Position::Refused(Refusal::Atapi(_))));
    assert!(channel.position(0).to_string().ends_with("write cache on, Ultra DMA 5"), "{}", channel.position(0));
    assert!(channel.hw.commands.iter().all(|&(_, command, ..)| command != SET_FEATURES), "the disk's mode is kept");
    assert!(timings(&channel).is_empty(), "and the controller's");
    let (before, interrupts) = (channel.hw.commands.len(), channel.counts.interrupts);
    let mut read = vec![0u8; 600 * SECTOR];
    assert_eq!(channel.read(0, 100, &mut read), Ok(()));
    assert_eq!(read, expected(100, 600));
    let data = expected(9, 300);
    assert_eq!(channel.write(0, 2000, &data), Ok(()));
    assert_eq!(channel.read(0, 2000, &mut read[..300 * SECTOR]), Ok(()));
    assert_eq!(read[..300 * SECTOR], data[..]);
    let given: Vec<_> = channel.hw.commands[before..].iter().map(|&(_, command, lba, count)| (command, lba, count)).collect();
    assert_eq!(given, [
        (READ_DMA, 100, 256),
        (READ_DMA, 356, 256),
        (READ_DMA, 612, 88),
        (WRITE_DMA, 2000, 256),
        (WRITE_DMA, 2256, 44),
        (READ_DMA, 2000, 256),
        (READ_DMA, 2256, 44),
    ]);
    assert_eq!((channel.counts.dma, channel.counts.interrupts - interrupts, channel.counts.unsignalled), (8, 7, 0), "the proof's too");
    assert_eq!(channel.hw.log.len(), 2, "{:?}", channel.hw.log);
    ended_well(&channel);
}

#[test]
fn our_disk_on_the_ali_is_set_to_the_fastest_mode_its_cable_carries_controller_first() {
    for (most, mode) in [(5, 5), (2, 2)] {
        let mut channel = with_engine([Some(disk(mk8026gax())), None], ali(most));
        assert_eq!(drive(&channel, 0).udma, Some(mode));
        let setup = [(0, IDENTIFY_DEVICE), (0, SET_MULTIPLE_MODE), (0, IDENTIFY_DEVICE), (0, SET_FEATURES), (0, IDENTIFY_DEVICE)];
        assert_eq!(channel.hw.given(0), [&setup[..], &[(0, READ_MULTIPLE), (0, READ_DMA)]].concat(), "then the proof");
        proven(&channel.hw.log, mode, "1 sector");
        assert_eq!(channel.hw.commands[3].3, 0x40 | mode as usize, "Ultra DMA in SET FEATURES' count");
        assert_eq!(timings(&channel), [(0, Some(mode))]);
        assert_eq!(channel.hw.device(0).udma, Some(mode));
        // 255 sectors to a command, all 28-bit on a disk without 48-bit addresses, to its last sector.
        let before = channel.hw.commands.len();
        let mut read = vec![0u8; 600 * SECTOR];
        assert_eq!(channel.read(0, MK8026GAX_SECTORS - 600, &mut read), Ok(()));
        assert_eq!(read, expected(MK8026GAX_SECTORS - 600, 600));
        let last = MK8026GAX_SECTORS - 1;
        assert_eq!(channel.write(0, last, &expected(3, 1)), Ok(()));
        let given: Vec<_> = channel.hw.commands[before..].iter().map(|&(_, command, lba, count)| (command, lba, count)).collect();
        let first = MK8026GAX_SECTORS - 600;
        assert_eq!(given, [(READ_DMA, first, 255), (READ_DMA, first + 255, 255), (READ_DMA, first + 510, 90), (WRITE_DMA, last, 1)]);
        assert_eq!(channel.hw.device(0).sector(last)[..], expected(3, 1)[..]);
        ended_well(&channel);
    }
}

#[test]
fn ext_transfers_go_by_dma_only_where_the_controller_carries_them() {
    // 255 or 256 sectors below sector 2^28, then the rest past it.
    let start = 0x0fff_fef0;
    for (engine, last) in [(ali(5), READ_MULTIPLE_EXT), (as_left(), READ_DMA_EXT)] {
        let mut channel = with_engine([Some(disk(modern(300_000_000))), None], engine);
        let before = channel.hw.commands.len();
        let mut read = vec![0u8; 400 * SECTOR];
        assert_eq!(channel.read(0, start, &mut read), Ok(()));
        assert_eq!(read, expected(start, 400));
        let given: Vec<_> = channel.hw.given(before).into_iter().map(|(_, command)| command).collect();
        assert_eq!(given, [READ_DMA, last], "below sector 2^28 by DMA either way");
        ended_well(&channel);
    }
}

#[test]
fn a_dma_command_that_never_ends_hands_the_rest_of_the_run_to_programmed_io() {
    for engine in [ali(5), as_left()] {
        let set = engine.modes != Modes::AsLeft;
        let device = disk(if set { mk8026gax() } else { modern(1 << 20) });
        let mut channel = with_engine([Some(device), None], engine);
        channel.hw.device(0).hangs.push((READ_DMA, 1));
        channel.hw.log.clear();
        let (before, clock) = (channel.hw.commands.len(), channel.hw.clock.get());
        let mut read = vec![0u8; 300 * SECTOR];
        assert_eq!(channel.read(0, 1000, &mut read), Ok(()));
        assert_eq!(read, expected(1000, 300));
        assert!(channel.hw.clock.get() - clock >= IO_NS, "the command had its whole time");
        let count = if set { 255 } else { 256 };
        assert_eq!(channel.hw.log[0], format!("master: READ DMA of {count} sectors at 1000: not ended in time, status 0xd0 (BSY DRDY DSC); attempt 1, sending it again"));
        assert!(channel.hw.log[1].starts_with("DMA ends for this run (bus master status 0x0"), "{}", channel.hw.log[1]);
        assert!(channel.hw.log[1].ends_with("the channel is reset, and its disks are driven in programmed I/O from now on"));
        // The reset, the disk set up again, the command sent again in programmed I/O and the rest of the request after it.
        let given: Vec<_> = channel.hw.given(before).into_iter().map(|(_, command)| command).collect();
        assert_eq!(given, [READ_DMA, SET_MULTIPLE_MODE, IDENTIFY_DEVICE, READ_MULTIPLE, READ_MULTIPLE]);
        assert_eq!((channel.counts.resets, channel.counts.retries, channel.counts.dma), (1, 1, 1), "the proof's alone");
        assert_eq!(drive(&channel, 0).udma, None);
        assert_eq!(timings(&channel), if set { &[(0, Some(5)), (0, None)][..] } else { &[] });
        // And so it stays.
        let before = channel.hw.commands.len();
        assert_eq!(channel.write(0, 0, &expected(5, 300)), Ok(()));
        assert_eq!(channel.hw.given(before), [(0, WRITE_MULTIPLE), (0, WRITE_MULTIPLE)]);
        assert_eq!(channel.stop([true, false]), Stopped { flushed: true, parked: true, quiet: true });
        ended_well(&channel);
    }
}

#[test]
fn a_failed_bus_transfer_or_a_bad_sector_by_dma_ends_dma_too() {
    let mut channel = with_engine([Some(disk(modern(1 << 20))), None], as_left());
    channel.hw.engine.as_mut().unwrap().fails = 1;
    channel.hw.log.clear();
    assert_eq!(channel.write(0, 64, &expected(1, 16)), Ok(()));
    assert_eq!(channel.hw.device(0).sector(79)[..], expected(16, 1)[..]);
    assert_eq!(channel.hw.log[0], "master: WRITE DMA of 16 sectors at 64: the bus-master engine failed a transfer, its status 0x03; attempt 1, sending it again");
    assert_eq!(channel.hw.commands.last().unwrap().1, WRITE_MULTIPLE);
    ended_well(&channel);
    // A sector the disk can't read the first time: the error is in the log with the address, and the read is done
    // again in programmed I/O.
    let mut device = disk(modern(1 << 20));
    device.bad.push((70, 0x40, 1));
    let mut channel = with_engine([Some(device), None], as_left());
    channel.hw.log.clear();
    let mut read = vec![0u8; 16 * SECTOR];
    assert_eq!(channel.read(0, 64, &mut read), Ok(()));
    assert_eq!(read, expected(64, 16));
    assert_eq!(
        channel.hw.log[0],
        "master: READ DMA of 16 sectors at 64: status 0x51 (DRDY DSC ERR), error 0x40 (UNC), the device's address 70; attempt 1, sending it again"
    );
    assert!(channel.hw.log[1].starts_with("DMA ends for this run"));
    assert_eq!(channel.hw.commands.last().unwrap().1, READ_MULTIPLE);
    ended_well(&channel);
}

#[test]
fn a_disk_that_does_not_take_the_mode_stays_in_programmed_io() {
    let mut device = disk(mk8026gax());
    device.refuses.push(SET_FEATURES);
    let mut channel = with_engine([Some(device), None], ali(5));
    assert_eq!(drive(&channel, 0).udma, None);
    assert_eq!(timings(&channel), [(0, Some(5)), (0, None)], "the controller back to programmed I/O");
    assert_eq!(channel.hw.log, ["master: Ultra DMA 5 not taken (status 0x51 (DRDY DSC ERR), error 0x04 (ABRT)); programmed I/O"]);
    assert_eq!(channel.counts.resets, 0, "a refusal needs no reset");
    let before = channel.hw.commands.len();
    assert_eq!(channel.read(0, 0, &mut [0u8; SECTOR]), Ok(()));
    assert_eq!(channel.hw.given(before), [(0, READ_MULTIPLE)]);
    ended_well(&channel);
    // One that doesn't end SET FEATURES is reset and stays in programmed I/O, and after that reset neither disk
    // is driven by DMA.
    let mut device = disk(mk8026gax());
    device.hangs.push((SET_FEATURES, 1));
    let channel = with_engine([Some(device), Some(disk(mk8026gax()))], ali(5));
    assert_eq!((drive(&channel, 0).udma, drive(&channel, 1).udma), (None, None));
    assert_eq!(timings(&channel), [(0, Some(5)), (0, None)]);
    assert_eq!(channel.hw.log[0], "master: Ultra DMA 5 not taken (not ended in time, status 0xd0 (BSY DRDY DSC)); programmed I/O");
    assert_eq!(channel.hw.log[1], "slave: programmed I/O: the channel was reset during this run");
    assert_eq!(channel.counts.resets, 1);
    ended_well(&channel);
    // A disk with fewer modes is set to the fastest it has.
    let mut words = mk8026gax();
    words[88] = 0x0007;
    let channel = with_engine([Some(disk(words)), None], ali(5));
    assert_eq!(drive(&channel, 0).udma, Some(2));
    // A disk set to no mode where the firmware's timing stands is not driven by DMA.
    let mut channel = with_engine([Some(disk(mk8026gax())), None], as_left());
    assert_eq!(drive(&channel, 0).udma, None);
    assert_eq!(channel.hw.log, ["master: programmed I/O: the disk is set to no Ultra DMA mode, and the firmware's controller timing is kept"]);
    assert_eq!(channel.read(0, 0, &mut [0u8; SECTOR]), Ok(()));
    ended_well(&channel);
}

#[test]
fn a_start_stops_an_engine_an_earlier_run_left_running_before_its_reset() {
    let mut engine = as_left();
    (engine.command, engine.status, engine.described) = (START | TO_MEMORY, 0x60 | ACTIVE | FAILED | INTERRUPT, Some(SECTOR));
    let mut hw = fake([Some(disk(modern(1 << 20))), None]);
    hw.engine = Some(engine);
    let mut channel = Channel::new(hw);
    channel.start();
    let engine = channel.hw.engine.as_ref().unwrap();
    assert_eq!((engine.command & START, engine.status), (0, 0x60), "stopped, latches cleared, the capable bits kept");
    assert_eq!(drive(&channel, 0).udma, Some(5));
    ended_well(&channel);
}

#[test]
fn a_stop_leaves_the_engine_stopped() {
    let mut channel = with_engine([Some(disk(modern(1 << 20))), Some(disk(mk8026gax()))], as_left());
    assert_eq!((drive(&channel, 0).udma, drive(&channel, 1).udma), (Some(5), None));
    assert_eq!(channel.write(0, 0, &expected(0, 8)), Ok(()));
    assert_eq!(channel.write(1, 0, &expected(0, 8)), Ok(()));
    assert_eq!(channel.hw.given(channel.hw.commands.len() - 2), [(0, WRITE_DMA), (1, WRITE_MULTIPLE)], "each disk as it is set");
    assert_eq!(channel.stop([true, true]), Stopped { flushed: true, parked: true, quiet: true });
    assert_eq!(channel.hw.engine.as_ref().unwrap().command & START, 0);
    ended_well(&channel);
}

#[test]
fn a_proof_reads_its_sectors_both_ways_a_command_of_each_at_a_time() {
    let channel = with_plan([Some(disk(mk8026gax())), None], ali(5), Reach::All, 600);
    assert_eq!(drive(&channel, 0).udma, Some(5));
    proven(&channel.hw.log, 5, "600 sectors");
    let proof: Vec<_> = channel.hw.commands[5..].iter().map(|&(_, command, lba, count)| (command, lba, count)).collect();
    assert_eq!(proof, [
        (READ_MULTIPLE, 0, 255),
        (READ_DMA, 0, 255),
        (READ_MULTIPLE, 255, 255),
        (READ_DMA, 255, 255),
        (READ_MULTIPLE, 510, 90),
        (READ_DMA, 510, 90),
    ]);
    assert_eq!(channel.counts.dma, 3);
    ended_well(&channel);
    // No more than the disk has.
    let mut words = mk8026gax();
    (words[60], words[61]) = (100, 0);
    let channel = with_plan([Some(disk(words)), None], ali(5), Reach::All, 600);
    proven(&channel.hw.log, 5, "100 sectors");
    ended_well(&channel);
}

#[test]
fn a_failed_read_qualification_never_exposes_a_disk_for_a_write_proof() {
    use crate::service::{EIO, View};
    use dross_rt::protocol::block::Device as _;
    let mut engine = ali(5);
    engine.garbles = 1;
    let mut channel = with_write_proof([Some(disk(mk8026gax())), None], engine, 32768);
    assert!(!channel.qualified(0));
    let view = View { device: 0, writable: true };
    assert_eq!(view.on(&mut channel).geometry(), Err(EIO));
    assert_eq!(channel.stop([true, false]), Stopped { flushed: true, parked: true, quiet: true });
}

#[test]
fn a_proof_that_reads_other_bytes_by_dma_ends_dma_without_a_reset() {
    for engine in [ali(5), as_left()] {
        let set = engine.modes != Modes::AsLeft;
        let mut engine = engine;
        engine.garbles = 1;
        let mut channel = with_engine([Some(disk(if set { mk8026gax() } else { modern(1 << 20) })), None], engine);
        assert_eq!(drive(&channel, 0).udma, None);
        let pio = expected(0, 1)[7];
        assert_eq!(channel.hw.log[1], format!("master: sector 0 byte 7: {:#04x} by DMA, {pio:#04x} in programmed I/O; 1 of 512 bytes differ", pio ^ 0x10));
        assert_eq!(channel.hw.log[2], "DMA ends for this run: its proof differs from programmed I/O, which drives the disks from now on");
        assert_eq!(channel.counts.resets, 0, "the command itself ended well");
        assert_eq!(timings(&channel), if set { &[(0, Some(5)), (0, None)][..] } else { &[] });
        let before = channel.hw.commands.len();
        let mut read = vec![0u8; 16 * SECTOR];
        assert_eq!(channel.read(0, 0, &mut read), Ok(()));
        assert_eq!(read, expected(0, 16));
        assert_eq!(channel.hw.given(before), [(0, READ_MULTIPLE)]);
        ended_well(&channel);
    }
}

#[test]
fn a_proof_whose_dma_read_fails_or_never_ends_resets_the_channel_and_ends_dma() {
    let mut engine = ali(5);
    engine.fails = 1;
    let channel = with_engine([Some(disk(mk8026gax())), Some(disk(mk8026gax()))], engine);
    assert_eq!((drive(&channel, 0).udma, drive(&channel, 1).udma), (None, None));
    assert_eq!(channel.hw.log[1], "master: the proof's READ DMA of 1 sector at 0: the bus-master engine failed a transfer, its status 0x03");
    assert!(channel.hw.log[2].starts_with("DMA ends for this run (bus master status "), "{}", channel.hw.log[2]);
    assert_eq!(channel.hw.log[3], "slave: programmed I/O: the channel was reset during this run");
    assert_eq!((channel.counts.resets, channel.counts.dma), (1, 0));
    ended_well(&channel);
    let mut device = disk(mk8026gax());
    device.hangs.push((READ_DMA, 1));
    let mut channel = with_engine([Some(device), None], ali(5));
    assert_eq!(drive(&channel, 0).udma, None);
    assert_eq!(channel.hw.log[1], "master: the proof's READ DMA of 1 sector at 0: not ended in time, status 0xd0 (BSY DRDY DSC)");
    assert_eq!(channel.read(0, 0, &mut [0u8; SECTOR]), Ok(()));
    ended_well(&channel);
}

#[test]
fn a_run_asked_for_the_proof_alone_drives_its_disks_in_programmed_io_after_it() {
    let mut channel = with_plan([Some(disk(mk8026gax())), None], ali(5), Reach::Proof, 1);
    assert_eq!(drive(&channel, 0).udma, None);
    proven(&channel.hw.log, 5, "1 sector");
    assert_eq!(channel.hw.log[2], "DMA ends for this run after its proof, as asked (%dma=once): programmed I/O from now on");
    assert_eq!(timings(&channel), [(0, Some(5)), (0, None)], "the controller back to programmed I/O");
    assert_eq!((channel.counts.dma, channel.counts.resets), (1, 0));
    let before = channel.hw.commands.len();
    let mut read = vec![0u8; 300 * SECTOR];
    assert_eq!(channel.read(0, 0, &mut read), Ok(()));
    assert_eq!(channel.write(0, 1000, &expected(1, 4)), Ok(()));
    assert_eq!(channel.hw.given(before), [(0, READ_MULTIPLE), (0, READ_MULTIPLE), (0, WRITE_MULTIPLE)]);
    assert_eq!(channel.stop([true, false]), Stopped { flushed: true, parked: true, quiet: true });
    ended_well(&channel);
}

#[test]
fn a_run_asked_for_reads_by_dma_writes_in_programmed_io() {
    let mut channel = with_plan([Some(disk(modern(1 << 20))), None], as_left(), Reach::Reads, 1);
    assert_eq!(drive(&channel, 0).udma, Some(5));
    let before = channel.hw.commands.len();
    let mut read = vec![0u8; 300 * SECTOR];
    assert_eq!(channel.read(0, 0, &mut read), Ok(()));
    assert_eq!(read, expected(0, 300));
    assert_eq!(channel.write(0, 1000, &expected(1, 300)), Ok(()));
    assert_eq!(channel.read(0, 1000, &mut read), Ok(()));
    assert_eq!(read, expected(1, 300));
    assert_eq!(channel.hw.given(before), [
        (0, READ_DMA),
        (0, READ_DMA),
        (0, WRITE_MULTIPLE),
        (0, WRITE_MULTIPLE),
        (0, READ_DMA),
        (0, READ_DMA)
    ]);
    ended_well(&channel);
}

#[test]
fn a_disks_first_writes_by_dma_are_read_back_in_programmed_io_until_its_write_proof_is_over() {
    let mut channel = with_write_proof([Some(disk(mk8026gax())), None], ali(5), 300);
    proven(&channel.hw.log, 5, "1 sector");
    assert_eq!(channel.hw.log[2], "master: writes by DMA next: the first 300 sectors each read back in programmed I/O before the request is answered");
    let before = channel.hw.commands.len();
    let data = expected(9, 600);
    assert_eq!(channel.write(0, 2000, &data), Ok(()));
    let given: Vec<_> = channel.hw.commands[before..].iter().map(|&(_, command, lba, count)| (command, lba, count)).collect();
    assert_eq!(given, [
        (WRITE_DMA, 2000, 255),
        (READ_MULTIPLE, 2000, 255),
        (WRITE_DMA, 2255, 255),
        (READ_MULTIPLE, 2255, 255),
        (WRITE_DMA, 2510, 90),
    ], "the request that ends the proof is checked whole, and the next isn't");
    let passed = "master: Ultra DMA 5 writes proven: 510 sectors written by DMA read back as asked in programmed I/O; writing ";
    assert!(channel.hw.log[3].starts_with(passed), "{}", channel.hw.log[3]);
    assert!(channel.hw.log[3].ends_with("; writes by DMA unchecked from now on"), "{}", channel.hw.log[3]);
    assert_eq!(channel.hw.log.len(), 4);
    let mut read = vec![0u8; 600 * SECTOR];
    assert_eq!(channel.read(0, 2000, &mut read), Ok(()));
    assert_eq!(read, data);
    assert_eq!(drive(&channel, 0).udma, Some(5));
    assert_eq!((channel.counts.dma, channel.counts.resets), (1 + 3 + 3, 0));
    ended_well(&channel);
    // None where writes go in programmed I/O, or where none is asked for.
    for (reach, sectors) in [(Reach::Reads, 300), (Reach::All, 0)] {
        let mut hw = fake([Some(disk(mk8026gax())), None]);
        hw.engine = Some(ali(5));
        let mut channel = Channel::new(hw);
        (channel.reach, channel.write_proof_sectors) = (reach, sectors);
        channel.start();
        assert_eq!(channel.hw.log.len(), 2, "{:?}", channel.hw.log);
        let before = channel.hw.commands.len();
        assert_eq!(channel.write(0, 2000, &expected(9, 4)), Ok(()));
        assert_eq!(channel.hw.given(before), [(0, if reach == Reach::All { WRITE_DMA } else { WRITE_MULTIPLE })]);
        ended_well(&channel);
    }
}

#[test]
fn a_write_by_dma_read_back_different_is_written_again_in_programmed_io_and_ends_dma_without_a_reset() {
    let mut engine = ali(5);
    engine.garbles_writes = 1;
    let mut channel = with_write_proof([Some(disk(mk8026gax())), None], engine, 2048);
    let before = channel.hw.commands.len();
    let data = expected(9, 300);
    assert_eq!(channel.write(0, 2000, &data), Ok(()));
    let given: Vec<_> = channel.hw.commands[before..].iter().map(|&(_, command, lba, count)| (command, lba, count)).collect();
    assert_eq!(given, [
        (WRITE_DMA, 2000, 255),
        (READ_MULTIPLE, 2000, 255),
        (WRITE_MULTIPLE, 2000, 255),
        (READ_MULTIPLE, 2000, 255),
        (WRITE_MULTIPLE, 2255, 45),
    ]);
    let asked = data[7];
    assert_eq!(channel.hw.log[3], format!(
        "master: sector 2000 byte 7: {:#04x} read back in programmed I/O after a write by DMA of {asked:#04x}; 1 of 130560 bytes differ",
        asked ^ 0x10
    ));
    assert_eq!(channel.hw.log[4], "DMA ends for this run: a write by DMA read back different; 255 sectors at 2000 written again in programmed I/O, which drives the disks from now on");
    assert_eq!(channel.hw.log.len(), 5);
    assert_eq!((drive(&channel, 0).udma, channel.counts.resets), (None, 0));
    assert_eq!(timings(&channel), [(0, Some(5)), (0, None)], "the controller back to programmed I/O");
    let mut read = vec![0u8; 300 * SECTOR];
    assert_eq!(channel.read(0, 2000, &mut read), Ok(()));
    assert_eq!(read, data);
    ended_well(&channel);
}

#[test]
fn a_write_proofs_read_back_that_never_ends_resets_the_channel_and_the_write_goes_again_in_programmed_io() {
    let mut channel = with_write_proof([Some(disk(mk8026gax())), None], ali(5), 2048);
    channel.hw.devices[0].as_mut().unwrap().hangs.push((READ_MULTIPLE, 1));
    let before = channel.hw.commands.len();
    let data = expected(9, 4);
    assert_eq!(channel.write(0, 2000, &data), Ok(()));
    assert_eq!(channel.hw.log[3], "master: the write proof's READ MULTIPLE of 4 sectors at 2000: not ended in time, status 0xd0 (BSY DRDY DSC)");
    assert!(channel.hw.log[4].starts_with("master: WRITE DMA of 4 sectors at 2000: not ended in time"), "{}", channel.hw.log[4]);
    assert!(channel.hw.log[5].starts_with("DMA ends for this run (bus master status "), "{}", channel.hw.log[5]);
    assert_eq!((drive(&channel, 0).udma, channel.counts.resets), (None, 1));
    let given = channel.hw.given(before);
    assert_eq!(given[..2], [(0, WRITE_DMA), (0, READ_MULTIPLE)]);
    assert_eq!(given.last(), Some(&(0, WRITE_MULTIPLE)), "{given:?}");
    let mut read = vec![0u8; 4 * SECTOR];
    assert_eq!(channel.read(0, 2000, &mut read), Ok(()));
    assert_eq!(read, data);
    ended_well(&channel);
}

#[test]
fn physical_memory_is_captured_in_chunks_and_the_scratch_sectors_are_restored() {
    let mut channel = with_engine([Some(disk(mk8026gax())), None], ali(5));
    let scratch = MK8026GAX_SECTORS - 255;
    let source = 0x0700_0000;
    let before = channel.hw.commands.len();
    let mut output = vec![0u8; 600 * SECTOR];
    assert_eq!(
        channel.dump_physical(0, source, scratch, &mut output),
        Ok(PhysicalDump { bytes: output.len(), chunks: 3 })
    );
    assert_eq!(output, (0..output.len()).map(|at| physical_byte(source + at as u64)).collect::<Vec<_>>());
    for at in 0..255 {
        assert_eq!(channel.hw.device(0).sector(scratch + at), fill(scratch + at), "scratch sector {at} restored");
    }
    let given: Vec<_> = channel.hw.commands[before..].iter().map(|&(_, command, lba, count)| (command, lba, count)).collect();
    assert_eq!(
        given,
        [
            (READ_MULTIPLE, scratch, 255),
            (WRITE_DMA, scratch, 255),
            (READ_MULTIPLE, scratch, 255),
            (WRITE_DMA, scratch, 255),
            (READ_MULTIPLE, scratch, 255),
            (WRITE_DMA, scratch, 255),
            (READ_MULTIPLE, scratch, 255),
            (WRITE_DMA, scratch, 90),
            (READ_MULTIPLE, scratch, 90),
            (WRITE_MULTIPLE, scratch, 255),
            (FLUSH_CACHE, 0, 256),
            (READ_MULTIPLE, scratch, 255),
        ]
    );
    assert_eq!(drive(&channel, 0).udma, None, "the one-shot operation leaves DMA off");
    assert!(channel.hw.log.last().unwrap().ends_with("the scratch sectors were restored and verified"));
    ended_well(&channel);
}

#[test]
fn a_physical_bus_failure_still_restores_the_scratch_sectors() {
    let mut channel = with_engine([Some(disk(mk8026gax())), None], ali(5));
    channel.hw.engine.as_mut().unwrap().fails_physical = 1;
    let scratch = MK8026GAX_SECTORS - 255;
    let mut output = vec![0u8; 300 * SECTOR];
    assert_eq!(channel.dump_physical(0, 0x0700_0000, scratch, &mut output), Err(PhysicalDumpError::Capture(Error::Bus { status: ACTIVE | FAILED })));
    for at in 0..255 {
        assert_eq!(channel.hw.device(0).sector(scratch + at), fill(scratch + at));
    }
    assert_eq!(drive(&channel, 0).udma, None);
    ended_well(&channel);
}

#[test]
fn a_bad_control_write_never_tries_the_physical_source_and_restores_scratch() {
    let mut channel = with_engine([Some(disk(mk8026gax())), None], ali(5));
    channel.hw.engine.as_mut().unwrap().garbles_writes = 1;
    let scratch = MK8026GAX_SECTORS - 32;
    let mut output = vec![0u8; 32 * SECTOR];
    assert_eq!(channel.dump_physical(0, 0x0700_0000, scratch, &mut output), Err(PhysicalDumpError::ControlMismatch));
    assert!(channel.hw.engine.as_ref().unwrap().physical_source.is_none());
    for at in 0..32 {
        assert_eq!(channel.hw.device(0).sector(scratch + at), fill(scratch + at));
    }
    ended_well(&channel);
}

#[test]
fn a_scratch_restore_that_reads_back_different_is_reported() {
    let mut channel = with_engine([Some(disk(mk8026gax())), None], ali(5));
    channel.hw.garbles_pio_writes = 1;
    let scratch = MK8026GAX_SECTORS - 8;
    let mut output = vec![0u8; 8 * SECTOR];
    assert_eq!(channel.dump_physical(0, 0x0700_0000, scratch, &mut output), Err(PhysicalDumpError::RestoreMismatch));
    assert_ne!(channel.hw.device(0).sector(scratch), fill(scratch));
    ended_well(&channel);
}
