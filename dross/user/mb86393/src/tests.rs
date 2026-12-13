use crate::capture::{self, Frames, SIZES, Session};
use crate::chip::{Bus, Chip, LOADED, MICROCODE_BASE, control};
use crate::frame::{Assembler, Lanes, Order};
use crate::mailbox::{self, Mailbox, Packet};
use crate::model::{Model, picture};
use crate::module::{self, Spic};
use crate::{Fault, microcode_known};
use std::vec::Vec;

/// A stand-in for the microcode: "MB86", then a counting pattern.
fn microcode(bytes: usize) -> Vec<u8> {
    let mut code = b"MB86".to_vec();
    code.extend((4..bytes).map(|i| (i * 7 + 3) as u8));
    code
}

fn booted() -> (Chip<Model>, Mailbox) {
    let mut chip = Chip::new(Model::new());
    chip.boot(&microcode(4096)).expect("boots");
    (chip, Mailbox::default())
}

#[test]
fn boot_loads_big_endian_words_releases_the_resets_and_starts_the_firmware() {
    let code = microcode(4096);
    let mut chip = Chip::new(Model::new());
    let took = chip.boot(&code).unwrap();
    assert!((300..=400).contains(&took), "the model's firmware starts 300 ms after the doorbell, read every 100 ms: {took}");
    let model = &chip.bus;
    assert!(model.running);
    for index in [1usize, 2, 1000, 1023] {
        let expected = u32::from_be_bytes(code[index * 4..index * 4 + 4].try_into().unwrap());
        assert_eq!(model.word(MICROCODE_BASE + index as u32 * 4), expected, "word {index}");
    }
    assert_eq!(model.gpio >> 24, 0xc8, "every reset released");
    assert_eq!(model.gpio & 0xffff, 0xbeba, "XP's outputs: decoder and tuner off");
    assert_eq!(model.enable, control::INTERRUPTS);
    assert_eq!(model.dma_control | 8, 0x709, "the DMA engine reset as XP leaves it");
}

#[test]
fn a_microcode_without_its_signature_is_never_started() {
    let mut code = microcode(64);
    code[..4].copy_from_slice(b"XXXX");
    let mut chip = Chip::new(Model::new());
    assert_eq!(chip.boot(&code), Err(Fault::NotLoaded { read: u32::from_be_bytes(*b"XXXX") }));
    assert!(!chip.bus.running);
    assert_eq!(chip.bus.enable, 0, "no interrupts from a chip that isn't running");
}

#[test]
fn a_firmware_that_never_starts_is_given_ten_seconds() {
    let mut chip = Chip::new(Model::new());
    // Held in reset after the load: the doorbell starts nothing.
    let code = microcode(64);
    chip.reset();
    chip.load(&code);
    chip.bus.gpio = 0;
    chip.write(crate::chip::window::TO_CHIP, 1);
    let started = chip.bus.now;
    let found = chip.poll(10_000_000, 100_000, |chip| (chip.read(crate::chip::window::APERTURE) == !LOADED).then_some(()));
    assert!(found.is_none());
    assert!(chip.bus.now - started >= 10_000_000);
}

#[test]
fn failed_window_accesses_are_tried_again() {
    let mut chip = Chip::new(Model::new());
    chip.bus.failures = 3;
    chip.boot(&microcode(256)).unwrap();
    assert_eq!(chip.window_errors, 3);
    assert_eq!(chip.bus.status & control::WINDOW_ERROR, 0, "each failure cleared");
}

#[test]
fn power_down_holds_the_chip_in_reset_with_interrupts_off() {
    let (mut chip, _) = booted();
    chip.power_down();
    assert_eq!(chip.bus.gpio >> 24, 0);
    assert_eq!(chip.bus.enable, 0);
    assert!(!chip.bus.running);
}

