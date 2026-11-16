//! End to end on the fake: the core, the safety layer and the block protocol, with errors injected.
use crate::block::{Channel, REQUEST_BYTES, Server};
use crate::fake::{Bus, Event, Fault, Lu, Match, Rig, Shared, UicFault};
use crate::hci::{PowerMode, attr, is, reg, uic};
use crate::qcom::{self, Clock, Handoff, Sdm845, Soc, Supply};
use crate::safety::{Disk, Selection};
use crate::scsi::{self, Sense};
use crate::ufs::{NoPlatform, Ufs, WINDOW_BYTES};
use crate::upiu;
use crate::{Error, Refusal};
use dma_memory::DmaMemory;
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

type TestUfs = Ufs<Bus, Shared, Shared>;
type TestDisk = Disk<Bus, Shared, Shared>;

const BLOCK: usize = 4096;
/// Where the phone rig's `userdata` is.
const USERDATA: u64 = 30;
const USERDATA_BLOCKS: u64 = 170;

fn userdata(writable: bool) -> Selection {
    Selection { lun: 0, partition: "userdata".into(), range: None, writable }
}

fn open(rig: &Rig, selection: &Selection) -> TestDisk {
    let ufs = rig.bring_up().unwrap();
    match Disk::open(ufs, selection) {
        Ok(disk) => disk,
        Err((_, error)) => panic!("{error:?}"),
    }
}

fn refusal(rig: &Rig, selection: &Selection) -> Error {
    let ufs = rig.bring_up().unwrap();
    match Disk::open(ufs, selection) {
        Ok(_) => panic!("opened"),
        Err((_, error)) => error,
    }
}

fn scsi_events(rig: &Rig, opcode: u8) -> Vec<(u8, u64, u32)> {
    rig.fake
        .borrow()
        .log
        .iter()
        .filter_map(|&event| match event {
            Event::Scsi { lun, opcode: seen, lba, count } if seen == opcode => Some((lun, lba, count)),
            _ => None,
        })
        .collect()
}

fn pattern(seed: u8, bytes: usize) -> Vec<u8> {
    (0..bytes).map(|at| (at / 256) as u8 ^ (at as u8).wrapping_mul(3) ^ seed).collect()
}

/// A read-only first LUN at 4 KiB, as simple as the fake gets.
fn plain() -> Rig {
    let mut luns = BTreeMap::new();
    luns.insert(0, Lu::new(BLOCK, 64).with_table(&[("userdata", 6, 49)]));
    Rig::with_luns(luns)
}

mod bring_up {
    use super::*;

    #[test]
    fn the_standard_sequence_reaches_an_initialized_device() {
        let rig = plain();
        rig.fake.borrow_mut().device_init_reads = 3;
        let mut ufs = rig.bring_up().unwrap();
        rig.assert_clean();
        let fake = rig.fake.borrow();
        assert_eq!(fake.ie, 0, "polled");
        assert_eq!(fake.hce, 1);
        drop(fake);
        let log = rig.fake.borrow().log.clone();
        assert_eq!(log[0], Event::Nop);
        assert_eq!(log[1], Event::Query { function: upiu::QUERY_WRITE, opcode: upiu::OP_SET_FLAG, idn: upiu::FLAG_DEVICE_INIT, index: 0 });
        assert_eq!(
            log.iter()
                .filter(|&&event| event == Event::Query { function: upiu::QUERY_READ, opcode: upiu::OP_READ_FLAG, idn: 1, index: 0 })
                .count(),
            4
        );
        assert_eq!(ufs.device_info().unwrap().logical_units, 1);
        assert_eq!(ufs.device_info().unwrap().specification, 0x0210);
        let unit = ufs.unit_info(0).unwrap();
        assert_eq!((unit.block_size, unit.blocks, unit.boot_lun, unit.write_protect), (4096, 64, 0, 0));
    }

    #[test]
    fn a_controller_left_on_is_disabled_first() {
        let rig = plain();
        rig.fake.borrow_mut().hce = 1;
        rig.bring_up().unwrap();
        let trace = rig.fake.borrow().trace.borrow().clone();
        assert_eq!(trace[..2], ["HCE=0".to_string(), "HCE=1".to_string()]);
        rig.assert_clean();
    }

    #[test]
    fn list_addresses_reach_the_controller_in_full() {
        let rig = plain();
        rig.bring_up().unwrap();
        let hci = rig.hci();
        assert_eq!(hci.read(reg::UTRLBA), crate::fake::CONTROL_ADDRESS as u32);
        assert_eq!(hci.read(reg::UTRLBAU), (crate::fake::CONTROL_ADDRESS >> 32) as u32);
        assert_eq!(hci.read(reg::UTMRLBA), crate::fake::CONTROL_ADDRESS as u32 + 1024);
        assert_eq!(hci.read(reg::UTMRLBAU), (crate::fake::CONTROL_ADDRESS >> 32) as u32);
        assert_eq!(hci.read(reg::UTRLRSR), 1);
        assert_eq!(hci.read(reg::UTMRLRSR), 1);
    }

    #[test]
    fn a_controller_that_never_enables_is_a_bounded_failure() {
        let rig = plain();
        rig.fake.borrow_mut().hce_stuck = Some(0);
        assert_eq!(rig.bring_up().err(), Some(Error::Timeout));
        assert!(rig.fake.borrow().time_us < 2_000_000);
    }

    #[test]
    fn a_controller_that_never_disables_is_a_bounded_failure() {
        let rig = plain();
        rig.fake.borrow_mut().hce_stuck = Some(1);
        assert_eq!(rig.bring_up().err(), Some(Error::Timeout));
        assert!(rig.fake.borrow().time_us < 2_000_000);
    }

    #[test]
    fn link_startup_is_retried_from_the_top() {
        let rig = plain();
        for _ in 0..3 {
            rig.fake.borrow_mut().uic_faults.push_back((uic::DME_LINK_STARTUP, UicFault::Fail(1)));
        }
        rig.bring_up().unwrap();
        let trace = rig.fake.borrow().trace.borrow().clone();
        assert_eq!(trace.iter().filter(|line| line.starts_with("UIC 0x16")).count(), 4);
        assert_eq!(trace.iter().filter(|line| *line == "HCE=1").count(), 4);
        rig.assert_clean();
    }

    #[test]
    fn link_startup_gives_up_with_the_uic_error() {
        let rig = plain();
        for _ in 0..4 {
            rig.fake.borrow_mut().uic_faults.push_back((uic::DME_LINK_STARTUP, UicFault::Fail(0x0a)));
        }
        assert_eq!(rig.bring_up().err(), Some(Error::Uic(0x0a)));
        assert_eq!(rig.fake.borrow().hce, 0, "left stopped");
    }

    #[test]
    fn a_uic_command_with_no_answer_is_a_bounded_failure() {
        let rig = plain();
        for _ in 0..4 {
            rig.fake.borrow_mut().uic_faults.push_back((uic::DME_LINK_STARTUP, UicFault::Hang));
        }
        assert_eq!(rig.bring_up().err(), Some(Error::Timeout));
        assert!(rig.fake.borrow().time_us < 4_000_000);
    }

    #[test]
    fn a_uic_interface_that_never_readies_is_a_bounded_failure() {
        let rig = plain();
        rig.fake.borrow_mut().ucrdy_stuck = true;
        assert_eq!(rig.bring_up().err(), Some(Error::Timeout));
    }

    #[test]
    fn no_device_is_final() {
        let rig = plain();
        rig.fake.borrow_mut().device_present = false;
        assert_eq!(rig.bring_up().err(), Some(Error::NoDevice));
        let trace = rig.fake.borrow().trace.borrow().clone();
        assert_eq!(trace.iter().filter(|line| line.starts_with("UIC 0x16")).count(), 1);
    }

    #[test]
    fn nop_is_retried_after_taking_back_the_slot() {
        let rig = plain();
        rig.fake.borrow_mut().inject(Match::Nop, Fault::Hang);
        rig.fake.borrow_mut().inject(Match::Nop, Fault::Hang);
        rig.bring_up().unwrap();
        rig.assert_clean();
        assert_eq!(rig.fake.borrow().log.iter().filter(|&&event| event == Event::Nop).count(), 3);
    }

    #[test]
    fn nop_gives_up_in_bounded_time() {
        let rig = plain();
        for _ in 0..20 {
            rig.fake.borrow_mut().inject(Match::Nop, Fault::Hang);
        }
        assert_eq!(rig.bring_up().err(), Some(Error::Timeout));
        assert_eq!(rig.fake.borrow().log.len(), 10);
    }

    #[test]
    fn a_slot_that_cannot_be_taken_back_poisons() {
        let rig = plain();
        rig.fake.borrow_mut().inject(Match::Nop, Fault::Hang);
        rig.fake.borrow_mut().clear_works = false;
        assert_eq!(rig.bring_up().err(), Some(Error::Timeout));
        assert_eq!(rig.fake.borrow().doorbells, 1, "nothing more was sent");
    }

    #[test]
    fn a_device_that_never_finishes_initializing_is_a_bounded_failure() {
        let rig = plain();
        rig.fake.borrow_mut().device_init_reads = u32::MAX;
        assert_eq!(rig.bring_up().err(), Some(Error::Timeout));
        assert!(rig.fake.borrow().time_us < 3_000_000);
    }

    #[test]
    fn a_failed_query_is_not_retried_but_a_stuck_one_is() {
        let rig = plain();
        rig.fake.borrow_mut().inject(Match::Query, Fault::Hang);
        rig.bring_up().unwrap();
        rig.assert_clean();

        let rig = plain();
        let mut ufs = rig.bring_up().unwrap();
        let queries = rig.fake.borrow().log.len();
        assert_eq!(ufs.unit_info(7), Err(Error::Query(0xfc)));
        assert_eq!(rig.fake.borrow().log.len(), queries + 1);
    }

