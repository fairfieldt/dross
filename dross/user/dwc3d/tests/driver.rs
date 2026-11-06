//! The driver against the fake controller and scripted host. **These show the driver agrees with our reading of the hardware, not
//! that it works on a phone.**
mod fake;
#[path = "../../usbd/src/ecm.rs"]
#[allow(dead_code)]
mod usbd_ecm;

use dwc3d::Error;
use dwc3d::descriptors::DEVICE_MAC;
use dwc3d::layout;
use dwc3d::regs::*;
use fake::host::{Ending, Got, HostError, World, pattern};
use fake::{BULK_IN, BULK_OUT, EP0_IN, EP0_OUT, NOTIFY_IN, Token};
use oscar_ethernet::{Info, Link};

const UP: Link = Link { up: true, mbps: 480 };
const DOWN: Link = Link { up: false, mbps: 0 };
const SIZES: [usize; 11] = [14, 60, 511, 512, 513, 1023, 1024, 1025, 1500, 1513, 1514];

fn enumerated() -> World {
    let mut world = World::fresh();
    world.enumerate().unwrap();
    world.turn();
    world
}

fn links(got: &[Got]) -> Vec<Link> {
    got.iter()
        .filter_map(|got| match got {
            Got::Link(link) => Some(*link),
            _ => None,
        })
        .collect()
}

#[test]
fn starting_programs_the_core_and_says_info_with_the_link_down() {
    let mut world = World::fresh();
    let got = world.netd_take();
    assert_eq!(got, [Got::Info(Info { mac: DEVICE_MAC, mtu: 1500, link: DOWN })]);
    let hw = world.fake.borrow();
    assert!(hw.running() && hw.device_mode());
    assert_eq!(hw.event_buffer(), (fake::DMA_BASE + layout::EVENTS as u64, 4096));
    assert_eq!(hw.phy_config() & (GUSB2PHYCFG_SUSPHY | GUSB2PHYCFG_ENBLSLPM), 0);
    assert_eq!(hw.pipe_config() & (GUSB3PIPECTL_SUSPHY | GUSB3PIPECTL_UX_EXIT_PX), GUSB3PIPECTL_SUSPHY);
    assert_eq!(hw.user_control(), (GUCTL1_DEV_FORCE_20_CLK_FOR_30_CLK, GUCTL2_RST_ACTBITLATER));
    // DEPSTARTCFG, then DEPCFG and DEPXFERCFG for each of EP0's directions, before the SETUP TRB starts.
    assert_eq!(
        hw.commands,
        [
            (0, DEPCMD_DEPSTARTCFG),
            (0, DEPCMD_SETEPCONFIG),
            (0, DEPCMD_SETTRANSFRESOURCE),
            (1, DEPCMD_SETEPCONFIG),
            (1, DEPCMD_SETTRANSFRESOURCE),
            (0, DEPCMD_STARTTRANSFER),
        ]
    );
}

#[test]
fn a_host_enumerates_it_in_linuxs_order() {
    let mut world = World::fresh();
    world.turn();
    world.netd_take();
    let configuration = world.enumerate().unwrap();
    world.turn();
    assert_eq!(configuration.len(), 80);
    assert_eq!(links(&world.netd_take()), [UP]);
    let hw = world.fake.borrow();
    assert_eq!(hw.endpoint_kind(BULK_OUT), Some(TYPE_BULK));
    assert_eq!(hw.endpoint_kind(BULK_IN), Some(TYPE_BULK));
    assert_eq!(hw.endpoint_kind(NOTIFY_IN), Some(TYPE_INTERRUPT));
    assert_eq!(hw.endpoint_packet(BULK_OUT), Some(512));
    assert_eq!(hw.endpoint_packet(BULK_IN), Some(512));
    assert_eq!(hw.endpoint_packet(NOTIFY_IN), Some(16));
    assert_eq!(hw.endpoint_packet(EP0_OUT), Some(64));
    assert_eq!(hw.endpoint_packet(EP0_IN), Some(64));
    assert!(hw.endpoint_enabled(BULK_OUT) && hw.endpoint_enabled(BULK_IN) && hw.endpoint_enabled(NOTIFY_IN));
}

#[test]
fn a_host_enumerates_it_in_a_macs_order_and_frames_move() {
    let mut world = World::fresh();
    world.enumerate_like_a_mac().unwrap();
    world.turn();
    assert_eq!(world.get_descriptor(1, 0, 18).unwrap()[4], 2);
    let frame = pattern(1024, 3);
    world.send_frame(&frame, Ending::ZeroLengthPacket).unwrap();
    assert_eq!(world.netd_frames(), [frame.clone()]);
    world.netd_send(&frame);
    assert_eq!(world.receive_frame().unwrap(), frame);
}

#[test]
fn set_address_answers_at_the_old_address_and_then_only_the_new() {
    let mut world = World::fresh();
    world.reset_bus();
    world.set_address(42).unwrap();
    world.address = 0;
    assert_eq!(world.get_descriptor(1, 0, 18), Err(HostError::Timeout));
    world.address = 42;
    world.get_descriptor(1, 0, 18).unwrap();
}

#[test]
fn usbds_own_ecm_parser_accepts_the_configuration() {
    let mut world = World::fresh();
    let bytes = world.enumerate().unwrap();
    let config = usbd_ecm::Config::parse(&bytes).expect("usbd parses it");
    assert_eq!((config.value, config.control, config.data, config.alternate), (1, 0, 1, 1));
    assert_eq!((config.input.number, config.input.mps), (1, 512));
    assert_eq!((config.output.number, config.output.mps), (1, 512));
    assert_eq!((config.notify.number, config.notify.mps), (2, 16));
    let string = world.get_descriptor(3, config.mac_string, 255).unwrap();
    let host_mac = usbd_ecm::mac_string(&string).expect("a MAC string usbd accepts");
    assert_ne!(host_mac, DEVICE_MAC);
    assert_eq!(host_mac[0] & 3, 2, "locally administered, unicast");
}