#[test]
fn packets_are_big_endian_dwords_with_the_number_twice() {
    let mut packet = Packet::new(0x04, 0x00, &[0x02, 0x27, 0, 0, 2, 0x80]);
    packet.sequence = 9;
    let mut words = [0u32; 10];
    let count = packet.encode(&mut words);
    assert_eq!(&words[..count], &[0x0400_0109, 0x0900_0602, 0x2700_0002, 0x8000_0000]);
    let mut idle = Packet::new(0x01, 0x01, &[]);
    idle.sequence = 3;
    assert_eq!(idle.encode(&mut words), 1);
    assert_eq!(words[0], 0x0101_0003);
}

#[test]
fn the_camera_inputs_settings_reach_the_firmware_numbered_in_turn() {
    let (mut chip, mut mailbox) = booted();
    capture::prepare(&mut chip, &mut mailbox).unwrap();
    let model = &chip.bus;
    for (name, value) in capture::CAMERA_INPUT {
        assert_eq!(model.parameters.get(&name), Some(&value), "parameter {name:#06x}");
    }
    assert_eq!(model.commands[0].kind, 0x01, "the idle command first");
    let numbers: Vec<u8> = model.commands.iter().map(|c| c.sequence).collect();
    assert_eq!(numbers, (0..numbers.len() as u8).collect::<Vec<_>>());
    assert_eq!(model.overruns, 0, "no command while the last was in hand");
    assert_eq!(model.busy, 0);
}

#[test]
fn the_decoder_reads_as_a_saa7115() {
    let (mut chip, mut mailbox) = booted();
    chip.decoder_power(true);
    assert_ne!(chip.bus.gpio & control::DECODER_POWER, 0);
    assert_eq!(mailbox::decoder_identity(&mut mailbox, &mut chip), Ok(mailbox::SAA7115));
    chip.decoder_power(false);
    assert_eq!(chip.bus.gpio & control::DECODER_POWER, 0);
}

#[test]
fn a_message_sent_unasked_is_acknowledged_with_its_number() {
    let (mut chip, mut mailbox) = booted();
    let mut message = Packet::new(0x15, 0x00, &[]);
    message.sequence = 0x40;
    chip.bus.unasked = Some(message);
    mailbox.set(&mut chip, 0x0100, 1).unwrap();
    let acknowledgement = chip.bus.commands.iter().find(|c| c.kind == 0xf1).expect("acknowledged");
    assert_eq!((acknowledgement.sequence, acknowledgement.length), (0x40, 0));
    assert_eq!(mailbox.unasked, 1);
    assert_eq!(chip.bus.parameters.get(&0x0100), Some(&1), "and the command still answered");
}

#[test]
fn a_message_that_holds_busy_is_acknowledged_while_the_command_waits() {
    let (mut chip, mut mailbox) = booted();
    let mut message = Packet::new(0x15, 0x00, &[]);
    message.sequence = 0x21;
    chip.bus.message_holding_busy(message, 5_000);
    let started = chip.bus.now;
    mailbox.set(&mut chip, 0x0100, 1).expect("the command goes once the message is acknowledged");
    assert!(chip.bus.now - started < 100_000, "{} us", chip.bus.now - started);
    let acknowledgement = chip.bus.commands.iter().position(|c| c.kind == 0xf1).expect("acknowledged");
    let command = chip.bus.commands.iter().position(|c| c.kind == 0x04).expect("sent");
    assert!(acknowledgement < command, "acknowledged before the command, as XP's message DPC would");
    assert_eq!(chip.bus.commands[acknowledgement].sequence, 0x21);
    assert_eq!((mailbox.unasked, chip.bus.overruns), (1, 0));
}

#[test]
fn a_command_that_finds_busy_set_for_three_seconds_is_dropped_and_busy_cleared() {
    let (mut chip, mut mailbox) = booted();
    chip.bus.busy = 1;
    let started = chip.bus.now;
    assert_eq!(mailbox.set(&mut chip, 0x0100, 1), Err(Fault::MailboxBusy));
    let took = chip.bus.now - started;
    assert!((3_000_000..3_100_000).contains(&took), "{took} us");
    assert_eq!(chip.bus.busy, 0, "written zero, as XP does when its command timer ends");
    assert!(chip.bus.parameters.get(&0x0100).is_none(), "the command was never sent");
    mailbox.set(&mut chip, 0x0105, 0).expect("the next command goes");
    assert_eq!(mailbox.counts.busy_timeouts, 1);
    assert_eq!(mailbox.counts.answered, 1);
}