    #[test]
    fn memory_the_controller_cannot_use_is_refused() {
        let rig = plain();
        let mismatch = |control: Shared, window: Shared, capabilities| {
            let rig = plain();
            rig.fake.borrow_mut().capabilities = capabilities;
            Ufs::bring_up(rig.hci(), control, window, &mut NoPlatform).err()
        };
        // Past 4 GiB with a 32-bit controller: the window here.
        assert_eq!(mismatch(rig.control.clone(), rig.window.clone(), 31), Some(Error::BadMemory));
        // Smaller than what's needed.
        let small = crate::fake::Shared(Rc::new(crate::fake::Memory::small(4096)));
        assert_eq!(mismatch(small.clone(), rig.window.clone(), 1 << 24), Some(Error::BadMemory));
        assert_eq!(mismatch(rig.control.clone(), small, 1 << 24), Some(Error::BadMemory));
    }

    #[test]
    fn dme_get_and_set_go_through_uic_arguments() {
        let rig = plain();
        rig.fake.borrow_mut().hce = 1;
        rig.fake.borrow_mut().hcs = crate::hci::hcs::UCRDY;
        let mut hci = rig.hci();
        hci.dme_set(attr::PA_RXGEAR, 0, 3).unwrap();
        assert_eq!(hci.dme_get(attr::PA_RXGEAR, 0), Ok(3));
        assert_eq!(hci.dme_get(attr::PA_TXGEAR, 0), Err(Error::Uic(1)));
        rig.fake.borrow_mut().peer_attributes.insert(attr::PA_MAXRXHSGEAR, 2);
        assert_eq!(hci.dme_peer_get(attr::PA_MAXRXHSGEAR, 0), Ok(2));
        rig.assert_clean();
    }

    #[test]
    fn the_power_mode_is_negotiated_and_set() {
        let rig = plain();
        rig.fake.borrow_mut().hce = 1;
        rig.fake.borrow_mut().hcs = crate::hci::hcs::UCRDY;
        {
            let mut fake = rig.fake.borrow_mut();
            fake.attributes.insert(attr::PA_CONNECTEDRXDATALANES, 2);
            fake.attributes.insert(attr::PA_CONNECTEDTXDATALANES, 2);
            fake.attributes.insert(attr::PA_MAXRXHSGEAR, 4);
            fake.peer_attributes.insert(attr::PA_MAXRXHSGEAR, 3);
        }
        let mut hci = rig.hci();
        let mode = hci.negotiate(4, 2).unwrap();
        assert_eq!(mode, PowerMode { gear: 3, lanes_rx: 2, lanes_tx: 2, series: 2 });
        hci.change_power_mode(mode).unwrap();
        let fake = rig.fake.borrow();
        assert_eq!(fake.attributes[&attr::PA_RXGEAR], 3);
        assert_eq!(fake.attributes[&attr::PA_TXGEAR], 3);
        assert_eq!(fake.attributes[&attr::PA_ACTIVERXDATALANES], 2);
        assert_eq!(fake.attributes[&attr::PA_ACTIVETXDATALANES], 2);
        assert_eq!(fake.attributes[&attr::PA_RXTERMINATION], 1);
        assert_eq!(fake.attributes[&attr::PA_TXTERMINATION], 1);
        assert_eq!(fake.attributes[&attr::PA_HSSERIES], 2);
        assert_eq!(fake.attributes[&attr::PA_PWRMODE], 0x11);
    }

    #[test]
    fn a_power_mode_change_the_controller_never_reports_is_a_bounded_failure() {
        let rig = plain();
        rig.fake.borrow_mut().hce = 1;
        rig.fake.borrow_mut().hcs = crate::hci::hcs::UCRDY;
        rig.fake.borrow_mut().power_mode_result = None;
        let mode = PowerMode { gear: 3, lanes_rx: 2, lanes_tx: 2, series: 2 };
        assert_eq!(rig.hci().change_power_mode(mode), Err(Error::Timeout));
        assert!(rig.fake.borrow().time_us < 1_000_000);
    }

    #[test]
    fn a_power_mode_change_that_fails_says_how() {
        let rig = plain();
        rig.fake.borrow_mut().hce = 1;
        rig.fake.borrow_mut().hcs = crate::hci::hcs::UCRDY;
        rig.fake.borrow_mut().power_mode_result = Some(4);
        let mode = PowerMode { gear: 3, lanes_rx: 2, lanes_tx: 2, series: 2 };
        assert_eq!(rig.hci().change_power_mode(mode), Err(Error::Uic(4)));
    }
}

mod inherit {
    use super::*;

    /// The controller as firmware would leave it after booting from it, then a fresh driver.
    fn left_running() -> Rig {
        let rig = plain();
        rig.bring_up().unwrap().into_parts();
        rig.fake.borrow().trace.borrow_mut().clear();
        rig.fake.borrow_mut().log.clear();
        rig
    }

    #[test]
    fn a_running_controller_is_taken_over_without_resetting_anything() {
        let rig = left_running();
        let mut ufs = Ufs::inherit(rig.hci(), rig.control.clone(), rig.window.clone()).unwrap();
        ufs.device_info().unwrap();
        let trace = rig.fake.borrow().trace.borrow().clone();
        assert!(!trace.iter().any(|line| line.starts_with("HCE") || line.starts_with("UIC")), "{trace:?}");
        assert_eq!(rig.fake.borrow().log[0], Event::Nop);
        // No fDeviceInit written.
        assert!(!rig.fake.borrow().log.iter().any(|event| matches!(event, Event::Query { function: upiu::QUERY_WRITE, .. })));
        rig.assert_clean();
    }

    #[test]
    fn firmware_memory_is_replaced_with_the_lists_stopped() {
        let rig = left_running();
        rig.fake.borrow_mut().utrlba = 0x4000;
        Ufs::inherit(rig.hci(), rig.control.clone(), rig.window.clone()).unwrap();
        assert_eq!(rig.hci().read(reg::UTRLBA), crate::fake::CONTROL_ADDRESS as u32);
        // The fake counts a base written while its list runs as a violation.
        rig.assert_clean();
    }

    #[test]
    fn a_controller_not_running_is_refused_and_left_alone() {
        let rig = plain();
        assert_eq!(Ufs::inherit(rig.hci(), rig.control.clone(), rig.window.clone()).err(), Some(Error::NotRunning));
        assert!(rig.fake.borrow().trace.borrow().is_empty());
        assert_eq!(rig.fake.borrow().doorbells, 0);

        let rig = left_running();
        rig.fake.borrow_mut().hcs &= !crate::hci::hcs::DP;
        assert_eq!(Ufs::inherit(rig.hci(), rig.control.clone(), rig.window.clone()).err(), Some(Error::NotRunning));
        assert!(rig.fake.borrow().trace.borrow().is_empty());
    }

    #[test]
    fn a_doorbell_still_set_is_refused() {
        let rig = left_running();
        rig.fake.borrow_mut().hold_doorbell();
        assert_eq!(Ufs::inherit(rig.hci(), rig.control.clone(), rig.window.clone()).err(), Some(Error::NotRunning));
    }

    #[test]
    fn a_device_not_initialized_is_refused() {
        let rig = left_running();
        {
            let mut fake = rig.fake.borrow_mut();
            fake.set_device_init(true);
            fake.device_init_reads = u32::MAX;
        }
        assert_eq!(Ufs::inherit(rig.hci(), rig.control.clone(), rig.window.clone()).err(), Some(Error::NotRunning));
    }

    #[test]
    fn the_gate_starts_closed_again() {
        let rig = Rig::phone();
        let disk = open(&rig, &userdata(true));
        let (hci, control, window) = disk.into_parts();
        let mut ufs = Ufs::inherit(hci, control, window).unwrap();
        assert_eq!(ufs.write_blocks(USERDATA, 1), Err(Error::Refused(Refusal::Gate)));
        assert_eq!(ufs.read_blocks(USERDATA, 1), Err(Error::Refused(Refusal::Gate)));
        match Disk::open(ufs, &Selection { writable: false, ..userdata(false) }) {
            Ok(_) => {}
            Err((_, error)) => panic!("{error:?}"),
        }
    }
}

mod commands {
    use super::*;

    fn sized(rig: &Rig) -> TestUfs {
        let mut ufs = rig.bring_up().unwrap();
        ufs.begin_probe(0).unwrap();
        ufs.set_capacity(64, BLOCK as u32).unwrap();
        ufs
    }

    #[test]
    fn identifying_a_logical_unit() {
        let rig = plain();
        let mut ufs = rig.bring_up().unwrap();
        assert_eq!(ufs.report_luns(), Ok(vec![0]));
        ufs.begin_probe(0).unwrap();
        ufs.wait_ready().unwrap();
        assert_eq!(ufs.inquiry(), Ok(0));
        assert_eq!(ufs.read_capacity(), Ok(Some((64, BLOCK as u32))));
        rig.assert_clean();
    }

    #[test]
    fn unit_attention_and_becoming_ready_are_waited_out() {
        let rig = plain();
        {
            let mut fake = rig.fake.borrow_mut();
            let lu = fake.luns.get_mut(&0).unwrap();
            lu.unit_attention = true;
            lu.not_ready = 3;
        }
        let mut ufs = rig.bring_up().unwrap();
        ufs.begin_probe(0).unwrap();
        ufs.wait_ready().unwrap();
        assert_eq!(scsi_events(&rig, scsi::TEST_UNIT_READY).len(), 5);
    }

    #[test]
    fn a_unit_never_ready_is_a_bounded_failure() {
        let rig = plain();
        rig.fake.borrow_mut().luns.get_mut(&0).unwrap().not_ready = u32::MAX;
        let mut ufs = rig.bring_up().unwrap();
        ufs.begin_probe(0).unwrap();
        assert_eq!(ufs.wait_ready(), Err(Error::Timeout));
        assert!(!ufs.poisoned(), "commands kept finishing");
        assert!(rig.fake.borrow().time_us < 7_000_000);
    }