#[test]
fn the_descriptors_meet_what_cdc_ether_and_applyuserecm_look_for() {
    let mut world = World::fresh();
    let bytes = world.enumerate().unwrap();
    let device = world.get_descriptor(1, 0, 18).unwrap();
    assert_eq!(device[..2], [18, 1]);
    assert_eq!(device[2..4], [0x00, 0x02], "USB 2.0, no BOS, no LPM");
    assert_eq!(device[4..7], [2, 0, 0], "device class CDC, which AppleUSBCDC's composite driver matches");
    assert_eq!(device[7], 64);
    assert_eq!(device[17], 1);
    // Walk the descriptors: each length fills out to wTotalLength exactly.
    let mut at = 0;
    let mut interfaces = Vec::new();
    while at < bytes.len() {
        let length = bytes[at] as usize;
        assert!(length >= 2 && at + length <= bytes.len());
        if bytes[at + 1] == 4 {
            interfaces.push((bytes[at + 2], bytes[at + 3], bytes[at + 4], bytes[at + 5], bytes[at + 6], bytes[at + 7]));
        }
        at += length;
    }
    assert_eq!(at, u16::from_le_bytes([bytes[2], bytes[3]]) as usize);
    assert_eq!(bytes[4], 2, "two interfaces");
    assert_eq!(
        interfaces,
        [(0, 0, 1, 2, 6, 0), (1, 0, 0, 10, 0, 0), (1, 1, 2, 10, 0, 0)],
        "control is CDC ECM; the default data setting has no endpoints; setting 1 has two"
    );
    let segment = bytes.windows(3).position(|window| window == [13, 0x24, 15]).unwrap();
    assert_eq!(bytes[segment + 4..segment + 8], [0; 4], "no statistics");
    assert_eq!(u16::from_le_bytes([bytes[segment + 8], bytes[segment + 9]]), 1514);
    assert_eq!(bytes[segment + 10..segment + 13], [0; 3], "no multicast or power filters");
    assert!(bytes.windows(5).any(|window| window == [5, 0x24, 6, 0, 1]), "a union of control 0 and data 1");
}

#[test]
fn strings_read_as_utf16_and_truncate_to_what_was_asked() {
    let mut world = enumerated();
    assert_eq!(world.get_descriptor(3, 0, 255).unwrap(), [4, 3, 0x09, 0x04]);
    let product = world.get_descriptor(3, 2, 255).unwrap();
    assert_eq!(product[1], 3);
    let text: String = char::decode_utf16(product[2..].chunks(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])))
        .map(Result::unwrap)
        .collect();
    assert_eq!(text, "dross USB Ethernet");
    assert_eq!(world.get_descriptor(3, 2, 4).unwrap(), product[..4]);
    assert_eq!(world.get_descriptor(3, 9, 255), Err(HostError::Stall));
    // A read of nothing still has a status stage.
    assert_eq!(world.get_descriptor(1, 0, 0).unwrap(), []);
}

/// 64 bytes exactly: 31 UTF-16 code units and the two-byte header.
fn with_64_byte_product() -> World {
    let mut identity = dwc3d::descriptors::Identity::new(dwc3d::descriptors::Macs::from_device(DEVICE_MAC).unwrap());
    identity.product = "a product name of 31 characters";
    World::with_identity(|_| {}, identity).unwrap()
}

#[test]
fn a_reply_of_whole_packets_ends_in_a_zero_length_packet_only_if_short_of_the_ask() {
    let mut world = with_64_byte_product();
    world.reset_bus();
    world.set_address(3).unwrap();
    // Asked for more: the host needs the zero-length packet to know it's over.
    assert_eq!(world.get_descriptor(3, 2, 255).unwrap().len(), 64);
    // Asked for exactly that: no zero-length packet, and the fake fails the status stage if one is still armed.
    assert_eq!(world.get_descriptor(3, 2, 64).unwrap().len(), 64);
    // Longer than one packet with a short end.
    assert_eq!(world.get_descriptor(2, 0, 255).unwrap().len(), 80);
}

#[test]
fn standard_requests_answer_in_each_state() {
    let mut world = World::fresh();
    world.reset_bus();
    // Before an address: no configuration can be set, but it says it has none.
    assert_eq!(world.set_configuration(1), Err(HostError::Stall));
    assert_eq!(world.control([0x80, 8, 0, 0, 0, 0, 1, 0]).unwrap(), [0]);
    world.set_address(5).unwrap();
    assert_eq!(world.control([0x80, 0, 0, 0, 0, 0, 2, 0]).unwrap(), [0, 0]);
    assert_eq!(world.set_configuration(2), Err(HostError::Stall));
    // SET_INTERFACE and GET_INTERFACE need a configuration.
    assert_eq!(world.control([0x81, 10, 0, 0, 1, 0, 1, 0]), Err(HostError::Stall));
    assert_eq!(world.set_interface(1, 1), Err(HostError::Stall));
    world.set_configuration(1).unwrap();
    assert_eq!(world.control([0x80, 8, 0, 0, 0, 0, 1, 0]).unwrap(), [1]);
    assert_eq!(world.control([0x81, 10, 0, 0, 1, 0, 1, 0]).unwrap(), [0]);
    assert_eq!(world.control([0x81, 0, 0, 0, 1, 0, 2, 0]).unwrap(), [0, 0]);
    assert_eq!(world.set_interface(1, 2), Err(HostError::Stall));
    assert_eq!(world.set_interface(0, 1), Err(HostError::Stall));
    assert_eq!(world.set_interface(2, 0), Err(HostError::Stall));
    world.set_interface(0, 0).unwrap();
    world.set_interface(1, 1).unwrap();
    assert_eq!(world.control([0x81, 10, 0, 0, 1, 0, 1, 0]).unwrap(), [1]);
    // Endpoints exist once enabled.
    assert_eq!(world.control([0x82, 0, 0, 0, 0x81, 0, 2, 0]).unwrap(), [0, 0]);
    assert_eq!(world.control([0x82, 0, 0, 0, 0x03, 0, 2, 0]), Err(HostError::Stall));
    // No SET_ADDRESS once configured, or out of range.
    assert_eq!(world.set_address(6), Err(HostError::Stall));
    world.set_configuration(0).unwrap();
    assert_eq!(world.control([0x80, 8, 0, 0, 0, 0, 1, 0]).unwrap(), [0]);
    assert_eq!(world.control([0x00, 5, 128, 0, 0, 0, 0, 0]), Err(HostError::Stall));
    // Requests nobody supports: remote wakeup isn't advertised, test modes aren't implemented, and there's no other speed.
    assert_eq!(world.control([0x00, 3, 1, 0, 0, 0, 0, 0]), Err(HostError::Stall));
    assert_eq!(world.control([0x00, 3, 2, 0, 0, 1, 0, 0]), Err(HostError::Stall));
    assert_eq!(world.get_descriptor(6, 0, 10), Err(HostError::Stall));
    assert_eq!(world.get_descriptor(7, 0, 64), Err(HostError::Stall));
    assert_eq!(world.control([0x40, 0x99, 0, 0, 0, 0, 0, 0]), Err(HostError::Stall));
    // And after every stall, the next request works.
    assert_eq!(world.get_descriptor(1, 0, 18).unwrap().len(), 18);
}

#[test]
fn a_stall_lasts_until_the_next_setup_on_either_direction() {
    let mut world = enumerated();
    assert_eq!(world.control([0xc0, 0x99, 0, 0, 0, 0, 8, 0]), Err(HostError::Stall));
    assert!(world.hw().is_stalled(EP0_OUT));
    assert_eq!(world.hw().control_token(9, EP0_OUT, fake::ControlStage::Status), Token::Stall);
    assert_eq!(world.get_descriptor(1, 0, 18).unwrap().len(), 18);
    assert!(!world.hw().is_stalled(EP0_OUT));
}