#[test]
fn a_trace_keeps_each_step_of_an_exchange_and_what_the_registers_did() {
    use mailbox::{Event, Trace};
    let (mut chip, mut mailbox) = booted();
    mailbox.trace = Some(Trace::new(chip.bus.now));
    mailbox.watch(&mut chip, 3_000);
    mailbox.set(&mut chip, 0x0100, 1).unwrap();
    chip.bus.busy = 1;
    assert_eq!(mailbox.set(&mut chip, 0x0105, 0), Err(Fault::MailboxBusy));
    let trace = mailbox.trace.as_ref().unwrap();
    let events: Vec<(u32, Event)> = trace.records.iter().map(|r| (r.exchange, r.event)).collect();
    let steps: Vec<(u32, &str)> = events.iter().map(|(x, e)| (*x, match e {
        Event::Seen(_) => "seen",
        Event::Sent(_) => "sent",
        Event::Answer(_) => "answer",
        Event::Released => "released",
        Event::BusyTimeout => "timeout",
        _ => "other",
    })).collect();
    assert_eq!(steps.first(), Some(&(0, "seen")), "the watch's first look");
    let first: Vec<&str> = steps.iter().filter(|(x, s)| *x == 1 && *s != "seen").map(|(_, s)| *s).collect();
    assert_eq!(first, ["sent", "answer", "released"]);
    let second: Vec<&str> = steps.iter().filter(|(x, s)| *x == 2 && *s != "seen").map(|(_, s)| *s).collect();
    assert_eq!(second, ["timeout", "released"]);
    assert!(events.iter().any(|(x, e)| *x == 2 && matches!(e, Event::Seen(r) if r.busy == Some((1, false)))), "busy seen set");
    assert!(matches!(events.iter().find(|(_, e)| matches!(e, Event::Sent(_))), Some((1, Event::Sent(0x0400_0100)))));
    assert!(matches!(events.last(), Some((2, Event::Released))));
}

#[test]
fn busy_is_read_only_to_take_the_mailbox() {
    use mailbox::Trace;
    let (mut chip, mut mailbox) = booted();
    // A kit's trace and watch read the registers around every exchange: none of it may take the mailbox.
    mailbox.trace = Some(Trace::new(chip.bus.now));
    mailbox.watch(&mut chip, 3_000);
    let started = chip.bus.now;
    capture::prepare(&mut chip, &mut mailbox).expect("idle and every setting answered");
    mailbox::decoder_identity(&mut mailbox, &mut chip).expect("the decoder's identity read");
    assert!(chip.bus.now - started < 1_000_000, "no command waited out busy: {} us", chip.bus.now - started);
    assert_eq!((mailbox.counts.busy_timeouts, chip.bus.overruns), (0, 0));
    assert_eq!(chip.bus.busy, 0, "freed after the last answer");
}

#[test]
fn a_busy_pair_shows_whether_a_read_takes_the_mailbox() {
    let (mut chip, _) = booted();
    let pair = mailbox::busy_pair(&mut chip);
    assert_eq!((pair.first, pair.second), ((0, false), (1, false)));
    assert_eq!(chip.bus.busy, 0, "written zero after");
    chip.bus.taken_by_read = false;
    chip.bus.busy = 1;
    let pair = mailbox::busy_pair(&mut chip);
    assert_eq!((pair.first, pair.second), ((1, false), (1, false)), "a firmware that holds it reads set both times");
}