    #[test]
    fn other_sense_from_test_unit_ready_is_an_error() {
        let rig = plain();
        rig.fake.borrow_mut().inject(Match::Scsi(scsi::TEST_UNIT_READY), Fault::Check(Some((3, 0x11, 0))));
        let mut ufs = rig.bring_up().unwrap();
        ufs.begin_probe(0).unwrap();
        assert_eq!(ufs.wait_ready(), Err(Error::Sense(Sense { key: 3, asc: 0x11, ascq: 0 })));
    }

    #[test]
    fn sense_data_in_the_response_is_reported() {
        let rig = plain();
        let mut ufs = sized(&rig);
        rig.fake.borrow_mut().inject(Match::Scsi(scsi::READ_10), Fault::Check(Some((3, 0x11, 0x01))));
        assert_eq!(ufs.read_blocks(6, 1), Err(Error::Sense(Sense { key: 3, asc: 0x11, ascq: 0x01 })));
        assert!(scsi_events(&rig, scsi::REQUEST_SENSE).is_empty());
        assert!(!ufs.poisoned());
        ufs.read_blocks(6, 1).unwrap();
    }

    #[test]
    fn check_condition_without_sense_asks_for_it() {
        let rig = plain();
        let mut ufs = sized(&rig);
        rig.fake.borrow_mut().inject(Match::Scsi(scsi::READ_10), Fault::Check(None));
        assert_eq!(ufs.read_blocks(6, 1), Err(Error::Sense(Sense { key: 5, asc: 0x20, ascq: 0 })));
        assert_eq!(scsi_events(&rig, scsi::REQUEST_SENSE).len(), 1);
        rig.assert_clean();
    }

    #[test]
    fn asking_for_sense_does_not_recurse() {
        let rig = plain();
        let mut ufs = sized(&rig);
        {
            let mut fake = rig.fake.borrow_mut();
            fake.inject(Match::Scsi(scsi::READ_10), Fault::Check(None));
            fake.inject(Match::Scsi(scsi::REQUEST_SENSE), Fault::Check(None));
        }
        assert_eq!(ufs.read_blocks(6, 1), Err(Error::Status(scsi::CHECK_CONDITION)));
        assert_eq!(scsi_events(&rig, scsi::REQUEST_SENSE).len(), 1);
    }

    #[test]
    fn a_stuck_request_sense_poisons_like_any_other_command() {
        let rig = plain();
        let mut ufs = sized(&rig);
        {
            let mut fake = rig.fake.borrow_mut();
            fake.inject(Match::Scsi(scsi::READ_10), Fault::Check(None));
            fake.inject(Match::Scsi(scsi::REQUEST_SENSE), Fault::Hang);
        }
        assert_eq!(ufs.read_blocks(6, 1), Err(Error::Timeout));
        assert!(ufs.poisoned());
    }

    #[test]
    fn other_statuses_and_response_codes_are_errors() {
        let rig = plain();
        let mut ufs = sized(&rig);
        rig.fake.borrow_mut().inject(Match::Scsi(scsi::READ_10), Fault::Status(0x08));
        assert_eq!(ufs.read_blocks(6, 1), Err(Error::Status(0x08)));
        rig.fake.borrow_mut().inject(Match::Scsi(scsi::READ_10), Fault::Response(1));
        assert_eq!(ufs.read_blocks(6, 1), Err(Error::Response(1)));
        assert!(!ufs.poisoned());
    }

    #[test]
    fn a_short_transfer_is_an_error() {
        let rig = plain();
        let mut ufs = sized(&rig);
        rig.fake.borrow_mut().inject(Match::Scsi(scsi::READ_10), Fault::Short);
        assert_eq!(ufs.read_blocks(6, 1), Err(Error::Residual));
        assert!(!ufs.poisoned());
    }

    #[test]
    fn a_response_for_something_else_is_an_error() {
        let rig = plain();
        let mut ufs = sized(&rig);
        rig.fake.borrow_mut().inject(Match::Scsi(scsi::READ_10), Fault::WrongTag);
        assert_eq!(ufs.read_blocks(6, 1), Err(Error::Malformed));
        rig.fake.borrow_mut().inject(Match::Scsi(scsi::READ_10), Fault::WrongType);
        assert_eq!(ufs.read_blocks(6, 1), Err(Error::Malformed));
        let rig = plain();
        rig.fake.borrow_mut().inject(Match::Nop, Fault::WrongTag);
        assert_eq!(rig.bring_up().err(), Some(Error::Malformed));
        let rig = plain();
        rig.fake.borrow_mut().inject(Match::Query, Fault::WrongTag);
        assert_eq!(rig.bring_up().err(), Some(Error::Malformed));
    }

    #[test]
    fn a_failed_overall_status_is_an_error_and_the_device_goes_on() {
        let rig = plain();
        let mut ufs = sized(&rig);
        for ocs in [1, 2, 3, 4, 5, 6] {
            rig.fake.borrow_mut().inject(Match::Scsi(scsi::READ_10), Fault::Ocs(ocs));
            assert_eq!(ufs.read_blocks(6, 1), Err(Error::Ocs(ocs)));
            assert!(!ufs.poisoned(), "the controller gave the request back");
        }
        ufs.read_blocks(6, 1).unwrap();
    }

    #[test]
    fn a_fatal_overall_status_poisons() {
        for ocs in [upiu::OCS_FATAL, upiu::OCS_DEVICE_FATAL] {
            let rig = plain();
            let mut ufs = sized(&rig);
            rig.fake.borrow_mut().inject(Match::Scsi(scsi::READ_10), Fault::Ocs(ocs));
            assert_eq!(ufs.read_blocks(6, 1), Err(Error::Ocs(ocs)));
            assert!(ufs.poisoned());
            assert_eq!(ufs.read_blocks(6, 1), Err(Error::Poisoned));
        }
    }

    #[test]
    fn a_request_that_never_completes_poisons_and_nothing_more_is_sent() {
        let rig = plain();
        let mut ufs = sized(&rig);
        rig.fake.borrow_mut().inject(Match::Scsi(scsi::READ_10), Fault::Hang);
        let started = rig.fake.borrow().time_us;
        assert_eq!(ufs.read_blocks(6, 1), Err(Error::Timeout));
        let took = rig.fake.borrow().time_us - started;
        assert!((30_000_000..31_000_000).contains(&took), "{took}");
        assert!(ufs.poisoned());
        let doorbells = rig.fake.borrow().doorbells;
        assert_eq!(ufs.read_blocks(6, 1), Err(Error::Poisoned));
        assert_eq!(ufs.report_luns(), Err(Error::Refused(Refusal::Gate)));
        assert_eq!(rig.fake.borrow().doorbells, doorbells);
        // Stopping the controller is what makes the memory safe to give back.
        assert_eq!(ufs.stop(), Ok(()));
        assert_eq!(rig.fake.borrow().hce, 0);
    }

    #[test]
    fn a_stuck_command_is_not_taken_back_even_if_a_clear_would_work() {
        let rig = plain();
        let mut ufs = sized(&rig);
        rig.fake.borrow_mut().inject(Match::Scsi(scsi::TEST_UNIT_READY), Fault::Hang);
        assert_eq!(ufs.wait_ready(), Err(Error::Timeout));
        assert!(ufs.poisoned());
    }

    #[test]
    fn stopping_can_fail_and_says_so() {
        let rig = plain();
        let mut ufs = sized(&rig);
        rig.fake.borrow_mut().hce_stuck = Some(1);
        assert_eq!(ufs.stop(), Err(Error::Timeout));
    }

    #[test]
    fn a_slow_request_is_waited_for() {
        let rig = plain();
        let mut ufs = sized(&rig);
        rig.fake.borrow_mut().inject(Match::Scsi(scsi::READ_10), Fault::Slow(5000));
        ufs.read_blocks(6, 1).unwrap();
        assert!(!ufs.poisoned());
    }

    #[test]
    fn every_fatal_interrupt_bit_poisons_at_once() {
        for bit in [is::ULLS, is::DFES, is::UTPES, is::HCFES, is::SBFES, is::CEFES] {
            let rig = plain();
            let mut ufs = sized(&rig);
            rig.fake.borrow_mut().inject(Match::Scsi(scsi::READ_10), Fault::Is(bit));
            let started = rig.fake.borrow().time_us;
            assert_eq!(ufs.read_blocks(6, 1), Err(Error::Fatal(bit)));
            assert!(ufs.poisoned());
            assert!(rig.fake.borrow().time_us - started < 1000, "no waiting for the deadline");
        }
    }

    #[test]
    fn a_link_error_needing_reinitialization_poisons() {
        const VALID: u32 = 1 << 31;
        let cases = [(VALID | 0x2000, 0), (0, VALID | 1)];
        for (link, network) in cases {
            let rig = plain();
            let mut ufs = sized(&rig);
            rig.fake.borrow_mut().inject(Match::Scsi(scsi::READ_10), Fault::Uic(link, network));
            assert_eq!(ufs.read_blocks(6, 1), Err(Error::Fatal(is::UE)));
            assert!(ufs.poisoned());
        }
    }

    #[test]
    fn a_link_error_that_recovers_itself_does_not_stop_anything() {
        let rig = plain();
        let mut ufs = sized(&rig);
        rig.fake.borrow_mut().inject(Match::Scsi(scsi::READ_10), Fault::Uic(1 << 31 | 1, 0));
        ufs.read_blocks(6, 1).unwrap();
        assert!(!ufs.poisoned());
        assert_eq!(rig.fake.borrow().is & is::UE, 0);
    }