#[test]
fn a_request_with_out_data_stalls_before_any_data_moves() {
    let mut world = enumerated();
    // SET_ETHERNET_MULTICAST_FILTERS with a filter: Linux's f_ecm refuses these, and the descriptor advertises none.
    assert_eq!(world.control([0x21, 0x40, 1, 0, 0, 0, 6, 0]), Err(HostError::Stall));
    assert_eq!(world.get_descriptor(1, 0, 18).unwrap().len(), 18);
}

#[test]
fn a_known_request_with_out_data_is_refused_without_taking_effect() {
    let mut world = World::fresh();
    world.reset_bus();
    world.set_address(5).unwrap();
    assert_eq!(world.control([0x00, 9, 1, 0, 0, 0, 2, 0]), Err(HostError::Stall));
    assert_eq!(world.control([0x80, 8, 0, 0, 0, 0, 1, 0]).unwrap(), [0]);
    assert_eq!(world.control([0x00, 5, 6, 0, 0, 0, 2, 0]), Err(HostError::Stall));
    assert_eq!(world.get_descriptor(1, 0, 18).unwrap().len(), 18);
}

#[test]
fn a_late_completion_on_ep0_is_not_taken_for_a_new_setup() {
    let mut world = enumerated();
    world.get_descriptor(1, 0, 18).unwrap();
    world.hw().late_control_completion(EP0_OUT);
    world.hw().late_control_completion(EP0_IN);
    world.turn();
    assert!(!world.hw().endpoint_active(EP0_IN), "it replayed the last request");
    assert_eq!(world.get_descriptor(2, 0, 9).unwrap().len(), 9);
}

#[test]
fn a_new_setup_aborts_a_data_stage_the_host_never_read() {
    let mut world = enumerated();
    world.send_setup([0x80, 6, 0, 2, 0, 0, 255, 0]).unwrap();
    world.turn();
    // The host starts over. The controller finishes the unsent stage with SETUP_PENDING, and Linux answers with a stall.
    let before = world.hw().commands.len();
    assert_eq!(world.get_descriptor(1, 0, 18).unwrap().len(), 18);
    assert!(world.hw().commands[before..].contains(&(EP0_OUT as u8, DEPCMD_SETSTALL)));
    assert_eq!(world.get_descriptor(2, 0, 255).unwrap().len(), 80);
}

#[test]
fn a_new_setup_aborts_a_status_stage_that_never_ran() {
    let mut world = enumerated();
    // Two stages, then a new request before the status stage.
    world.send_setup([0x21, 0x43, 0, 0, 0, 0, 0, 0]).unwrap();
    world.turn();
    assert_eq!(world.get_descriptor(1, 0, 18).unwrap().len(), 18);
    // Three stages, read to the end.
    world.send_setup([0x80, 6, 0, 1, 0, 0, 18, 0]).unwrap();
    assert!(matches!(world.next_control_token(EP0_IN, fake::ControlStage::Data), Ok(Token::Data(_))));
    world.turn();
    assert_eq!(world.get_descriptor(2, 0, 9).unwrap().len(), 9);
}

#[test]
fn a_data_token_in_the_wrong_direction_stalls_the_transfer() {
    let mut world = enumerated();
    world.send_setup([0x80, 6, 0, 2, 0, 0, 255, 0]).unwrap();
    world.turn();
    assert_eq!(world.next_control_token(EP0_OUT, fake::ControlStage::Data), Ok(Token::Stall));
    assert!(!world.hw().endpoint_active(EP0_IN), "the data stage was ended");
    assert_eq!(world.get_descriptor(1, 0, 18).unwrap().len(), 18);
}

#[test]
fn the_host_hears_the_link_is_up_then_its_speed() {
    let mut world = enumerated();
    let connection = world.poll_notify().expect("NETWORK_CONNECTION");
    assert_eq!(connection, [0xa1, 0x00, 1, 0, 0, 0, 0, 0]);
    let speed = world.poll_notify().expect("CONNECTION_SPEED_CHANGE");
    assert_eq!(speed[..8], [0xa1, 0x2a, 0, 0, 0, 0, 8, 0]);
    assert_eq!(u32::from_le_bytes(speed[8..12].try_into().unwrap()), 480_000_000);
    assert_eq!(u32::from_le_bytes(speed[12..16].try_into().unwrap()), 480_000_000);
    assert_eq!(world.poll_notify(), None);
    // Each time the data interface opens.
    world.set_interface(1, 0).unwrap();
    world.set_interface(1, 1).unwrap();
    assert_eq!(world.poll_notify().unwrap()[1], 0x00);
    assert_eq!(world.poll_notify().unwrap()[1], 0x2a);
}

#[test]
fn frames_of_every_interesting_size_arrive_whole_from_a_host_that_sends_zero_length_packets() {
    let mut world = enumerated();
    world.netd_take();
    for (seed, length) in SIZES.into_iter().enumerate() {
        let frame = pattern(length, seed as u8);
        world.send_frame(&frame, Ending::ZeroLengthPacket).unwrap();
        assert_eq!(world.netd_frames(), [frame], "{length} bytes");
    }
    assert_eq!(world.driver.counters().received, SIZES.len() as u64);
    assert_eq!(world.driver.counters().receive_errors, 0);
}

#[test]
fn linuxs_padding_byte_stays_on_a_frame_as_a_harmless_trailer() {
    let mut world = enumerated();
    world.netd_take();
    let frame = pattern(1024, 7);
    world.send_frame(&frame, Ending::PadByte).unwrap();
    let mut with_pad = frame.clone();
    with_pad.push(0);
    assert_eq!(world.netd_frames(), [with_pad]);
    // A real 1025-byte frame looks identical, and must not lose its last byte.
    let frame = pattern(1025, 8);
    world.send_frame(&frame, Ending::PadByte).unwrap();
    assert_eq!(world.netd_frames(), [frame]);
}

#[test]
fn frames_of_every_interesting_size_reach_the_host_each_ended_by_a_short_packet() {
    let mut world = enumerated();
    for (seed, length) in SIZES.into_iter().enumerate() {
        let frame = pattern(length, seed as u8 + 40);
        world.netd_send(&frame);
        assert_eq!(world.receive_frame().unwrap(), frame, "{length} bytes");
    }
    assert_eq!(world.driver.counters().sent, SIZES.len() as u64);
}

#[test]
fn consecutive_whole_packet_frames_stay_separate() {
    let mut world = enumerated();
    let frames = [pattern(512, 1), pattern(1024, 2), pattern(512, 3)];
    for frame in &frames {
        world.netd_send(frame);
    }
    for frame in &frames {
        assert_eq!(&world.receive_frame().unwrap(), frame);
    }
    for frame in &frames {
        world.queue_frame(frame, Ending::ZeroLengthPacket);
    }
    world.turns(8);
    assert_eq!(world.netd_frames(), frames);
}