#[test]
fn a_refused_command_says_why() {
    let (mut chip, mut mailbox) = booted();
    chip.bus.refuse = Some((0x90, 0x1234));
    assert_eq!(mailbox.command(&mut chip, mailbox::command::RAW_START), Err(Fault::Refused { command: 0x90, error: 0x1234 }));
    assert_eq!(chip.bus.busy, 0, "the next command may go");
}

#[test]
fn an_unanswered_command_gives_up_after_a_second() {
    let (mut chip, mut mailbox) = booted();
    chip.bus.mute = true;
    let started = chip.bus.now;
    assert!(matches!(mailbox.set(&mut chip, 0x0100, 1), Err(Fault::NoAnswer { command: 0x04, .. })));
    let took = chip.bus.now - started;
    assert!((1_000_000..1_100_000).contains(&took), "{took} us");
    assert_eq!(chip.bus.busy, 0);
}

#[test]
fn a_stop_ends_long_waits() {
    let (mut chip, mut mailbox) = booted();
    chip.bus.mute = true;
    chip.bus.stopping = true;
    let started = chip.bus.now;
    assert!(mailbox.set(&mut chip, 0x0100, 1).is_err());
    assert!(chip.bus.now - started < 10_000);
}

/// A YUY2 stream of `frames` frames of the model's picture.
fn stream(width: usize, height: usize, frames: u64) -> Vec<u8> {
    (0..frames).flat_map(|f| (0..width * height * 2).map(move |i| picture(width, height, f, i))).collect()
}

/// NV12 the slow way, for comparison.
fn reference(raw: &[u8], width: usize, height: usize, order: Order) -> Vec<u8> {
    let (y, cb, cr) = match order {
        Order::Yuyv => ([0, 2], 1, 3),
        Order::Uyvy => ([1, 3], 0, 2),
    };
    let mut out = vec![0u8; width * height * 3 / 2];
    for row in 0..height {
        for x in 0..width {
            let group = row * width * 2 + x / 2 * 4;
            out[row * width + x] = raw[group + y[x % 2]];
        }
    }
    for row in 0..height / 2 {
        for pair in 0..width / 2 {
            let (top, bottom) = ((2 * row) * width * 2 + pair * 4, (2 * row + 1) * width * 2 + pair * 4);
            let mean = |lane: usize| ((raw[top + lane] as u16 + raw[bottom + lane] as u16 + 1) / 2) as u8;
            out[width * height + row * width + pair * 2] = mean(cb);
            out[width * height + row * width + pair * 2 + 1] = mean(cr);
        }
    }
    out
}

#[test]
fn nv12_comes_out_the_same_however_the_stream_is_split() {
    let (width, height) = (16, 6);
    let raw = stream(width, height, 2);
    for order in [Order::Yuyv, Order::Uyvy] {
        for piece in [1, 3, 4, 5, 7, 64, 1000] {
            let mut assembler = Assembler::new(width, height, order);
            let mut frames = [vec![0u8; assembler.frame_bytes()], vec![0u8; assembler.frame_bytes()]];
            let mut done = 0;
            for chunk in raw.chunks(piece) {
                let mut data = chunk;
                while !data.is_empty() {
                    match assembler.feed(data, Some(&mut frames[done.min(1)])) {
                        Some(used) => {
                            done += 1;
                            data = &data[used..];
                        }
                        None => break,
                    }
                }
            }
            assert_eq!(done, 2, "pieces of {piece}");
            let frame_raw = width * height * 2;
            assert_eq!(frames[0], reference(&raw[..frame_raw], width, height, order), "{order:?}, pieces of {piece}");
            assert_eq!(frames[1], reference(&raw[frame_raw..], width, height, order), "{order:?}, pieces of {piece}");
        }
    }
}

#[test]
fn the_lanes_say_which_bytes_carry_luma() {
    let raw = stream(64, 16, 1);
    let mut lanes = Lanes::default();
    lanes.add(&raw);
    assert_eq!(lanes.suggests(), Some(Order::Yuyv));
    let swapped: Vec<u8> = raw.chunks(2).flat_map(|pair| [pair[1], pair[0]]).collect();
    let mut lanes = Lanes::default();
    lanes.add(&swapped);
    assert_eq!(lanes.suggests(), Some(Order::Uyvy));
    assert_eq!(Lanes::default().suggests(), None);
}