    #[test]
    fn read_write_and_flush_in_every_size_the_window_takes() {
        let mut luns = BTreeMap::new();
        luns.insert(0, Lu::new(BLOCK, 512));
        let rig = Rig::with_luns(luns);
        let mut ufs = rig.bring_up().unwrap();
        ufs.begin_probe(0).unwrap();
        ufs.set_capacity(512, BLOCK as u32).unwrap();
        ufs.open_fence(crate::ufs::Fence { lun: 0, first: 0, end: 512, block_size: BLOCK as u32, writable: true }).unwrap();
        // Crossing each PRD's limit, and the whole window.
        for blocks in [1, 2, 63, 64, 65, 127, 128, 129, 192, 255, 256] {
            let bytes = blocks * BLOCK;
            let data = pattern(blocks as u8, bytes);
            rig.window.write(0, &data);
            ufs.write_blocks(blocks as u64, blocks as u32).unwrap();
            assert_eq!(rig.fake.borrow().luns[&0].data[blocks * BLOCK..][..bytes], data[..], "{blocks} written");
            rig.window.write(0, &vec![0xee; bytes]);
            ufs.read_blocks(blocks as u64, blocks as u32).unwrap();
            let mut seen = vec![0; bytes];
            rig.window.read(0, &mut seen);
            assert_eq!(seen, data, "{blocks} read");
        }
        rig.assert_clean();
    }

    #[test]
    fn small_blocks_too() {
        let mut luns = BTreeMap::new();
        luns.insert(0, Lu::new(512, 4096));
        let rig = Rig::with_luns(luns);
        let mut ufs = rig.bring_up().unwrap();
        ufs.begin_probe(0).unwrap();
        ufs.set_capacity(4096, 512).unwrap();
        ufs.open_fence(crate::ufs::Fence { lun: 0, first: 0, end: 4096, block_size: 512, writable: true }).unwrap();
        let data = pattern(9, 2048 * 512);
        rig.window.write(0, &data);
        ufs.write_blocks(100, 2048).unwrap();
        assert_eq!(rig.fake.borrow().luns[&0].data[100 * 512..][..data.len()], data[..]);
        rig.assert_clean();
    }
}

/// Memory shared with a device that doesn't snoop: each of the driver's syncs, taken away, must break something.
mod cache_sync {
    use super::*;

    const UTRD: (usize, usize) = (0, 64);
    const COMMAND: (usize, usize) = (2048, 32);
    const RESPONSE: (usize, usize) = (2560, 512);
    const PRDT: (usize, usize) = (3072, 16);
    const SMALL: (usize, usize) = (4096, 512);

    fn sized(rig: &Rig) -> TestUfs {
        let mut ufs = rig.bring_up().unwrap();
        ufs.begin_probe(0).unwrap();
        ufs.set_capacity(64, BLOCK as u32).unwrap();
        ufs.open_fence(crate::ufs::Fence { lun: 0, first: 0, end: 64, block_size: BLOCK as u32, writable: true }).unwrap();
        ufs
    }

    #[test]
    fn a_descriptor_not_flushed_is_seen_as_stale() {
        let rig = plain();
        let mut ufs = sized(&rig);
        rig.control.skip_flush(UTRD.0, UTRD.1);
        assert!(ufs.read_blocks(6, 1).is_err());
        assert!(!rig.fake.borrow().violations.is_empty());
    }

    #[test]
    fn a_command_not_flushed_runs_the_wrong_command() {
        let rig = plain();
        let mut ufs = sized(&rig);
        // What the device still sees from before is the last query, and its answer isn't this command's.
        rig.control.skip_flush(COMMAND.0, COMMAND.1);
        assert_eq!(ufs.read_blocks(6, 1), Err(Error::Malformed));
    }

    #[test]
    fn a_prdt_not_flushed_is_an_invalid_table() {
        let rig = plain();
        let mut ufs = sized(&rig);
        rig.control.skip_flush(PRDT.0, PRDT.1);
        assert_eq!(ufs.read_blocks(6, 1), Err(Error::Ocs(1)));
        assert!(!rig.fake.borrow().violations.is_empty());
    }

    #[test]
    fn a_descriptor_not_invalidated_never_shows_a_status() {
        let rig = plain();
        let mut ufs = sized(&rig);
        rig.control.skip_invalidate(UTRD.0, UTRD.1);
        assert_eq!(ufs.read_blocks(6, 1), Err(Error::Ocs(upiu::OCS_INVALID)));
    }

    #[test]
    fn a_response_not_invalidated_reads_as_empty() {
        let rig = plain();
        let mut ufs = sized(&rig);
        rig.control.skip_invalidate(RESPONSE.0, RESPONSE.1);
        assert_eq!(ufs.read_blocks(6, 1), Err(Error::Malformed));
    }

    #[test]
    fn a_small_buffer_not_invalidated_reads_as_stale() {
        let rig = plain();
        let mut ufs = rig.bring_up().unwrap();
        rig.control.skip_invalidate(SMALL.0, SMALL.1);
        ufs.begin_probe(0).unwrap();
        assert_ne!(ufs.read_capacity(), Ok(Some((64, BLOCK as u32))));
    }

    #[test]
    fn a_window_not_flushed_writes_stale_data() {
        let rig = plain();
        let mut ufs = sized(&rig);
        rig.window.skip_flush(0, BLOCK);
        let data = pattern(1, BLOCK);
        rig.window.write(0, &data);
        ufs.write_blocks(6, 1).unwrap();
        assert_ne!(rig.fake.borrow().luns[&0].data[6 * BLOCK..][..BLOCK], data[..]);
    }

    #[test]
    fn a_window_not_invalidated_reads_stale_data() {
        let rig = plain();
        let mut ufs = sized(&rig);
        rig.window.skip_invalidate(0, BLOCK);
        ufs.read_blocks(6, 1).unwrap();
        let mut seen = vec![0xff; BLOCK];
        rig.window.read(0, &mut seen);
        assert_ne!(seen[..], rig.fake.borrow().luns[&0].data[6 * BLOCK..][..BLOCK]);
    }

    #[test]
    fn what_a_client_left_dirty_cannot_land_on_a_read() {
        let rig = plain();
        let mut ufs = sized(&rig);
        // The client wrote the window and never sent it. The fake lets dirty lines land right after the device's data.
        rig.window.write(0, &[0xaa; 2 * BLOCK]);
        ufs.read_blocks(6, 2).unwrap();
        let mut seen = vec![0; 2 * BLOCK];
        rig.window.read(0, &mut seen);
        assert_eq!(seen[..], rig.fake.borrow().luns[&0].data[6 * BLOCK..][..2 * BLOCK]);
    }

    #[test]
    fn what_a_client_left_dirty_would_land_without_the_first_invalidate() {
        let rig = plain();
        let mut ufs = sized(&rig);
        rig.window.write(0, &[0xaa; BLOCK]);
        rig.window.skip_invalidate(0, BLOCK);
        ufs.read_blocks(6, 1).unwrap();
        let mut device = vec![0; BLOCK];
        rig.window.0.device_view_for_test(0, &mut device);
        assert_eq!(device, vec![0xaa; BLOCK], "the eviction reached the device's copy");
    }

    #[test]
    fn with_every_sync_in_place_all_of_it_works() {
        let rig = plain();
        let mut ufs = sized(&rig);
        let data = pattern(5, 32 * BLOCK);
        rig.window.write(0, &data);
        ufs.write_blocks(8, 32).unwrap();
        rig.window.write(0, &vec![0x11; 32 * BLOCK]);
        ufs.read_blocks(8, 32).unwrap();
        let mut seen = vec![0; 32 * BLOCK];
        rig.window.read(0, &mut seen);
        assert_eq!(seen, data);
        rig.assert_clean();
    }
}

/// The most important tests here. A wrong write on a phone can destroy `persist` or boot firmware.
mod safety {
    use super::*;

    fn all_data(rig: &Rig) -> BTreeMap<u8, Vec<u8>> {
        rig.fake.borrow().luns.iter().map(|(&lun, lu)| (lun, lu.data.clone())).collect()
    }

    fn no_writes(rig: &Rig) {
        assert_eq!(scsi_events(rig, scsi::WRITE_10), vec![]);
    }

    fn select(lun: u8, name: &str, writable: bool) -> Selection {
        Selection { lun, partition: name.into(), range: None, writable }
    }

    #[test]
    fn userdata_opens_as_exactly_its_own_blocks() {
        let rig = Rig::phone();
        let disk = open(&rig, &userdata(false));
        let view = *disk.view();
        assert_eq!((view.lun, view.first, view.blocks, view.block_size, view.writable), (0, USERDATA, USERDATA_BLOCKS, 4096, false));
        assert_eq!(disk.partitions.len(), 5);
        rig.assert_clean();
        no_writes(&rig);
    }

    #[test]
    fn the_window_a_client_gets_holds_nothing_from_outside_its_view() {
        let rig = Rig::phone();
        let disk = open(&rig, &userdata(true));
        let mut window = vec![0xff; WINDOW_BYTES];
        disk.window().read(0, &mut window);
        assert!(window.iter().all(|&byte| byte == 0));
    }

    #[test]
    fn opening_reads_only_the_configured_lun_and_writes_nothing() {
        let rig = Rig::phone();
        let before = all_data(&rig);
        open(&rig, &userdata(true));
        assert_eq!(all_data(&rig), before);
        for event in rig.fake.borrow().log.iter() {
            match *event {
                Event::Scsi { lun, opcode, .. } => assert!(lun == 0 || (lun == 0x81 && opcode == scsi::REPORT_LUNS), "{event:?}"),
                Event::Query { function, opcode, idn, index } => match (function, opcode) {
                    (upiu::QUERY_WRITE, upiu::OP_SET_FLAG) => assert_eq!(idn, upiu::FLAG_DEVICE_INIT),
                    (upiu::QUERY_READ, upiu::OP_READ_FLAG) => assert_eq!(idn, upiu::FLAG_DEVICE_INIT),
                    (upiu::QUERY_READ, upiu::OP_READ_DESCRIPTOR) => assert_eq!((idn, index), (upiu::DESCRIPTOR_UNIT, 0)),
                    other => panic!("query {other:?}"),
                },
                Event::Nop => {}
            }
        }
    }