#[test]
fn hundreds_of_frames_wrap_both_rings_with_nothing_lost() {
    let mut world = enumerated();
    world.netd_take();
    for round in 0..300usize {
        let length = SIZES[round % SIZES.len()];
        let out = pattern(length, round as u8);
        world.send_frame(&out, Ending::ZeroLengthPacket).unwrap();
        assert_eq!(world.netd_frames(), [out]);
        let back = pattern(length, (round as u8).wrapping_add(90));
        world.netd_send(&back);
        assert_eq!(world.receive_frame().unwrap(), back);
    }
    let counters = world.driver.counters();
    assert_eq!((counters.received, counters.sent, counters.receive_errors, counters.send_errors), (300, 300, 0, 0));
}

#[test]
fn the_event_buffer_wraps_without_losing_an_event() {
    let mut world = enumerated();
    world.netd_take();
    for round in 0..1100usize {
        let frame = pattern(64, round as u8);
        world.send_frame(&frame, Ending::ZeroLengthPacket).unwrap();
        assert_eq!(world.netd_frames(), [frame]);
    }
    assert!(world.hw().event_wraps >= 1, "only {} events", world.hw().events_emitted);
    assert_eq!(world.hw().pending_events(), 0);
}

#[test]
fn a_full_event_buffer_is_read_in_bounded_batches() {
    let mut world = enumerated();
    world.netd_take();
    // The driver doesn't get a turn while events pile up: 1100 of them, more than the buffer holds.
    for _ in 0..1100 {
        world.hw().resume();
    }
    world.hw().suspend();
    while world.hw().pending_events() != 0 {
        world.turn();
    }
    assert_eq!(world.driver.link(), DOWN, "the event after the backlog arrived");
}

#[test]
fn when_netd_stops_reading_the_host_gets_naks_and_nothing_is_lost() {
    let mut world = enumerated();
    world.netd_take();
    world.pipe.capacity = Some(0);
    let frames: Vec<Vec<u8>> = (0..80).map(|index| pattern(1514, index)).collect();
    for frame in &frames {
        world.queue_frame(frame, Ending::ZeroLengthPacket);
    }
    world.turns(200);
    // 32 in the software queue, then the ring's 16 buffers, and then there's nowhere to put the rest.
    assert!(!world.out_queue.is_empty());
    assert!(world.hw().nak_count > 0);
    assert_eq!(world.driver.counters().receive_errors, 0);
    // Bounded: no more than the queue and the ring can be held.
    let received_before = world.driver.counters().received;
    assert!(received_before <= 32 + 16, "{received_before}");
    world.pipe.capacity = None;
    let mut delivered = Vec::new();
    for _ in 0..400 {
        world.turn();
        delivered.extend(world.netd_frames());
    }
    assert_eq!(delivered, frames);
    assert!(world.out_queue.is_empty());
}

#[test]
fn when_the_host_stops_reading_frames_stay_in_the_channel() {
    let mut world = enumerated();
    let frames: Vec<Vec<u8>> = (0..64).map(|index| pattern(600, index)).collect();
    for frame in &frames {
        world.netd_send(frame);
    }
    world.turns(50);
    // Of the ring's 16 lines, one stays free: the next frame could need two, and it can't be looked at without taking it.
    assert_eq!(world.pipe.from_netd.len(), frames.len() - 15);
    for frame in &frames {
        assert_eq!(&world.receive_frame().unwrap(), frame);
    }
    assert!(world.pipe.from_netd.is_empty());
}

#[test]
fn a_whole_packet_frame_waits_until_the_ring_has_room_for_its_zero_length_packet() {
    let mut world = enumerated();
    let frames: Vec<Vec<u8>> = (0..12).map(|index| pattern(512, index)).collect();
    for frame in &frames {
        world.netd_send(frame);
    }
    world.turns(30);
    // Two lines each: 8 frames fit, and one can't be left half queued.
    assert_eq!(world.pipe.from_netd.len(), frames.len() - 8);
    for frame in &frames {
        assert_eq!(&world.receive_frame().unwrap(), frame);
    }
}

#[test]
fn frames_that_cant_be_ethernet_are_dropped_and_the_next_one_arrives() {
    let mut world = enumerated();
    world.netd_take();
    world.queue_frame(&[1, 2, 3], Ending::ZeroLengthPacket);
    world.turns(3);
    assert_eq!(world.netd_frames(), Vec::<Vec<u8>>::new());
    // Longer than OETH can carry, though it fits a buffer.
    world.send_frame(&pattern(1515, 1), Ending::ZeroLengthPacket).unwrap();
    assert_eq!(world.netd_frames(), Vec::<Vec<u8>>::new());
    // Past the end of a buffer: everything up to the short packet is the one bad frame.
    world.send_frame(&pattern(5000, 2), Ending::ZeroLengthPacket).unwrap();
    assert_eq!(world.netd_frames(), Vec::<Vec<u8>>::new());
    assert_eq!(world.driver.counters().receive_errors, 5);
    let frame = pattern(100, 3);
    world.send_frame(&frame, Ending::ZeroLengthPacket).unwrap();
    assert_eq!(world.netd_frames(), [frame]);
}

#[test]
fn netd_sending_junk_stops_the_driver() {
    let mut world = enumerated();
    world.pipe.from_netd.push_back(vec![0; 8]);
    assert_eq!(world.try_turn(), Err(Error::BadPacket));
    assert!(!Error::BadPacket.is_recoverable());
}

#[test]
fn netd_closing_stops_the_driver_and_the_controller_lets_go_of_the_memory() {
    let mut world = enumerated();
    world.pipe.closed = true;
    assert_eq!(world.try_turn(), Err(Error::ChannelClosed));
    assert!(world.driver.stop());
    let mut hw = world.hw();
    assert!(hw.is_halted());
    assert_eq!(hw.event_buffer(), (0, 0));
    assert!(!hw.endpoint_enabled(BULK_IN));
    assert!(!hw.endpoint_active(BULK_OUT));
}

#[test]
fn a_disconnect_mid_transfer_reports_the_link_and_re_enumeration_works() {
    let mut world = enumerated();
    world.netd_take();
    // A frame half sent by the host, a frame queued for the host, and notifications not yet read.
    let partial = pattern(1024, 1);
    world.hw().out_token(9, BULK_OUT, &partial[..512]);
    world.netd_send(&pattern(1400, 2));
    world.turn();
    assert!(world.hw().endpoint_active(BULK_IN));
    world.hw().disconnect();
    world.turn();
    assert_eq!(links(&world.netd_take()), [DOWN]);
    {
        let hw = world.fake.borrow();
        assert!(!hw.endpoint_active(BULK_IN) && !hw.endpoint_active(BULK_OUT) && !hw.endpoint_active(NOTIFY_IN));
        assert!(!hw.endpoint_enabled(BULK_IN));
    }
    // Frames netd sends meanwhile go nowhere, and don't wedge it.
    world.netd_send(&pattern(100, 3));
    world.turn();
    assert!(world.pipe.from_netd.is_empty());
    assert_eq!(world.front.dropped, 1);
    // Plugged back in: everything from the top, with nothing left over.
    world.hw().attach();
    world.enumerate().unwrap();
    world.turn();
    assert_eq!(links(&world.netd_take()), [UP]);
    let frame = pattern(1514, 4);
    world.send_frame(&frame, Ending::ZeroLengthPacket).unwrap();
    assert_eq!(world.netd_frames(), [frame.clone()]);
    world.netd_send(&frame);
    assert_eq!(world.receive_frame().unwrap(), frame);
}