#[test]
fn the_newest_frame_is_taken_and_a_frame_without_a_buffer_is_dropped_whole() {
    let mut assembler = Assembler::new(2, 2, Order::Yuyv);
    let mut buffers = [vec![0u8; 6], vec![0u8; 6]];
    let mut frames = Frames::new(2);
    // Frame 1 into buffer 0, frame 2 into buffer 1 (replacing 1 as the newest), frame 3 into buffer 0.
    frames.take_stream(&mut assembler, &[10, 128, 11, 128, 12, 128, 13, 128], &mut buffers, 1);
    frames.take_stream(&mut assembler, &[20, 128, 21, 128, 22, 128, 23, 128], &mut buffers, 2);
    let (buffer, sequence, at) = frames.take().unwrap();
    assert_eq!((sequence, at, buffers[buffer][0]), (2, 2, 20));
    assert_eq!(frames.replaced, 1);
    assert!(frames.take().is_none(), "nothing newer");
    // Buffer `buffer` is held; the other fills with frame 3, then frame 4 has nowhere to go until a release.
    frames.take_stream(&mut assembler, &[30, 128, 31, 128, 32, 128, 33, 128, 40, 128, 41, 128], &mut buffers, 3);
    let (other, sequence, _) = frames.take().unwrap();
    assert_eq!((sequence, buffers[other][0]), (3, 30));
    frames.release(buffer);
    // Frame 4 started without a buffer: it stays dropped even though one is free now.
    frames.take_stream(&mut assembler, &[42, 128, 43, 128], &mut buffers, 4);
    assert_eq!((frames.dropped, frames.sequence), (1, 4));
    assert!(frames.take().is_none());
    frames.take_stream(&mut assembler, &[50, 128, 51, 128, 52, 128, 53, 128], &mut buffers, 5);
    let (_, sequence, _) = frames.take().unwrap();
    assert_eq!(sequence, 5);
}

/// Runs the driver's loop on the model until `frames` frames are taken (each released at once), checking each.
fn capture(chip: &mut Chip<Model>, mailbox: &mut Mailbox, size: usize, frames: usize) -> Session {
    let size = SIZES[size];
    let (width, height) = (size.width as usize, size.height as usize);
    let mut session = Session::start(chip, mailbox, size, None).unwrap();
    let mut assembler = Assembler::new(width, height, Order::Yuyv);
    let mut buffers: Vec<Vec<u8>> = (0..3).map(|_| vec![0u8; assembler.frame_bytes()]).collect();
    let mut ring = Frames::new(3);
    let mut taken = 0;
    while taken < frames {
        let deadline = session.deadline_us();
        chip.bus.wait(deadline);
        chip.service();
        mailbox.service(chip);
        if let Some(index) = session.pump(chip).unwrap() {
            let now = chip.bus.now;
            ring.take_stream(&mut assembler, chip.bus.chunk(index), &mut buffers, now * 1_000);
        }
        if let Some((buffer, sequence, _)) = ring.take() {
            let frame = &buffers[buffer];
            let index = sequence - 1;
            for (x, row) in [(0, 0), (5, 3), (width - 1, height - 1), (width / 2, height / 2)] {
                assert_eq!(frame[row * width + x], picture(width, height, index, row * width * 2 + x * 2), "frame {sequence} at {x},{row}");
            }
            ring.release(buffer);
            taken += 1;
        }
    }
    assert_eq!(ring.dropped, 0);
    session
}