    #[test]
    fn a_boot_lun_is_refused_before_anything_is_read_from_it() {
        let rig = Rig::phone();
        assert_eq!(refusal(&rig, &select(1, "userdata", false)), Error::Refused(Refusal::BootLun(1)));
        assert_eq!(scsi_events(&rig, scsi::READ_10), vec![]);
        assert_eq!(scsi_events(&rig, scsi::TEST_UNIT_READY), vec![]);
        assert_eq!(scsi_events(&rig, scsi::INQUIRY), vec![]);
    }

    #[test]
    fn firmware_luns_are_refused_whatever_was_asked_for() {
        for (lun, firmware) in [(2, "abl_a"), (3, "modemst1")] {
            for name in ["userdata", "tz_a", "boot_a", "fsg", "modemst1", "abl_a"] {
                for writable in [false, true] {
                    let rig = Rig::phone();
                    let before = all_data(&rig);
                    let error = refusal(&rig, &select(lun, name, writable));
                    assert_eq!(error, Error::Refused(Refusal::FirmwareOnLun(firmware.into())), "{lun} {name}");
                    assert_eq!(all_data(&rig), before);
                    no_writes(&rig);
                }
            }
        }
    }

    #[test]
    fn persist_and_its_neighbours_are_refused() {
        for name in ["persist", "ssd", "misc", "frp"] {
            let rig = Rig::phone();
            assert_eq!(refusal(&rig, &select(0, name, false)), Error::Refused(Refusal::ForbiddenPartition(name.into())));
            assert_eq!(refusal(&rig, &select(0, name, true)), Error::Refused(Refusal::ForbiddenPartition(name.into())));
            no_writes(&rig);
        }
    }

    #[test]
    fn a_lun_the_device_does_not_have_is_refused() {
        let rig = Rig::phone();
        assert_eq!(refusal(&rig, &select(7, "userdata", false)), Error::Refused(Refusal::NoSuchLun));
    }

    #[test]
    fn a_lun_it_describes_but_does_not_report_is_refused() {
        let rig = Rig::phone();
        rig.fake.borrow_mut().hidden_luns.push(0);
        assert_eq!(refusal(&rig, &userdata(false)), Error::Refused(Refusal::NoSuchLun));
    }

    #[test]
    fn a_disabled_lun_is_refused() {
        let rig = Rig::phone();
        rig.fake.borrow_mut().luns.get_mut(&0).unwrap().enabled = false;
        assert_eq!(refusal(&rig, &userdata(false)), Error::Refused(Refusal::LunDisabled));
    }

    #[test]
    fn writing_a_write_protected_lun_is_refused_but_reading_it_is_not() {
        let rig = Rig::phone();
        rig.fake.borrow_mut().luns.get_mut(&0).unwrap().write_protect = 1;
        assert_eq!(refusal(&rig, &userdata(true)), Error::Refused(Refusal::LunWriteProtected));
        let rig = Rig::phone();
        rig.fake.borrow_mut().luns.get_mut(&0).unwrap().write_protect = 1;
        open(&rig, &userdata(false));
    }

    #[test]
    fn something_other_than_a_disk_is_refused() {
        let rig = Rig::phone();
        rig.fake.borrow_mut().luns.get_mut(&0).unwrap().peripheral_type = 0x1e;
        assert_eq!(refusal(&rig, &userdata(false)), Error::Refused(Refusal::NotDisk));
    }

    #[test]
    fn sizes_that_disagree_are_refused() {
        // Short of the truth, past it, and too big to address with READ (10).
        for lie in [100, 1000, u32::MAX] {
            let rig = Rig::phone();
            rig.fake.borrow_mut().luns.get_mut(&0).unwrap().capacity_lie = Some(lie);
            assert_eq!(refusal(&rig, &userdata(false)), Error::Refused(Refusal::Geometry), "{lie}");
            assert_eq!(scsi_events(&rig, scsi::READ_10), vec![]);
        }
    }

    #[test]
    fn a_block_size_fsd_cannot_use_is_refused() {
        let mut luns = BTreeMap::new();
        luns.insert(0, Lu::new(8192, 64));
        let rig = Rig::with_luns(luns);
        assert_eq!(refusal(&rig, &userdata(false)), Error::Refused(Refusal::Geometry));
    }

    #[test]
    fn a_lun_with_no_table_is_refused() {
        let mut luns = BTreeMap::new();
        luns.insert(0, Lu::new(BLOCK, 64));
        let rig = Rig::with_luns(luns);
        assert!(matches!(refusal(&rig, &userdata(false)), Error::Refused(Refusal::BadGpt(_))));
    }

    #[test]
    fn a_table_broken_anywhere_is_refused() {
        // One byte in each of the four structures, each on a copy that's otherwise sound.
        let blocks = 256;
        let table_blocks = 4;
        let breaks = [
            ("primary header", BLOCK + 40),
            ("primary entries", 2 * BLOCK + 32),
            ("backup header", (blocks - 1) * BLOCK + 40),
            ("backup entries", (blocks - 1 - table_blocks) * BLOCK + 32),
        ];
        for (what, at) in breaks {
            let rig = Rig::phone();
            rig.fake.borrow_mut().luns.get_mut(&0).unwrap().data[at] ^= 0x40;
            let error = refusal(&rig, &userdata(true));
            assert!(matches!(error, Error::Refused(Refusal::BadGpt(_))), "{what}: {error:?}");
            no_writes(&rig);
        }
    }

    #[test]
    fn copies_of_the_table_that_disagree_are_refused() {
        let rig = Rig::phone();
        let data = {
            let mut fake = rig.fake.borrow_mut();
            let lu = fake.luns.get_mut(&0).unwrap();
            // The backup, sealed correctly, describing a bigger userdata: only comparing the copies can catch this.
            let table = crate::gpt::image::entries(&[("userdata", 6, 240)]);
            let header = crate::gpt::image::header(255, 1, 251, 250, &table);
            lu.data[251 * BLOCK..][..table.len()].copy_from_slice(&table);
            lu.data[255 * BLOCK..][..92].copy_from_slice(&header);
            lu.data.clone()
        };
        assert_eq!(refusal(&rig, &userdata(true)), Error::Refused(Refusal::BadGpt(crate::gpt::GptError::BackupMismatch)));
        assert_eq!(rig.fake.borrow().luns[&0].data, data);
    }

    #[test]
    fn a_table_where_userdata_overlaps_persist_is_refused() {
        let mut luns = BTreeMap::new();
        luns.insert(0, Lu::new(BLOCK, 256).with_table(&[("persist", 10, 40), ("userdata", 30, 199)]));
        let rig = Rig::with_luns(luns);
        assert_eq!(refusal(&rig, &userdata(true)), Error::Refused(Refusal::BadGpt(crate::gpt::GptError::Overlap)));
    }

    #[test]
    fn a_table_claiming_blocks_past_the_end_is_refused() {
        let mut luns = BTreeMap::new();
        luns.insert(0, Lu::new(BLOCK, 256).with_table(&[("userdata", 30, 1000)]));
        let rig = Rig::with_luns(luns);
        assert_eq!(refusal(&rig, &userdata(true)), Error::Refused(Refusal::BadGpt(crate::gpt::GptError::EntryRange(0))));
    }

    #[test]
    fn a_table_from_a_larger_disk_is_refused() {
        // What a dump of another phone's table restored here would look like: backup header not at the end.
        let mut luns = BTreeMap::new();
        let mut lu = Lu::new(BLOCK, 256);
        let mut bigger = vec![0; BLOCK * 512];
        crate::gpt::image::write(&mut bigger, BLOCK, &[("userdata", 30, 199)]);
        lu.data[..BLOCK * 6].copy_from_slice(&bigger[..BLOCK * 6]);
        luns.insert(0, lu);
        let rig = Rig::with_luns(luns);
        assert!(matches!(refusal(&rig, &userdata(true)), Error::Refused(Refusal::BadGpt(_))));
    }

    #[test]
    fn a_sub_range_outside_the_partition_is_refused() {
        for (start, count) in
            [(USERDATA - 1, 1), (USERDATA - 1, 2), (USERDATA + USERDATA_BLOCKS, 1), (USERDATA + USERDATA_BLOCKS - 1, 2), (0, 1), (10, 5)]
        {
            let rig = Rig::phone();
            let selection = Selection { range: Some((start, count)), ..userdata(true) };
            assert_eq!(refusal(&rig, &selection), Error::Refused(Refusal::BadRange), "{start} {count}");
        }
    }

    #[test]
    fn a_sub_range_inside_the_partition_is_the_whole_view() {
        let rig = Rig::phone();
        let selection = Selection { range: Some((USERDATA + 100, 16)), ..userdata(true) };
        let mut disk = open(&rig, &selection);
        assert_eq!((disk.view().first, disk.view().blocks), (USERDATA + 100, 16));
        let before = all_data(&rig);
        rig.window.write(0, &[0x5a; BLOCK]);
        disk.write(0, 1).unwrap();
        disk.write(15, 1).unwrap();
        assert_eq!(disk.write(16, 1), Err(Error::OutOfRange));
        let mut expected = before[&0].clone();
        expected[(USERDATA as usize + 100) * BLOCK..][..BLOCK].fill(0x5a);
        expected[(USERDATA as usize + 115) * BLOCK..][..BLOCK].fill(0x5a);
        assert_eq!(rig.fake.borrow().luns[&0].data, expected);
    }

    #[test]
    fn read_only_is_the_default_and_means_it() {
        let rig = Rig::phone();
        let mut disk = open(&rig, &userdata(false));
        rig.window.write(0, &[0x5a; BLOCK]);
        assert_eq!(disk.write(0, 1), Err(Error::ReadOnly));
        no_writes(&rig);
    }

    #[test]
    fn the_edges_of_the_view_translate_exactly() {
        let rig = Rig::phone();
        let mut disk = open(&rig, &userdata(true));
        rig.window.write(0, &[0x5a; BLOCK]);
        disk.write(0, 1).unwrap();
        disk.write(USERDATA_BLOCKS - 1, 1).unwrap();
        assert_eq!(disk.write(USERDATA_BLOCKS, 1), Err(Error::OutOfRange));
        assert_eq!(scsi_events(&rig, scsi::WRITE_10), vec![(0, USERDATA, 1), (0, USERDATA + USERDATA_BLOCKS - 1, 1)]);
    }