#[test]
fn a_frame_finishing_as_the_data_interface_reopens_is_dropped_cleanly() {
    let mut world = enumerated();
    world.netd_take();
    // Its TRB comes back in the same batch of events as the request that resets the ring, which still holds what the device wrote.
    assert_eq!(world.hw().out_token(9, BULK_OUT, &pattern(100, 1)), Token::Ack);
    world.hw().setup(9, [0x01, 11, 1, 0, 1, 0, 0, 0]);
    assert_eq!(world.next_control_token(EP0_IN, fake::ControlStage::Status), Ok(Token::Ack));
    world.turn();
    assert_eq!(world.netd_frames(), Vec::<Vec<u8>>::new());
    let frame = pattern(200, 2);
    world.send_frame(&frame, Ending::ZeroLengthPacket).unwrap();
    assert_eq!(world.netd_frames(), [frame]);
}

#[test]
fn netd_sees_no_frame_after_the_link_goes_down() {
    let mut world = enumerated();
    world.netd_take();
    world.netd_send(&pattern(100, 1));
    world.turn();
    // Both directions finish a frame and the host leaves, all before the driver's next look.
    assert_eq!(world.hw().out_token(9, BULK_OUT, &pattern(100, 2)), Token::Ack);
    assert!(matches!(world.hw().in_token(9, BULK_IN), Token::Data(_)));
    world.hw().disconnect();
    world.turn();
    assert_eq!(world.netd_take(), [Got::Link(DOWN)]);
    world.hw().attach();
    world.enumerate().unwrap();
    world.turn();
    assert_eq!(links(&world.netd_take()), [UP]);
    let frame = pattern(300, 3);
    world.send_frame(&frame, Ending::ZeroLengthPacket).unwrap();
    assert_eq!(world.netd_frames(), [frame.clone()]);
    world.netd_send(&frame);
    assert_eq!(world.receive_frame().unwrap(), frame);
}

#[test]
fn an_unplug_with_no_vbus_sense_looks_like_suspend_then_a_reset() {
    let mut world = enumerated();
    world.netd_take();
    world.netd_send(&pattern(1400, 1));
    world.turn();
    world.hw().suspend();
    world.turn();
    assert_eq!(links(&world.netd_take()), [DOWN]);
    // No disconnect event comes. The next thing the core hears is a new host's reset, with a transfer still active.
    assert!(world.hw().endpoint_active(BULK_IN));
    world.enumerate().unwrap();
    world.turn();
    assert_eq!(links(&world.netd_take()), [UP]);
    let frame = pattern(1024, 2);
    world.netd_send(&frame);
    assert_eq!(world.receive_frame().unwrap(), frame);
}

#[test]
fn a_host_suspending_and_resuming_keeps_the_configuration() {
    let mut world = enumerated();
    world.netd_take();
    world.hw().suspend();
    world.turn();
    assert_eq!(links(&world.netd_take()), [DOWN]);
    world.hw().resume();
    world.turn();
    assert_eq!(links(&world.netd_take()), [UP]);
    let frame = pattern(800, 1);
    world.send_frame(&frame, Ending::ZeroLengthPacket).unwrap();
    assert_eq!(world.netd_frames(), [frame]);
}

#[test]
fn only_u3_counts_as_suspended() {
    let mut world = enumerated();
    world.netd_take();
    // Early suspend, which comes and goes.
    world.hw().emit_suspend_state(5);
    world.turn();
    assert_eq!(world.driver.link(), UP);
}

#[test]
fn a_reset_in_each_stage_of_a_control_transfer_leaves_ep0_ready() {
    // After SETUP, with the data stage armed.
    let mut world = enumerated();
    world.send_setup([0x80, 6, 0, 2, 0, 0, 255, 0]).unwrap();
    world.turn();
    world.enumerate().unwrap();
    // After the data stage, waiting for status.
    let mut world = enumerated();
    world.send_setup([0x80, 6, 0, 1, 0, 0, 18, 0]).unwrap();
    assert!(matches!(world.next_control_token(EP0_IN, fake::ControlStage::Data), Ok(Token::Data(_))));
    world.turn();
    world.enumerate().unwrap();
    // A two-stage request, with no status stage yet.
    let mut world = enumerated();
    world.send_setup([0x21, 0x43, 0, 0, 0, 0, 0, 0]).unwrap();
    world.turn();
    world.enumerate().unwrap();
    // With the status TRB running.
    let mut world = enumerated();
    world.send_setup([0x21, 0x43, 0, 0, 0, 0, 0, 0]).unwrap();
    assert_eq!(world.hw().control_token(9, EP0_IN, fake::ControlStage::Status), Token::Nak);
    world.turn();
    assert!(world.hw().endpoint_active(EP0_IN));
    world.enumerate().unwrap();
    assert_eq!(world.get_descriptor(1, 0, 18).unwrap().len(), 18);
}

#[test]
fn a_bus_error_on_receive_loses_that_frame_and_no_others() {
    for leave_hwo in [false, true] {
        let mut world = enumerated();
        world.netd_take();
        world.hw().faults.bus_error = Some((BULK_OUT as u8, leave_hwo));
        world.send_frame(&pattern(100, 1), Ending::ZeroLengthPacket).unwrap();
        world.turn();
        assert_eq!(world.netd_frames(), Vec::<Vec<u8>>::new());
        assert_eq!(world.driver.counters().receive_errors, 1);
        let frame = pattern(200, 2);
        world.send_frame(&frame, Ending::ZeroLengthPacket).unwrap();
        assert_eq!(world.netd_frames(), [frame]);
        // Enough to bring the ring back past the line that failed.
        for round in 0..20 {
            let frame = pattern(70, round);
            world.send_frame(&frame, Ending::ZeroLengthPacket).unwrap();
            assert_eq!(world.netd_frames(), [frame]);
        }
    }
}

#[test]
fn bus_errors_on_frames_finishing_together_are_each_remembered() {
    let mut world = enumerated();
    world.netd_take();
    for frame in 0..2 {
        world.hw().faults.bus_error = Some((BULK_OUT as u8, false));
        assert_eq!(world.hw().out_token(9, BULK_OUT, &pattern(100, frame)), Token::Ack);
    }
    world.turn();
    assert_eq!(world.netd_frames(), Vec::<Vec<u8>>::new());
    assert_eq!(world.driver.counters().receive_errors, 2);
}