#[test]
fn a_capture_streams_whole_frames_and_stops_with_the_dma_engine_idle() {
    let (mut chip, mut mailbox) = booted();
    capture::prepare(&mut chip, &mut mailbox).unwrap();
    for size in [0, 1] {
        let session = capture(&mut chip, &mut mailbox, size, 4);
        assert_eq!(chip.bus.parameters.get(&0x040b), Some(&SIZES[size].raw_mode));
        assert!(session.chunks >= 4 * (SIZES[size].width * SIZES[size].height * 2 / 0x1_0000) as u64);
        session.stop(&mut chip, &mut mailbox).unwrap();
        assert!(!chip.bus.capturing, "the firmware was told to stop");
        assert_eq!(chip.bus.dma_control & 3, 0, "no transfer under way");
        assert!(chip.bus.dma_due.is_none());
    }
    assert_eq!(chip.bus.overruns, 0);
}

#[test]
fn a_capture_restarted_soon_waits_out_half_a_second() {
    let (mut chip, mut mailbox) = booted();
    let started = chip.bus.now;
    let session = Session::start(&mut chip, &mut mailbox, SIZES[0], Some(100_000)).unwrap();
    assert!(chip.bus.now - started >= 400_000);
    session.stop(&mut chip, &mut mailbox).unwrap();
}

#[test]
fn a_transfer_that_never_ends_is_an_error() {
    let (mut chip, mut mailbox) = booted();
    let mut session = Session::start(&mut chip, &mut mailbox, SIZES[0], None).unwrap();
    chip.bus.dma_due = None;
    chip.bus.wait(session.deadline_us() + 1);
    chip.service();
    assert_eq!(session.pump(&mut chip), Err(Fault::DmaTimeout));
    assert_eq!(chip.dma_reset() & 3, 0);
}

/// A SPIC that answers as the camera module might: on after `powers_after` polls, ready after `ready_after` reads.
struct FakeSpic {
    calls: Vec<(u8, u8, Option<u8>)>,
    slept: u32,
    stopping: bool,
    powers_after: u32,
    ready_after: u32,
    registers: [u8; 0x11],
}

impl FakeSpic {
    fn new(powers_after: u32, ready_after: u32) -> Self {
        let mut registers = [0u8; 0x11];
        registers[module::register::AGC as usize] = 0xc5;
        Self { calls: Vec::new(), slept: 0, stopping: false, powers_after, ready_after, registers }
    }
}

impl Spic for FakeSpic {
    fn call2(&mut self, command: u8, argument: u8) -> Result<u8, Fault> {
        self.calls.push((command, argument, None));
        Ok(match (command, argument) {
            (0x92, 0) => {
                let polls = self.calls.iter().filter(|c| c.0 == 0x92).count() as u32;
                (polls > self.powers_after) as u8
            }
            (0x8f, 7) => {
                let reads = self.calls.iter().filter(|c| c.0 == 0x8f && c.1 == 7).count() as u32;
                if reads > self.ready_after { 0x02 | 0x04 } else { 0 }
            }
            (0x8f, register) => self.registers[register as usize],
            _ => 0,
        })
    }
    fn call3(&mut self, command: u8, argument: u8, value: u8) -> Result<u8, Fault> {
        self.calls.push((command, argument, Some(value)));
        if command == 0x90 {
            self.registers[argument as usize] = value;
        }
        Ok(0)
    }
    fn pause(&mut self, ms: u32) -> bool {
        self.slept += ms;
        !self.stopping
    }
}

#[test]
fn the_module_comes_on_as_xp_brings_it() {
    let mut spic = FakeSpic::new(3, 2);
    let module = module::power_on(&mut spic).unwrap();
    assert_eq!(module.powered_ms, Some(300));
    assert_eq!(module.ready_ms, Some(50));
    assert_eq!(spic.calls[0], (0x91, 1, None));
    assert!(spic.calls.contains(&(0x90, 0x10, Some(0x5a))));
    for (register, value) in [(0, 32), (1, 32), (2, 32), (3, 32), (4, 32), (5, 48)] {
        assert!(spic.calls.contains(&(0x90, register, Some(value))), "register {register}");
    }
    assert_eq!(spic.registers[module::register::AGC as usize], 0xc0, "AGC keeps its top two bits");
    assert_eq!(module.refused, 0);
    assert!(spic.slept >= 350);
    module::power_off(&mut spic).unwrap();
    assert_eq!(spic.calls.last(), Some(&(0x91, 0, None)));
}