    #[test]
    fn hostile_block_numbers_never_reach_the_device() {
        let rig = Rig::phone();
        let mut disk = open(&rig, &userdata(true));
        let doorbells = rig.fake.borrow().doorbells;
        let window_blocks = (WINDOW_BYTES / BLOCK) as u32;
        for (lba, count) in [
            (0, 0),
            (USERDATA_BLOCKS, 1),
            (USERDATA_BLOCKS - 1, 2),
            (USERDATA_BLOCKS, 0),
            (u64::MAX, 1),
            (u64::MAX, u32::MAX),
            (u64::MAX - USERDATA, 1),
            (u64::MAX - USERDATA + 1, 1),
            (1 << 32, 1),
            ((1 << 32) - USERDATA, 1),
            (0, u32::MAX),
            (0, window_blocks + 1),
            (0, 1 << 16),
            (1, u32::MAX),
        ] {
            assert_eq!(disk.write(lba, count), Err(Error::OutOfRange), "write {lba} {count}");
            assert_eq!(disk.read(lba, count), Err(Error::OutOfRange), "read {lba} {count}");
        }
        assert_eq!(rig.fake.borrow().doorbells, doorbells);
    }

    #[test]
    fn more_than_the_window_is_a_range_error_however_big_the_view() {
        let mut luns = BTreeMap::new();
        luns.insert(0, Lu::new(BLOCK, 1024).with_table(&[("userdata", 6, 999)]));
        let rig = Rig::with_luns(luns);
        let mut disk = open(&rig, &userdata(true));
        let window_blocks = (WINDOW_BYTES / BLOCK) as u32;
        let doorbells = rig.fake.borrow().doorbells;
        assert_eq!(disk.write(0, window_blocks + 1), Err(Error::OutOfRange));
        assert_eq!(disk.read(0, window_blocks + 1), Err(Error::OutOfRange));
        assert_eq!(rig.fake.borrow().doorbells, doorbells);
        rig.window.write(0, &vec![0x33; WINDOW_BYTES]);
        disk.write(0, window_blocks).unwrap();
        disk.read(0, window_blocks).unwrap();
        rig.assert_clean();
    }

    /// Requests no client should send and many a broken one might, for as long as a test is willing to run. Every byte
    /// outside the view stays as it was, everything inside is what was written, and the device was asked for nothing else.
    #[test]
    fn no_protocol_request_can_write_outside_the_view() {
        let rig = Rig::phone();
        let mut disk = open(&rig, &userdata(true));
        let mut server = informed(&mut disk);
        let before = all_data(&rig);
        let mut model = before[&0].clone();
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let window_blocks = (WINDOW_BYTES / BLOCK) as u64;
        let mut stamp = 0u8;
        let mut written = 0;
        for _ in 0..4000 {
            let roll = next();
            let mut request = [0u8; REQUEST_BYTES];
            let mut length = 13;
            let lba = match roll % 12 {
                0 => next(),
                1 => u64::MAX - (next() % 4),
                2 => (1 << 32) - (next() % (USERDATA + 2)),
                3 => USERDATA_BLOCKS + next() % 8,
                4 => USERDATA_BLOCKS - next() % 8,
                _ => next() % USERDATA_BLOCKS,
            };
            let count = match next() % 10 {
                0 => next() as u32,
                1 => u32::MAX - (next() % 4) as u32,
                2 => (window_blocks + next() % 4) as u32,
                3 => 0,
                _ => (next() % 8) as u32 + 1,
            };
            let opcode = match next() % 16 {
                0 => next() as u8,
                1..=4 => 1,
                _ => 2,
            };
            request[0] = opcode;
            request[1..9].copy_from_slice(&lba.to_le_bytes());
            request[9..13].copy_from_slice(&count.to_le_bytes());
            match next() % 20 {
                0 => length = 0,
                1 => length = 12,
                2 => length = 14,
                3 => length = 16,
                4 => length = 17,
                5 => length = 1 << 16,
                _ => {}
            }
            let bytes = (count as u64).min(window_blocks) as usize * BLOCK;
            stamp = stamp.wrapping_add(1);
            rig.window.write(0, &vec![stamp; bytes]);
            let reply = server.serve(&mut disk, &request, length);
            let status = i64::from_le_bytes(reply.as_bytes()[..8].try_into().unwrap());
            let valid = length == 13
                && opcode == 2
                && count != 0
                && count as u64 <= window_blocks
                && lba.checked_add(count as u64).is_some_and(|end| end <= USERDATA_BLOCKS);
            if valid {
                assert_eq!(status, 0);
                model[(USERDATA + lba) as usize * BLOCK..][..count as usize * BLOCK].fill(stamp);
                written += 1;
            } else if opcode == 2 || opcode == 1 {
                let read_ok = length == 13
                    && opcode == 1
                    && count != 0
                    && count as u64 <= window_blocks
                    && lba.checked_add(count as u64).is_some_and(|end| end <= USERDATA_BLOCKS);
                if !read_ok {
                    assert_eq!(status, -22, "{opcode} {lba} {count} {length}");
                }
            }
        }
        assert!(written > 100, "only {written} writes got through: not much of a test");
        let after = all_data(&rig);
        assert_eq!(after[&0], model, "LUN 0");
        for lun in [1, 2, 3] {
            assert_eq!(after[&lun], before[&lun], "LUN {lun}");
        }
        for (lun, lba, count) in scsi_events(&rig, scsi::WRITE_10) {
            assert_eq!(lun, 0);
            assert!(lba >= USERDATA && lba + count as u64 <= USERDATA + USERDATA_BLOCKS, "{lba} {count}");
        }
        for (lun, lba, count) in scsi_events(&rig, scsi::READ_10).into_iter().skip(4) {
            assert_eq!(lun, 0);
            assert!(lba >= USERDATA && lba + count as u64 <= USERDATA + USERDATA_BLOCKS, "{lba} {count}");
        }
        rig.assert_clean();
    }

    /// And when the layer above the gate is wrong: the fence alone holds, with nothing but the gate left to stop a write.
    #[test]
    fn a_bug_in_the_view_arithmetic_still_cannot_get_past_the_gate() {
        let rig = Rig::phone();
        let mut ufs = rig.bring_up().unwrap();
        ufs.begin_probe(0).unwrap();
        ufs.set_capacity(256, BLOCK as u32).unwrap();
        ufs.open_fence(crate::ufs::Fence {
            lun: 0,
            first: USERDATA,
            end: USERDATA + USERDATA_BLOCKS,
            block_size: BLOCK as u32,
            writable: true,
        })
        .unwrap();
        let before = all_data(&rig);
        let doorbells = rig.fake.borrow().doorbells;
        for (lba, count) in
            [(0, 1), (10, 1), (USERDATA - 1, 1), (USERDATA + USERDATA_BLOCKS, 1), (USERDATA + USERDATA_BLOCKS - 1, 2), (255, 1)]
        {
            assert_eq!(ufs.write_blocks(lba, count), Err(Error::Refused(Refusal::Gate)), "{lba} {count}");
            assert_eq!(ufs.read_blocks(lba, count), Err(Error::Refused(Refusal::Gate)), "{lba} {count}");
        }
        assert_eq!(rig.fake.borrow().doorbells, doorbells);
        assert_eq!(all_data(&rig), before);
    }
}

/// A block server whose client has asked INFO and holds the window.
fn informed<D: crate::block::BlockDevice>(disk: &mut D) -> Server {
    let mut server = Server::new();
    assert!(server.serve(disk, &[0u8; REQUEST_BYTES], 1).window());
    server
}

mod protocol {
    use super::*;

    struct Script {
        requests: VecDeque<Vec<u8>>,
        replies: Vec<(Vec<u8>, bool)>,
        closed_after: Option<usize>,
    }

    impl Script {
        fn new(requests: Vec<Vec<u8>>) -> Script {
            Script { requests: requests.into(), replies: Vec::new(), closed_after: None }
        }
    }

    impl Channel for Script {
        fn receive(&mut self, request: &mut [u8; REQUEST_BYTES]) -> Option<usize> {
            let next = self.requests.pop_front()?;
            let take = next.len().min(REQUEST_BYTES);
            request[..take].copy_from_slice(&next[..take]);
            Some(next.len())
        }
        fn send(&mut self, reply: &[u8], window: bool) -> bool {
            self.replies.push((reply.to_vec(), window));
            self.closed_after.is_none_or(|limit| self.replies.len() < limit)
        }
    }

    fn rw(op: u8, lba: u64, count: u32) -> Vec<u8> {
        let mut request = vec![op];
        request.extend_from_slice(&lba.to_le_bytes());
        request.extend_from_slice(&count.to_le_bytes());
        request
    }

    fn status(reply: &[u8]) -> i64 {
        i64::from_le_bytes(reply[..8].try_into().unwrap())
    }

    fn run(rig: &Rig, requests: Vec<Vec<u8>>, writable: bool) -> Vec<(Vec<u8>, bool)> {
        let mut disk = open(rig, &userdata(writable));
        let mut channel = Script::new(requests);
        Server::new().run(&mut disk, &mut channel);
        channel.replies
    }

    #[test]
    fn info_reports_the_view_and_gives_the_window_once() {
        let rig = Rig::phone();
        let replies = run(&rig, vec![vec![0], vec![0], vec![0]], false);
        assert_eq!(status(&replies[0].0), 0);
        assert_eq!(u32::from_le_bytes(replies[0].0[8..12].try_into().unwrap()), 4096);
        assert_eq!(u64::from_le_bytes(replies[0].0[12..20].try_into().unwrap()), USERDATA_BLOCKS);
        assert_eq!(replies[0].0.len(), 20);
        assert_eq!(replies.iter().map(|reply| reply.1).collect::<Vec<_>>(), [true, false, false]);
    }