#[test]
fn a_bus_error_on_send_loses_that_frame_and_no_others() {
    for leave_hwo in [false, true] {
        let mut world = enumerated();
        world.hw().faults.bus_error = Some((BULK_IN as u8, leave_hwo));
        world.netd_send(&pattern(100, 1));
        let _ = world.receive_frame().unwrap();
        world.turn();
        assert_eq!(world.driver.counters().send_errors, 1);
        for round in 0..20 {
            let frame = pattern(90, round);
            world.netd_send(&frame);
            assert_eq!(world.receive_frame().unwrap(), frame);
        }
    }
}

#[test]
fn an_event_left_over_from_before_an_end_transfer_is_ignored() {
    let mut world = enumerated();
    world.netd_take();
    // The host reopens the interface while a completion is on its way, so it lands on the fresh ring.
    world.set_interface(1, 1).unwrap();
    world.hw().stale_completion(BULK_OUT);
    world.hw().stale_completion(BULK_IN);
    world.turn();
    assert_eq!(world.driver.counters().receive_errors, 0);
    let frame = pattern(600, 1);
    world.send_frame(&frame, Ending::ZeroLengthPacket).unwrap();
    assert_eq!(world.netd_frames(), [frame.clone()]);
    world.netd_send(&frame);
    assert_eq!(world.receive_frame().unwrap(), frame);
}

#[test]
fn clear_feature_halt_restarts_an_endpoint_whether_or_not_it_was_halted() {
    let mut world = enumerated();
    world.netd_take();
    for address in [0x01u8, 0x81, 0x82] {
        world.control([0x02, 1, 0, 0, address, 0, 0, 0]).unwrap();
    }
    let frame = pattern(1024, 1);
    world.send_frame(&frame, Ending::ZeroLengthPacket).unwrap();
    assert_eq!(world.netd_frames(), [frame.clone()]);
    world.netd_send(&frame);
    assert_eq!(world.receive_frame().unwrap(), frame);
    // Queued when the host clears it: gone, and counted, which TCP will notice.
    world.netd_send(&pattern(100, 2));
    world.turn();
    world.control([0x02, 1, 0, 0, 0x81, 0, 0, 0]).unwrap();
    assert_eq!(world.driver.counters().send_errors, 1);
    world.netd_send(&frame);
    assert_eq!(world.receive_frame().unwrap(), frame);
    // EP0 says yes without a command: the fake fails a Clear Stall there. Nonexistent endpoints stall.
    world.control([0x02, 1, 0, 0, 0x00, 0, 0, 0]).unwrap();
    assert_eq!(world.control([0x02, 1, 0, 0, 0x03, 0, 0, 0]), Err(HostError::Stall));
}

#[test]
fn set_feature_halt_stalls_an_endpoint_until_cleared() {
    let mut world = enumerated();
    world.netd_take();
    world.control([0x02, 3, 0, 0, 0x81, 0, 0, 0]).unwrap();
    assert!(world.hw().is_stalled(BULK_IN));
    assert_eq!(world.control([0x82, 0, 0, 0, 0x81, 0, 2, 0]).unwrap(), [1, 0]);
    // Frames wait in the channel rather than queue behind a stall.
    world.netd_send(&pattern(100, 1));
    world.turn();
    assert_eq!(world.pipe.from_netd.len(), 1);
    assert_eq!(world.hw().in_token(9, BULK_IN), Token::Stall);
    world.control([0x02, 1, 0, 0, 0x81, 0, 0, 0]).unwrap();
    assert!(!world.hw().is_stalled(BULK_IN));
    assert_eq!(world.control([0x82, 0, 0, 0, 0x81, 0, 2, 0]).unwrap(), [0, 0]);
    assert_eq!(world.receive_frame().unwrap(), pattern(100, 1));
    // Halting EP0 or an endpoint that isn't enabled is refused.
    assert_eq!(world.control([0x02, 3, 0, 0, 0x00, 0, 0, 0]), Err(HostError::Stall));
    assert_eq!(world.control([0x02, 3, 0, 0, 0x03, 0, 0, 0]), Err(HostError::Stall));
}

#[test]
fn a_halted_endpoint_can_be_disabled_by_a_reset() {
    let mut world = enumerated();
    world.netd_take();
    world.control([0x02, 3, 0, 0, 0x01, 0, 0, 0]).unwrap();
    // DEPCFG on a stalled endpoint is a violation, so the disable must have cleared it.
    world.enumerate().unwrap();
    let frame = pattern(100, 1);
    world.send_frame(&frame, Ending::ZeroLengthPacket).unwrap();
    assert_eq!(world.netd_frames().last(), Some(&frame));
}

#[test]
fn alternate_setting_zero_takes_the_link_down_and_setting_one_brings_it_back() {
    let mut world = enumerated();
    world.netd_take();
    world.netd_send(&pattern(1400, 1));
    world.turn();
    world.set_interface(1, 0).unwrap();
    world.turn();
    assert_eq!(links(&world.netd_take()), [DOWN]);
    assert_eq!(world.hw().in_token(9, BULK_IN), Token::Silence);
    assert_eq!(world.hw().out_token(9, BULK_OUT, &[0; 8]), Token::Silence);
    world.set_interface(1, 1).unwrap();
    world.turn();
    assert_eq!(links(&world.netd_take()), [UP]);
    let frame = pattern(600, 2);
    world.send_frame(&frame, Ending::ZeroLengthPacket).unwrap();
    assert_eq!(world.netd_frames(), [frame.clone()]);
    world.netd_send(&frame);
    assert_eq!(world.receive_frame().unwrap(), frame);
}

#[test]
fn set_configuration_again_resets_without_reallocating_and_zero_deconfigures() {
    let mut world = enumerated();
    world.netd_take();
    // Already configured: endpoints restart, and the fake fails a second DEPXFERCFG.
    world.set_configuration(1).unwrap();
    world.turn();
    assert_eq!(links(&world.netd_take()), [DOWN]);
    assert!(!world.hw().endpoint_enabled(BULK_IN));
    assert!(world.hw().endpoint_enabled(NOTIFY_IN));
    world.set_interface(1, 1).unwrap();
    world.turn();
    assert_eq!(links(&world.netd_take()), [UP]);
    // Back to the address state, and up again through a fresh DEPSTARTCFG.
    world.set_configuration(0).unwrap();
    world.turn();
    assert_eq!(links(&world.netd_take()), [DOWN]);
    assert!(!world.hw().endpoint_enabled(NOTIFY_IN));
    world.set_configuration(1).unwrap();
    world.set_interface(1, 1).unwrap();
    let frame = pattern(600, 2);
    world.send_frame(&frame, Ending::ZeroLengthPacket).unwrap();
    assert_eq!(world.netd_frames(), [frame]);
}

#[test]
fn a_full_speed_host_cant_configure_what_only_high_speed_can_carry() {
    let mut world = World::fresh();
    world.reset_bus();
    world.hw().set_full_speed();
    world.hw().bus_reset();
    world.turn();
    world.set_address(2).unwrap();
    assert_eq!(world.get_descriptor(1, 0, 18).unwrap().len(), 18);
    assert_eq!(world.set_configuration(1), Err(HostError::Stall));
}