#[test]
fn a_module_that_never_says_ready_is_left_alone() {
    let mut spic = FakeSpic::new(0, u32::MAX);
    let module = module::power_on(&mut spic).unwrap();
    assert_eq!(module.ready_ms, None);
    assert!(!spic.calls.iter().any(|c| c.0 == 0x90), "nothing written to a module that isn't ready");
    let mut spic = FakeSpic::new(u32::MAX, 0);
    let module = module::power_on(&mut spic).unwrap();
    assert_eq!(module.powered_ms, None, "XP carries on without the power bit");
    assert_eq!(module.ready_ms, Some(0));
    let mut spic = FakeSpic::new(u32::MAX, u32::MAX);
    spic.stopping = true;
    assert_eq!(module::power_on(&mut spic), Err(Fault::Stopped));
}

#[test]
fn only_the_known_microcode_is_known() {
    let (known, digest) = microcode_known(&microcode(crate::MICROCODE_BYTES));
    assert!(!known);
    assert_ne!(digest, crate::MICROCODE_SHA256);
}

#[test]
fn nv12_colours_are_bt601_video_range() {
    use crate::frame::rgb;
    assert_eq!(rgb(16, 128, 128), [0, 0, 0]);
    assert_eq!(rgb(235, 128, 128), [255, 255, 255]);
    assert_eq!(rgb(126, 128, 128), [128, 128, 128]);
    let near = |got: [u8; 3], want: [u8; 3]| got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= 2);
    assert!(near(rgb(81, 90, 240), [255, 0, 0]), "{:?}", rgb(81, 90, 240));
    assert!(near(rgb(145, 54, 34), [0, 255, 0]), "{:?}", rgb(145, 54, 34));
    assert!(near(rgb(41, 240, 110), [0, 0, 255]), "{:?}", rgb(41, 240, 110));
}

#[test]
fn a_picture_of_a_frame_scales_it_and_shows_the_other_order_too() {
    use crate::frame::{View, picture_row};
    // A stream that is really UYVY (Cb Y0 Cr Y1), taken as YUY2: luma rises across, chroma stays grey.
    let (width, height) = (8, 4);
    let luma = |x: usize, y: usize| (32 + x * 16 + (y / 2) * 8) as u8;
    let mut raw = Vec::new();
    for y in 0..height {
        for x in (0..width).step_by(2) {
            raw.extend_from_slice(&[128, luma(x, y), 128, luma(x + 1, y)]);
        }
    }
    let mut assembler = Assembler::new(width, height, Order::Yuyv);
    let mut frame = vec![0u8; assembler.frame_bytes()];
    assert_eq!(assembler.feed(&raw, Some(&mut frame)), Some(raw.len()));
    let mut row = vec![0u32; width * 2];
    for y in 0..height * 2 {
        picture_row(&frame, width, height, View::OtherOrder, width * 2, height * 2, y, false, &mut row);
        for x in 0..width * 2 {
            let grey = luma(x / 2, y / 2) as u32;
            assert_eq!(row[x], grey << 16 | grey << 8 | grey, "other order at {x},{y}");
        }
    }
    // In colour, the frame as made: its luma is the stream's 128s, and its chroma what were luma bytes.
    picture_row(&frame, width, height, View::Colour, width, height, 0, false, &mut row);
    let [r, g, b] = crate::frame::rgb(128, luma(0, 0), luma(1, 0));
    assert_eq!(row[0], (r as u32) << 16 | (g as u32) << 8 | b as u32);
    picture_row(&frame, width, height, View::Colour, width, height, 0, true, &mut row);
    assert_eq!(row[0], (b as u32) << 16 | (g as u32) << 8 | r as u32, "red low for an `rgb` display");
}