    #[test]
    fn writes_and_reads_are_numbered_from_the_views_start() {
        let rig = Rig::phone();
        let mut disk = open(&rig, &userdata(true));
        let mut server = informed(&mut disk);
        let data = pattern(3, 4 * BLOCK);
        rig.window.write(0, &data);
        let mut request = [0; REQUEST_BYTES];
        request[..13].copy_from_slice(&rw(2, 8, 4));
        assert_eq!(status(server.serve(&mut disk, &request, 13).as_bytes()), 0);
        assert_eq!(rig.fake.borrow().luns[&0].data[(USERDATA as usize + 8) * BLOCK..][..4 * BLOCK], data[..]);
        rig.window.write(0, &vec![0; 4 * BLOCK]);
        request[..13].copy_from_slice(&rw(1, 8, 4));
        assert_eq!(status(server.serve(&mut disk, &request, 13).as_bytes()), 0);
        let mut seen = vec![0; 4 * BLOCK];
        rig.window.read(0, &mut seen);
        assert_eq!(seen, data);
        rig.assert_clean();
    }

    #[test]
    fn flush_is_what_makes_writes_stable() {
        let rig = Rig::phone();
        let mut disk = open(&rig, &userdata(true));
        let mut server = informed(&mut disk);
        let at = (USERDATA as usize + 2) * BLOCK;
        let stable = |rig: &Rig| rig.fake.borrow().luns[&0].stable[at];
        let was = stable(&rig);
        rig.window.write(0, &[0x77; BLOCK]);
        let mut request = [0; REQUEST_BYTES];
        request[..13].copy_from_slice(&rw(2, 2, 1));
        assert_eq!(status(server.serve(&mut disk, &request, 13).as_bytes()), 0);
        assert_eq!(stable(&rig), was, "not until asked");
        request[0] = 3;
        assert_eq!(status(server.serve(&mut disk, &request, 1).as_bytes()), 0);
        assert_eq!(stable(&rig), 0x77);
        let flushes = scsi_events(&rig, scsi::SYNCHRONIZE_CACHE_10);
        assert_eq!(flushes, vec![(0, 0, 0)]);
    }

    #[test]
    fn a_flush_that_fails_says_so() {
        let rig = Rig::phone();
        let mut disk = open(&rig, &userdata(true));
        let mut server = informed(&mut disk);
        rig.fake.borrow_mut().inject(Match::Scsi(scsi::SYNCHRONIZE_CACHE_10), Fault::Check(Some((3, 0x0c, 0))));
        let mut request = [0; REQUEST_BYTES];
        request[0] = 3;
        assert_eq!(status(server.serve(&mut disk, &request, 1).as_bytes()), -5);
    }

    #[test]
    fn errors_map_to_errnos() {
        let rig = Rig::phone();
        let mut replies = run(
            &rig,
            vec![
                vec![0],
                rw(1, USERDATA_BLOCKS, 1),
                rw(1, 0, 0),
                rw(1, 0, (WINDOW_BYTES / BLOCK) as u32 + 1),
                rw(2, 0, 1),
                vec![9],
                vec![],
                vec![0, 0],
                vec![3, 0],
                vec![0; 40],
                rw(1, 0, 1)[..12].to_vec(),
                [rw(1, 0, 1), vec![0]].concat(),
            ],
            false,
        );
        replies.remove(0);
        let statuses: Vec<i64> = replies.iter().map(|(reply, _)| status(reply)).collect();
        assert_eq!(statuses, [-22, -22, -22, -30, -22, -22, -22, -22, -22, -22, -22]);
        assert!(replies.iter().all(|(reply, window)| reply.len() == 8 && !window));
    }

    #[test]
    fn device_errors_are_eio_and_the_next_request_still_runs() {
        let rig = Rig::phone();
        let mut disk = open(&rig, &userdata(true));
        let mut server = informed(&mut disk);
        let mut request = [0; REQUEST_BYTES];
        request[..13].copy_from_slice(&rw(1, 0, 1));
        rig.fake.borrow_mut().inject(Match::Scsi(scsi::READ_10), Fault::Check(Some((3, 0x11, 0))));
        assert_eq!(status(server.serve(&mut disk, &request, 13).as_bytes()), -5);
        rig.fake.borrow_mut().inject(Match::Scsi(scsi::READ_10), Fault::Ocs(5));
        assert_eq!(status(server.serve(&mut disk, &request, 13).as_bytes()), -5);
        assert_eq!(status(server.serve(&mut disk, &request, 13).as_bytes()), 0);
    }

    #[test]
    fn after_poison_every_request_fails_and_none_reaches_the_controller() {
        let rig = Rig::phone();
        let mut disk = open(&rig, &userdata(true));
        let mut server = informed(&mut disk);
        rig.window.write(0, &[1; BLOCK]);
        let mut request = [0; REQUEST_BYTES];
        request[..13].copy_from_slice(&rw(2, 0, 1));
        rig.fake.borrow_mut().inject(Match::Scsi(scsi::WRITE_10), Fault::Hang);
        assert_eq!(status(server.serve(&mut disk, &request, 13).as_bytes()), -5);
        assert!(disk.poisoned());
        let doorbells = rig.fake.borrow().doorbells;
        assert_eq!(status(server.serve(&mut disk, &request, 13).as_bytes()), -5);
        request[0] = 1;
        assert_eq!(status(server.serve(&mut disk, &request, 13).as_bytes()), -5);
        request[0] = 3;
        assert_eq!(status(server.serve(&mut disk, &request, 1).as_bytes()), -5);
        assert_eq!(rig.fake.borrow().doorbells, doorbells);
        // INFO asks nothing of the device, so a client can still see the disk it can't use.
        request[0] = 0;
        assert_eq!(status(server.serve(&mut disk, &request, 1).as_bytes()), 0);
        // And a range error is still a range error.
        request[..13].copy_from_slice(&rw(1, USERDATA_BLOCKS, 1));
        assert_eq!(status(server.serve(&mut disk, &request, 13).as_bytes()), -22);
        assert_eq!(disk.stop(), Ok(()));
    }

    #[test]
    fn generation_is_the_runs_and_a_new_window_is_stale_until_info() {
        let rig = Rig::phone();
        let mut reset = vec![5];
        reset.extend_from_slice(&0x1234u64.to_le_bytes());
        let replies = run(&rig, vec![vec![4], rw(1, 0, 1), vec![3], vec![0], vec![4], rw(1, 0, 1), reset, rw(1, 0, 1), vec![0]], false);
        assert_eq!(status(&replies[0].0), -116, "GENERATION's number means the window the client holds: none yet");
        assert_eq!(status(&replies[1].0), -116, "the client doesn't hold this run's window yet");
        assert_eq!(status(&replies[2].0), -116);
        assert!(replies[3].1, "INFO carries the window");
        assert_eq!(replies[4], ([0u64.to_le_bytes(), (1u64 << 32 | 1).to_le_bytes()].concat(), false));
        assert_eq!(status(&replies[5].0), 0);
        assert_eq!(replies[6], ([*b"blkreset", 0x1234u64.to_le_bytes()].concat(), false));
        assert_eq!(status(&replies[7].0), -116, "the client's new run hasn't asked INFO");
        assert!(replies[8].1, "and gets the window again when it does");
        assert_eq!(Server::of_run(3).generation(), 3 << 32 | 1, "a restarted ufsd is a new provider");
    }

    #[test]
    fn a_client_going_away_ends_the_loop() {
        let rig = Rig::phone();
        let mut disk = open(&rig, &userdata(false));
        let mut channel = Script::new(vec![vec![0], vec![0], vec![0]]);
        channel.closed_after = Some(2);
        Server::new().run(&mut disk, &mut channel);
        assert_eq!(channel.replies.len(), 2);
        assert_eq!(channel.requests.len(), 1);
    }
}

mod qualcomm {
    use super::*;

    #[derive(Clone)]
    struct RecordingSoc {
        trace: Rc<RefCell<Vec<String>>>,
        phy: Rc<RefCell<BTreeMap<usize, u32>>>,
        /// PCS_READY stays clear.
        never_ready: bool,
    }

    impl Soc for RecordingSoc {
        fn supply_on(&mut self, supply: Supply) -> crate::Result<()> {
            self.trace.borrow_mut().push(format!("supply {supply:?}"));
            Ok(())
        }
        fn clock_on(&mut self, clock: Clock) -> crate::Result<()> {
            self.trace.borrow_mut().push(format!("clock {clock:?}"));
            Ok(())
        }
        fn clock_rate(&mut self, clock: Clock, hz: u64) -> crate::Result<()> {
            self.trace.borrow_mut().push(format!("rate {clock:?} {hz}"));
            Ok(())
        }
        fn core_reset(&mut self, asserted: bool) -> crate::Result<()> {
            self.trace.borrow_mut().push(format!("core reset {asserted}"));
            Ok(())
        }
        fn device_reset(&mut self, asserted: bool) -> crate::Result<()> {
            self.trace.borrow_mut().push(format!("device reset {asserted}"));
            Ok(())
        }
        fn phy_read(&self, offset: usize) -> u32 {
            if offset == 0xc00 + 0x160 {
                return !self.never_ready as u32;
            }
            *self.phy.borrow().get(&offset).unwrap_or(&0)
        }
        fn phy_write(&mut self, offset: usize, value: u32) {
            self.trace.borrow_mut().push(format!("phy {offset:#x}={value:#x}"));
            self.phy.borrow_mut().insert(offset, value);
        }
        fn delay_us(&mut self, us: u32) {
            self.trace.borrow_mut().push(format!("delay {us}"));
        }
    }

    fn rig() -> (Rig, RecordingSoc) {
        let rig = plain();
        {
            let mut fake = rig.fake.borrow_mut();
            fake.attributes.insert(0x41, 1);
            fake.attributes.insert(0xd002, 0x164);
            fake.attributes.insert(attr::PA_CONNECTEDRXDATALANES, 2);
            fake.attributes.insert(attr::PA_CONNECTEDTXDATALANES, 2);
            fake.attributes.insert(attr::PA_MAXRXHSGEAR, 3);
            fake.peer_attributes.insert(attr::PA_MAXRXHSGEAR, 4);
        }
        let trace = rig.fake.borrow().trace.clone();
        (rig, RecordingSoc { trace, phy: Rc::new(RefCell::new(BTreeMap::new())), never_ready: false })
    }