#[test]
fn a_failing_command_is_an_error_a_restart_gets_past() {
    let mut world = enumerated();
    world.netd_take();
    // SET_INTERFACE's Start Transfer on bulk OUT reports no resource.
    world.hw().faults.failing_command = Some((BULK_OUT as u8, DEPCMD_STARTTRANSFER, 1));
    world.hw().setup(9, [0x01, 11, 1, 0, 1, 0, 0, 0]);
    let error = world.try_turn().unwrap_err();
    assert_eq!(error, Error::Command { ep: BULK_OUT as u8, command: DEPCMD_STARTTRANSFER, status: 1 });
    assert!(error.is_recoverable());
    world.driver.restart().unwrap();
    world.turn();
    assert_eq!(links(&world.netd_take()), [DOWN]);
    world.hw().attach();
    world.enumerate().unwrap();
    world.turn();
    assert_eq!(links(&world.netd_take()), [UP]);
}

#[test]
fn waits_are_bounded_when_the_hardware_never_answers() {
    assert_eq!(World::with(|hw| hw.faults.soft_reset_stuck = true).err(), Some(Error::SoftReset));
    assert_eq!(World::with(|hw| hw.phy_clock = false).err(), Some(Error::SoftReset));
    assert_eq!(World::with(|hw| hw.faults.run_stuck = true).err(), Some(Error::Run));
    assert_eq!(
        World::with(|hw| hw.faults.stuck_command = Some(DEPCMD_DEPSTARTCFG)).err(),
        Some(Error::CommandTimeout { ep: 0, command: DEPCMD_DEPSTARTCFG })
    );
    // A core that won't halt still gets soft reset, which is what would mend it.
    let mut world = World::with(|hw| {
        hw.left_running();
        hw.faults.halt_stuck = true;
    })
    .unwrap();
    world.hw().faults.halt_stuck = false;
    world.turn();
    assert!(world.hw().running());
}

#[test]
fn stop_is_bounded_and_says_so_when_the_core_wont_halt() {
    let mut world = enumerated();
    world.hw().faults.halt_stuck = true;
    assert!(!world.driver.stop());
    // The event buffer stays pointed at memory that must stay put.
    assert_ne!(world.hw().event_buffer().1, 0);
}

#[test]
fn a_command_timeout_during_traffic_comes_back_as_an_error() {
    let mut world = enumerated();
    world.hw().faults.stuck_command = Some(DEPCMD_SETSTALL);
    world.hw().setup(9, [0x80, 0x99, 0, 0, 0, 0, 8, 0]);
    assert_eq!(world.try_turn(), Err(Error::CommandTimeout { ep: 0, command: DEPCMD_SETSTALL }));
    world.hw().faults.stuck_command = None;
    world.driver.restart().unwrap();
    world.hw().attach();
    world.enumerate().unwrap();
}

#[test]
fn losing_events_or_an_impossible_count_makes_it_start_over() {
    let mut world = enumerated();
    world.hw().overflow();
    let error = world.try_turn().unwrap_err();
    assert_eq!(error, Error::EventOverflow);
    assert!(error.is_recoverable());
    world.driver.restart().unwrap();
    world.hw().attach();
    world.enumerate().unwrap();
    world.hw().faults.bad_event_count = true;
    assert_eq!(world.try_turn(), Err(Error::EventCount(0xfffc)));
    world.driver.restart().unwrap();
    world.hw().attach();
    world.enumerate().unwrap();
    let frame = pattern(100, 1);
    world.send_frame(&frame, Ending::ZeroLengthPacket).unwrap();
    assert_eq!(world.netd_frames().last(), Some(&frame));
}

#[test]
fn a_core_it_doesnt_recognise_isnt_touched_further() {
    let result = World::with(|hw| hw.snpsid(0x1234_0000));
    assert_eq!(result.err(), Some(Error::Identity(0x1234_0000)));
}

#[test]
fn it_takes_over_a_controller_the_bootloader_left_running() {
    let mut world = World::with(|hw| hw.left_running()).unwrap();
    // The stale events and the one raised on the way down were acknowledged, not read from memory that isn't ours.
    assert!(world.hw().halted_at_soft_reset);
    assert!(world.hw().event_buffer().0 >= fake::DMA_BASE);
    assert_eq!(world.hw().pending_events(), 0);
    assert_eq!(world.hw().phy_config() & GUSB2PHYCFG_SUSPHY, 0);
    assert_eq!(world.hw().pipe_config() & GUSB3PIPECTL_UX_EXIT_PX, 0);
    world.turn();
    assert_eq!(world.driver.link(), DOWN);
    // The address it had is gone with the soft reset, and it enumerates like a fresh one.
    world.enumerate().unwrap();
    world.turn();
    let frame = pattern(1514, 1);
    world.send_frame(&frame, Ending::ZeroLengthPacket).unwrap();
    assert_eq!(world.netd_frames().last(), Some(&frame));
    world.netd_send(&frame);
    assert_eq!(world.receive_frame().unwrap(), frame);
}

/// A full init's whole order, through `qcom`'s steps on the same fake: no core register before its clocks, no soft reset before the PHY.
#[test]
fn a_full_init_follows_power_up_attach_phy_start() {
    use dwc3d::qcom::{self, Clock, Rail, Reset, Soc};
    use std::cell::RefCell;
    use std::rc::Rc;

    struct Board {
        hw: Rc<RefCell<fake::Fake>>,
    }
    impl Soc for Board {
        fn rail_on(&mut self, _rail: Rail) -> Result<(), Error> {
            Ok(())
        }
        fn vote_interconnect(&mut self) -> Result<(), Error> {
            Ok(())
        }
        fn set_clock_rates(&mut self) -> Result<(), Error> {
            Ok(())
        }
        fn gdsc_on(&mut self) -> Result<(), Error> {
            Ok(())
        }
        fn reset(&mut self, _which: Reset, _asserted: bool) -> Result<(), Error> {
            Ok(())
        }
        fn clock_on(&mut self, clock: Clock) -> Result<(), Error> {
            match clock {
                Clock::Master => self.hw.borrow_mut().clocks_on = true,
                Clock::PhyCfgAhb => self.hw.borrow_mut().phy_clock = true,
                _ => {}
            }
            Ok(())
        }
        fn hstx_trim(&mut self) -> Option<u8> {
            None
        }
        fn delay_us(&mut self, _us: u32) {}
    }

    #[derive(Default)]
    struct Registers {
        values: std::collections::BTreeMap<u32, u32>,
    }
    impl dwc3d::Bus for Registers {
        fn read(&mut self, offset: u32) -> u32 {
            *self.values.get(&offset).unwrap_or(&0)
        }
        fn write(&mut self, offset: u32, value: u32) {
            self.values.insert(offset, value);
        }
        fn now_us(&mut self) -> u64 {
            0
        }
        fn delay_us(&mut self, _us: u32) {}
    }

    let memory = fake::Memory::new(layout::BYTES);
    let hw = Rc::new(RefCell::new(fake::Fake::new(memory.clone())));
    {
        let mut hw = hw.borrow_mut();
        hw.clocks_on = false;
        hw.phy_clock = false;
    }
    let mut board = Board { hw: hw.clone() };
    let mut qscratch = Registers::default();
    let mut phy = Registers::default();
    phy.values.insert(0x1a0, 1);
    qcom::power_up(&mut board, &mut qscratch).unwrap();
    let macs = dwc3d::descriptors::Macs::from_device(DEVICE_MAC).unwrap();
    let mut driver = dwc3d::gadget::Driver::attach(
        fake::FakeBus(hw.clone()),
        fake::Dma(memory.clone()),
        dwc3d::descriptors::Identity::new(macs),
    )
    .unwrap();
    qcom::phy_up(&mut board, &mut phy).unwrap();
    driver.start().unwrap();
    assert!(hw.borrow().running());
}

#[test]
#[should_panic(expected = "clocks off hangs the bus")]
fn the_fake_fails_a_core_read_with_the_clocks_off() {
    let _ = World::with(|hw| hw.clocks_on = false);
}

/// Each of these checks the fake, not the driver: take away a cache sync the driver relies on and the run must go wrong. If they
/// passed anyway, the passing tests above wouldn't mean what they say.
mod the_fake_notices {
    use super::*;

    #[test]
    fn a_missing_flush_of_a_control_trb() {
        let mut world = World::fresh();
        world.memory.drop_flushes.set(Some((layout::EP0_TRB, layout::EP0_TRB + 64)));
        assert_eq!(world.enumerate().unwrap_err(), HostError::Timeout);
    }

    #[test]
    fn a_missing_flush_of_a_receive_trb() {
        let mut world = World::fresh();
        world.memory.drop_flushes.set(Some((layout::RX_RING, layout::TX_RING)));
        world.enumerate().unwrap();
        world.turn();
        assert_eq!(world.send_frame(&pattern(100, 1), Ending::ZeroLengthPacket), Err(HostError::Timeout));
    }

    #[test]
    fn a_missing_flush_of_a_send_trb() {
        let mut world = enumerated();
        world.memory.drop_flushes.set(Some((layout::TX_RING, layout::RX_DATA)));
        world.netd_send(&pattern(100, 1));
        assert_eq!(world.receive_frame(), Err(HostError::Timeout));
    }

    #[test]
    fn a_missing_flush_of_a_descriptor_reply() {
        let mut world = World::fresh();
        world.reset_bus();
        world.memory.drop_flushes.set(Some((layout::EP0_DATA, layout::EP0_DATA + 64)));
        assert_eq!(world.get_descriptor(1, 0, 18).unwrap(), [0; 18]);
    }

    #[test]
    fn a_missing_flush_of_a_data_buffer() {
        let mut world = enumerated();
        world.memory.drop_flushes.set(Some((layout::TX_DATA, layout::BYTES)));
        let frame = pattern(600, 1);
        world.netd_send(&frame);
        assert_ne!(world.receive_frame().unwrap(), frame);
    }

    #[test]
    fn a_short_flush_of_a_data_buffer() {
        let mut world = enumerated();
        // Everything past the first line never reaches the device.
        world.memory.drop_flushes.set(Some((layout::TX_DATA + 64, layout::BYTES)));
        let frame = pattern(600, 1);
        world.netd_send(&frame);
        assert_ne!(world.receive_frame().unwrap(), frame);
    }

    #[test]
    #[should_panic(expected = "connect-done must set it")]
    fn a_missing_invalidate_of_an_event() {
        let mut world = World::fresh();
        world.memory.drop_invalidates.set(Some((layout::EVENTS, layout::EVENT_BYTES)));
        // Stale zeros read as nothing that matters, so EP0 never hears about connect-done.
        let _ = world.enumerate();
    }

    #[test]
    fn a_missing_invalidate_of_a_setup_packet() {
        let mut world = World::fresh();
        world.reset_bus();
        world.memory.drop_invalidates.set(Some((layout::EP0_SETUP, layout::EP0_SETUP + 64)));
        // An all-zero request reads as a GET_STATUS-shaped thing with nothing to answer, not the descriptor.
        assert!(world.get_descriptor(1, 0, 18).is_err());
    }

    #[test]
    fn a_missing_invalidate_of_a_finished_trb() {
        // It reads its own stale copy, HWO still set, takes the event for a stale one, and the frame never arrives.
        let mut world = enumerated();
        world.netd_take();
        world.memory.drop_invalidates.set(Some((layout::RX_RING, layout::TX_RING)));
        world.send_frame(&pattern(100, 1), Ending::ZeroLengthPacket).unwrap();
        world.turns(4);
        assert_eq!(world.netd_frames(), Vec::<Vec<u8>>::new());
    }

    #[test]
    fn a_missing_invalidate_of_received_data() {
        let mut world = enumerated();
        world.netd_take();
        world.memory.drop_invalidates.set(Some((layout::RX_DATA, layout::TX_DATA)));
        let frame = pattern(600, 1);
        world.send_frame(&frame, Ending::ZeroLengthPacket).unwrap();
        assert_ne!(world.netd_frames(), [frame]);
    }

    #[test]
    #[should_panic(expected = "holds a TRB the device owns")]
    fn the_cpu_writing_a_line_the_device_owns() {
        use dma_memory::DmaMemory;
        let mut world = enumerated();
        world.turn();
        // A receive buffer's TRB is with the controller, so its line is the controller's.
        fake::Dma(world.memory.clone()).write(layout::RX_RING + 32, &[1]);
    }

    #[test]
    #[should_panic(expected = "while the CPU holds it dirty")]
    fn the_device_writing_a_line_the_cpu_has_dirty() {
        use dma_memory::DmaMemory;
        let memory = fake::Memory::new(256);
        fake::Dma(memory.clone()).write(64, &[1]);
        memory.device_write(70, &[2]);
    }

    #[test]
    #[should_panic(expected = "without invalidating")]
    fn the_cpu_overwriting_what_the_device_wrote_unread() {
        use dma_memory::DmaMemory;
        let memory = fake::Memory::new(256);
        memory.device_write(70, &[2]);
        fake::Dma(memory).write(64, &[1]);
    }

    #[test]
    #[should_panic(expected = "End Transfer finished")]
    fn a_command_too_soon_after_end_transfer() {
        let world = enumerated();
        let mut bus = fake::FakeBus(world.fake.clone());
        use dwc3d::Bus;
        let index = world.hw().endpoint_index(BULK_IN);
        bus.write(depcmd(BULK_IN as u8), DEPCMD_ENDTRANSFER | DEPCMD_HIPRI_FORCERM | DEPCMD_CMDACT | index << DEPCMD_PARAM_SHIFT);
        bus.write(depcmd(BULK_IN as u8), DEPCMD_CLEARSTALL | DEPCMD_CMDACT);
    }
}