    fn at(trace: &[String], line: &str) -> usize {
        trace.iter().position(|seen| seen == line).unwrap_or_else(|| panic!("{line} not in {trace:#?}"))
    }

    fn full(rig: &Rig, soc: RecordingSoc) -> crate::Result<TestUfs> {
        let mut platform = Sdm845::new(soc);
        platform.prepare_full()?;
        Ufs::bring_up(rig.hci(), rig.control.clone(), rig.window.clone(), &mut platform)
    }

    #[test]
    fn a_full_init_happens_in_order() {
        let (rig, soc) = rig();
        full(&rig, soc).unwrap();
        rig.assert_clean();
        let trace = rig.fake.borrow().trace.borrow().clone();
        let sequence = [
            "rate Axi 200000000",
            "rate Unipro 150000000",
            "rate Ice 300000000",
            "supply Gdsc",
            "supply L20Vcc",
            "supply L1PhyCore",
            "supply L26PhyPll",
            "supply UfsToDdrVote",
            "supply CpuToUfsVote",
            "clock Cxo",
            "clock Ahb",
            "clock Axi",
            "clock AggreAxi",
            "clock Unipro",
            "clock Ice",
            "clock PhyAux",
            "clock ClkRef",
            "device reset true",
            "delay 15",
            "device reset false",
            "core reset true",
            "delay 210",
            "core reset false",
            "delay 1100",
            "phy 0xc04=0x1",
            "vendor 0xdc=0x2",
            "phy 0x3c=0x2",
            "phy 0x48c=0x6",
            "phy 0x708=0x24",
            "phy 0x88c=0x6",
            "phy 0xb08=0x24",
            "phy 0xd40=0x6e",
            "phy 0xf0=0x44",
            "vendor 0xdc=0x0",
            "phy 0xc00=0x1",
            "vendor 0xdc=0x1",
            "clock TxSymbol0",
            "clock RxSymbol0",
            "clock RxSymbol1",
            "HCE=1",
            "UIC 0x1 0x410000",
            "UIC 0x1 0xd0020000",
            "UIC 0x2 0xd0020000",
            "UIC 0x2 0x155e0000",
            "UIC 0x16 0x0",
            "list base 0x50",
            "UIC 0x1 0x15810000",
            "vendor 0xdc=0x4000001",
            "UIC 0x2 0x15830000",
            "UIC 0x2 0x15710000",
        ];
        let mut from = 0;
        for line in sequence {
            let found = trace[from..].iter().position(|seen| seen == line).unwrap_or_else(|| panic!("{line} out of order in {trace:#?}"));
            from += found + 1;
        }
    }

    #[test]
    fn the_lane_clocks_wait_for_the_phy_that_drives_them() {
        let (rig, soc) = rig();
        full(&rig, soc).unwrap();
        let trace = rig.fake.borrow().trace.borrow().clone();
        let started = at(&trace, "phy 0xc00=0x1");
        for clock in ["clock TxSymbol0", "clock RxSymbol0", "clock RxSymbol1"] {
            assert!(at(&trace, clock) > started, "{clock}");
            assert!(at(&trace, clock) < at(&trace, "HCE=1"), "{clock}");
        }
    }

    #[test]
    fn nothing_touches_a_controller_register_before_its_clock_is_on() {
        let (rig, soc) = rig();
        full(&rig, soc).unwrap();
        let trace = rig.fake.borrow().trace.borrow().clone();
        let ahb = at(&trace, "clock Ahb");
        let first_register = trace
            .iter()
            .position(|line| line.starts_with("vendor") || line.starts_with("HCE") || line.starts_with("UIC") || line.starts_with("list"))
            .unwrap();
        assert!(ahb < first_register);
    }

    #[test]
    fn every_table_entry_goes_to_the_phy_and_every_lane_gets_its_own() {
        let (rig, soc) = rig();
        let phy = soc.phy.clone();
        full(&rig, soc).unwrap();
        let phy = phy.borrow();
        for &(offset, value) in qcom::SERDES.iter().filter(|&&(offset, _)| offset != 0x0f0) {
            assert_eq!(phy[&(offset as usize)], value as u32, "serdes {offset:#x}");
        }
        for base in [0x400, 0x800] {
            for &(offset, value) in qcom::TX {
                assert_eq!(phy[&(base + offset as usize)], value as u32, "tx {base:#x}+{offset:#x}");
            }
        }
        for base in [0x600, 0xa00] {
            for &(offset, value) in qcom::RX {
                assert_eq!(phy[&(base + offset as usize)], value as u32, "rx {base:#x}+{offset:#x}");
            }
        }
        for &(offset, value) in qcom::PCS {
            assert_eq!(phy[&(0xc00 + offset as usize)], value as u32, "pcs {offset:#x}");
        }
        // Rate B's value is the one left.
        assert_eq!(phy[&0x0f0], 0x44);
        assert_eq!((qcom::SERDES.len(), qcom::TX.len(), qcom::RX.len(), qcom::PCS.len()), (36, 3, 16, 8));
    }

    #[test]
    fn the_link_ends_up_at_hs_g3_rate_b_on_two_lanes() {
        let (rig, soc) = rig();
        full(&rig, soc).unwrap();
        let fake = rig.fake.borrow();
        assert_eq!(fake.attributes[&attr::PA_RXGEAR], 3);
        assert_eq!(fake.attributes[&attr::PA_TXGEAR], 3);
        assert_eq!(fake.attributes[&attr::PA_ACTIVERXDATALANES], 2);
        assert_eq!(fake.attributes[&attr::PA_HSSERIES], 2);
        assert_eq!(fake.attributes[&attr::PA_PWRMODE], 0x11);
        assert_eq!(fake.attributes[&attr::PA_LOCAL_TX_LCC_ENABLE], 0);
        assert_eq!(fake.attributes[&0xd002], 0x96, "150 cycles per microsecond, and the divider off");
        assert_eq!(fake.vendor[&qcom::vendor::CFG1], qcom::vendor::QUNIPRO_SEL | qcom::vendor::DEVICE_REF_CLOCK);
    }

    #[test]
    fn a_phy_that_never_readies_is_a_bounded_failure() {
        let (rig, mut soc) = rig();
        soc.never_ready = true;
        assert_eq!(full(&rig, soc).err(), Some(Error::Timeout));
        let trace = rig.fake.borrow().trace.borrow().clone();
        assert!(!trace.iter().any(|line| line == "HCE=1"), "not started without its PHY");
        assert!(rig.fake.borrow().time_us < 1_000_000);
    }

    #[test]
    fn a_phy_that_never_reaches_hibernate_is_a_bounded_failure() {
        let (rig, soc) = rig();
        rig.fake.borrow_mut().attributes.insert(0x41, 0);
        assert_eq!(full(&rig, soc).err(), Some(Error::Timeout));
        assert!(rig.fake.borrow().time_us < 2_000_000);
    }

    #[test]
    fn every_retry_redoes_the_phy() {
        let (rig, soc) = rig();
        rig.fake.borrow_mut().uic_faults.push_back((uic::DME_LINK_STARTUP, UicFault::Fail(1)));
        full(&rig, soc).unwrap();
        let trace = rig.fake.borrow().trace.borrow().clone();
        assert_eq!(trace.iter().filter(|line| *line == "core reset true").count(), 2);
        assert_eq!(trace.iter().filter(|line| *line == "phy 0x3c=0x2").count(), 2);
        assert_eq!(trace.iter().filter(|line| *line == "device reset true").count(), 1, "the device isn't reset again");
    }

    #[test]
    fn inheriting_touches_no_reset_phy_or_attribute() {
        let (rig, soc) = rig();
        // Firmware's doing, as far as anyone knows.
        rig.bring_up().unwrap().into_parts();
        rig.fake.borrow_mut().vendor.insert(qcom::vendor::CFG1, qcom::vendor::QUNIPRO_SEL);
        rig.fake.borrow().trace.borrow_mut().clear();
        let mut platform = Sdm845::new(soc);
        platform.vote().unwrap();
        let handoff = Handoff::read(&rig.hci());
        assert!(handoff.inheritable());
        Ufs::inherit(rig.hci(), rig.control.clone(), rig.window.clone()).unwrap();
        let trace = rig.fake.borrow().trace.borrow().clone();
        for line in &trace {
            let allowed = line.starts_with("supply") || line.starts_with("clock") || line.starts_with("list base");
            assert!(allowed, "{line}");
        }
        for clock in ["clock TxSymbol0", "clock RxSymbol0", "clock RxSymbol1"] {
            assert!(!trace.iter().any(|line| line == clock), "{clock}: its source may not be running");
        }
    }

    #[test]
    fn handoff_says_what_it_sees_and_changes_nothing() {
        let rig = plain();
        let handoff = Handoff::read(&rig.hci());
        assert!(!handoff.inheritable());
        assert!(rig.fake.borrow().trace.borrow().is_empty());

        rig.bring_up().unwrap().into_parts();
        rig.fake.borrow_mut().vendor.insert(qcom::vendor::HW_VERSION, 0x3000_0000);
        rig.fake.borrow().trace.borrow_mut().clear();
        let handoff = Handoff::read(&rig.hci());
        assert_eq!(handoff.hardware_version, 0x3000_0000);
        assert!(!handoff.inheritable(), "Qualcomm's UniPro not selected");
        rig.fake.borrow_mut().vendor.insert(qcom::vendor::CFG1, qcom::vendor::QUNIPRO_SEL);
        assert!(Handoff::read(&rig.hci()).inheritable());
        assert!(rig.fake.borrow().trace.borrow().is_empty(), "reads only");
    }
}
