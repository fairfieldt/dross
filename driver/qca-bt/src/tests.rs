use alloc::vec;
use alloc::vec::Vec;

use crate::fake::{self, FakePort, Knobs, Record};
use crate::h4::{self, IbsByte, Item, PacketType, Receiver, RxError};
use crate::ibs::{self, Ibs, Rx, Tx};
use crate::link::Link;
use crate::port::{Line, Port};
use crate::startup::{self, Config, Error, Shutdown, ShutdownReport, Stage, Startup, Step};
use crate::tlv::{self, PatchExpect, PatchHeader, TlvError};
use crate::vendor::{self, ReplyError, SocVersion};

const SMALL_BODY: usize = 1000;

fn patch(body: usize, mode: u8) -> Vec<u8> {
    fake::patch_file(body, mode, 0x000a, 0x0201, 0x0002)
}

fn start(
    knobs: Knobs,
    config: Config,
    patch: &[u8],
    nvm: &mut [u8],
) -> (Result<crate::startup::Report, Error<core::convert::Infallible>>, Link<FakePort>) {
    let mut s = Startup::new(FakePort::new(knobs), config);
    let r = fake::run(&mut s, patch, nvm);
    (r, s.into_link())
}

fn run_shutdown(sd: &mut Shutdown<FakePort>) -> ShutdownReport {
    loop {
        match sd.step().unwrap() {
            Step::Busy => {}
            Step::Wait(t) => fake::wait_until(sd.port(), t),
            Step::Done => return sd.report().unwrap(),
            Step::NeedFiles(_) => unreachable!(),
        }
    }
}

// ---- H4 ----

#[test]
fn command_frames() {
    let mut out = [0; 8];
    let n = h4::command(0xFC00, &[0x19], &mut out).unwrap();
    assert_eq!(&out[..n], [0x01, 0x00, 0xFC, 0x01, 0x19]);
    assert_eq!(h4::command(0x0C03, &[], &mut out).unwrap(), 4);
    assert_eq!(&out[..4], [0x01, 0x03, 0x0C, 0x00]);
    assert_eq!(vendor::baud_frame(17), [0x01, 0x48, 0xFC, 0x01, 0x11]);
    assert_eq!(h4::command(1, &[0; 5], &mut out), Err(h4::FrameError::Space));
    assert_eq!(h4::command(1, &[0; 256], &mut [0; 300]), Err(h4::FrameError::TooLong));
    assert_eq!(h4::check(PacketType::Acl, &[1, 0, 2, 0, 9, 9]), Ok(()));
    assert_eq!(h4::check(PacketType::Acl, &[1, 0, 2, 0, 9]), Err(h4::FrameError::Length));
}

/// Items, with each packet's bytes (without the type byte), as the link drains them.
fn feed(r: &mut Receiver, bytes: &[u8]) -> Vec<(Item, Vec<u8>)> {
    let mut out = Vec::new();
    for &b in bytes {
        let mut item = r.push(b);
        while let Some(i) = item {
            out.push((i, r.packet().to_vec()));
            item = r.next_item();
        }
    }
    out
}

fn ev(bytes: &[u8]) -> (Item, Vec<u8>) {
    (Item::Packet(PacketType::Event), bytes.to_vec())
}

fn ibs(b: IbsByte) -> (Item, Vec<u8>) {
    (Item::Ibs(b), vec![])
}

#[test]
fn receiver_frames_and_sleep_bytes() {
    let mut r = Receiver::new();
    // Wake, an event whose payload holds 0xFD and 0xFC, sleep, an ACL packet.
    let got = feed(&mut r, &[0xFD, 0x04, 0x0E, 0x03, 0xFD, 0xFC, 0xFE]);
    assert_eq!(got, [ibs(IbsByte::Wake), ev(&[0x0E, 0x03, 0xFD, 0xFC, 0xFE])]);
    assert!(!r.in_packet());
    let got = feed(&mut r, &[0xFE, 0x02, 0x01, 0x20, 0x02, 0x00]);
    assert_eq!(got, [ibs(IbsByte::Sleep)]);
    assert!(r.in_packet());
    let got = feed(&mut r, &[0xAA, 0xBB, 0xFC]);
    assert_eq!(got, [(Item::Packet(PacketType::Acl), vec![0x01, 0x20, 0x02, 0x00, 0xAA, 0xBB]), ibs(IbsByte::WakeAck)]);
    // Zero-length event completes on its header.
    assert_eq!(feed(&mut r, &[0x04, 0x30, 0x00]), [ev(&[0x30, 0x00])]);
    assert_eq!((r.skipped(), r.drops()), (0, 0));
}

/// Linux's `h4_recv_buf` fails the read on an unknown type byte (`-EILSEQ`, hci_h4.c:191-193)
/// and `qca_recv` drops the rest of it (hci_qca.c:1268-1273). This receiver skips one byte and
/// looks again, counting what it skipped.
#[test]
fn receiver_skips_junk_and_finds_the_next_packet() {
    let mut r = Receiver::new();
    // A command type byte (never sent by a controller) and an unknown byte before an event.
    let got = feed(&mut r, &[0x01, 0x00, 0x04, 0x0F, 0x04, 0x00, 0x01, 0x03, 0x0C]);
    assert_eq!(got, [ev(&[0x0F, 0x04, 0x00, 0x01, 0x03, 0x0C])]);
    assert_eq!((r.skipped(), r.drops(), r.last_drop()), (2, 2, Some(RxError::UnknownType(0))));
    // An ACL header longer than the buffer is junk; the bytes after its type byte are looked at
    // again, and the event among them is found.
    let got = feed(&mut r, &[0x02, 0x01, 0x04, 0x0E, 0x04, 0x01, 0x03, 0x0C, 0x00]);
    assert_eq!(got, [ev(&[0x0E, 0x04, 0x01, 0x03, 0x0C, 0x00])]);
    assert_eq!(r.skipped(), 4);
    // A Command Status must have 4 parameter bytes: `04 0f 02` is junk, not an event that takes
    // the next two bytes; then `02 04 10 01 07` is no ACL header either (1793 bytes).
    let got = feed(&mut r, &[0x04, 0x0F, 0x02, 0x04, 0x10, 0x01, 0x07]);
    assert_eq!(got, [ev(&[0x10, 0x01, 0x07])]);
    assert_eq!(r.last_drop(), Some(RxError::TooLong { kind: PacketType::Acl, len: 4 + 0x0701 }));
    // Sleep bytes between packets keep their meaning after junk.
    let got = feed(&mut r, &[0x00, 0xFD, 0x20, 0xFE]);
    assert_eq!(got, [ibs(IbsByte::Wake), ibs(IbsByte::Sleep)]);
    // The controller side takes commands and refuses events.
    let mut c = Receiver::controller();
    assert_eq!(feed(&mut c, &[0x01, 0x03, 0x0C, 0x00]), [(Item::Packet(PacketType::Command), vec![0x03, 0x0C, 0x00])]);
    assert_eq!(feed(&mut c, &[0x04]), []);
    assert_eq!(c.last_drop(), Some(RxError::UnknownType(4)));
    assert_eq!(h4::event(&[0x0E, 0x01, 0x05]), Some((0x0E, &[5u8][..])));
    assert_eq!(h4::event(&[0x0E, 0x02, 0x05]), None);
}

/// Start-up rules: events only, with the codes and sizes the start-up gets; the phone's stream
/// after a fresh start parses; a whole event inside a false vendor header wins; an unfinished
/// event can be dropped on purpose.
#[test]
fn receiver_start_up_rules() {
    let mut r = Receiver::new();
    r.set_strict(true);
    // The phone's bytes from the baud command on (bt-stage3-boot-9-wait2000).
    let phone = [0x01, 0x20, 0x04, 0xff, 0x02, 0x92, 0x01, 0x04, 0x0e, 0x04, 0x01, 0x00, 0x00, 0x00];
    assert_eq!(feed(&mut r, &phone), [ev(&[0xff, 0x02, 0x92, 0x01]), ev(&[0x0e, 0x04, 0x01, 0x00, 0x00, 0x00])]);
    assert_eq!(r.skipped(), 2);
    // ACL and SCO, an event code the start-up never gets (`04 01 20` would take 32 bytes), and
    // a vendor event longer than STRICT_MAX_EVENT are junk.
    let got = feed(&mut r, &[0x02, 0x03, 0x04, 0x01, 0x20, 0x04, 0xff, 0x41, 0x04, 0xff, 0x01, 0x05]);
    assert_eq!(got, [ev(&[0xff, 0x01, 0x05])]);
    assert_eq!(r.last_drop(), Some(RxError::UnknownType(0x41)));
    // `04 ff 07` would hold the next 7 bytes; the segment reply inside them comes out whole.
    let got = feed(&mut r, &[0x04, 0xff, 0x07, 0x04, 0xff, 0x03, 0x00, 0x04, 0x00]);
    assert_eq!(got, [ev(&[0xff, 0x03, 0x00, 0x04, 0x00])]);
    assert_eq!(r.last_drop(), Some(RxError::Overtaken { len: 3 }));
    // The phone's failure: `04 0e 04` left over from the version's Command Complete took
    // `01 20 04 ff` as its parameters. Dropped first, the rest parses.
    let before = r.skipped();
    assert_eq!(feed(&mut r, &[0x04, 0x0e, 0x04]), []);
    assert_eq!(r.drop_partial(), 3);
    assert_eq!(feed(&mut r, &phone).len(), 2);
    assert_eq!(r.skipped() - before, 3 + 2);
    // Without the start-up rules the same leftover swallows the reply.
    let mut loose = Receiver::new();
    let mut stream = vec![0x04, 0x0e, 0x04];
    stream.extend_from_slice(&phone);
    assert!(!feed(&mut loose, &stream).iter().any(|(_, p)| p.first() == Some(&0xff)));
}

// ---- In-band sleep ----

#[test]
fn ibs_host_side() {
    let mut s = Ibs::new();
    assert_eq!((s.tx(), s.rx()), (Tx::Asleep, Rx::Asleep));
    assert_eq!(s.deadline(), None);
    // First packet: wake, hold.
    let e = s.enqueue(1000);
    assert_eq!((e.send_now, e.ibs), (false, Some(h4::IBS_WAKE)));
    assert_eq!(s.tx(), Tx::Waking { retransmit_at: 1100 });
    assert_eq!(s.enqueue(1010).ibs, None);
    assert_eq!(s.poll(1099), None);
    assert_eq!(s.poll(1100), Some(h4::IBS_WAKE));
    assert_eq!(s.poll(1250), Some(h4::IBS_WAKE));
    assert_eq!(s.deadline(), Some(1350));
    // Wake ack releases and starts the idle timer.
    let r = s.received(IbsByte::WakeAck, 1300);
    assert_eq!((r.reply, r.release), (None, true));
    assert_eq!(s.tx(), Tx::Awake { idle_at: 1300 + ibs::HOST_TX_IDLE_MS });
    assert_eq!(s.received(IbsByte::WakeAck, 1301), Default::default());
    // Awake: send now, idle timer restarted.
    assert!(s.enqueue(2000).send_now);
    assert_eq!(s.poll(3999), None);
    assert_eq!(s.poll(4000), Some(h4::IBS_SLEEP));
    assert_eq!(s.tx(), Tx::Asleep);
    // Controller wakes: always acknowledged.
    assert_eq!(s.received(IbsByte::Wake, 4100).reply, Some(h4::IBS_WAKE_ACK));
    assert_eq!(s.rx(), Rx::Awake);
    assert_eq!(s.received(IbsByte::Wake, 4101).reply, Some(h4::IBS_WAKE_ACK));
    assert_eq!(s.received(IbsByte::Sleep, 4200).reply, None);
    assert_eq!(s.rx(), Rx::Asleep);
    // Ack while asleep: counted, nothing else.
    assert_eq!(s.received(IbsByte::WakeAck, 4300), Default::default());
    let c = s.counters();
    assert_eq!(
        (c.sent_wakes, c.sent_wake_acks, c.sent_sleeps, c.received_wakes, c.received_wake_acks, c.received_sleeps),
        (3, 2, 1, 2, 3, 1)
    );
    assert_eq!(c.spurious_wake_acks, 1);
}

// ---- Vendor protocol ----

#[test]
fn version_reply() {
    let v = SocVersion { product_id: 0x0a, patch_ver: 2, rom_ver: 0x0201, soc_id: 0x4001_0214 };
    let b = v.encode();
    assert_eq!(b, [0, 2, 0x0a, 0, 0, 0, 2, 0, 0x01, 0x02, 0x14, 0x02, 0x01, 0x40]);
    assert_eq!(SocVersion::parse(&b), Ok(v));
    assert_eq!(SocVersion::parse(&b[..13]), Err(ReplyError::Length { got: 13, want: 14 }));
    let mut bad = b;
    bad[0] = 1;
    assert_eq!(SocVersion::parse(&bad), Err(ReplyError::WrongPacket { cresp: 1, rtype: 2 }));
    bad = b;
    bad[1] = 0x19;
    assert_eq!(SocVersion::parse(&bad), Err(ReplyError::WrongPacket { cresp: 0, rtype: 0x19 }));
    bad = b;
    bad[10..14].fill(0);
    assert_eq!(SocVersion::parse(&bad), Err(ReplyError::ZeroVersion));
    bad = b;
    bad[8..10].fill(0);
    assert_eq!(SocVersion::parse(&bad), Err(ReplyError::ZeroVersion));
}

#[test]
fn file_names() {
    let v = |rom, soc| SocVersion { product_id: 0x0a, patch_ver: 2, rom_ver: rom, soc_id: soc };
    let n = v(0x0201, 0x4001_0214).file_names();
    assert_eq!((n.patch.as_str(), n.nvm.as_str()), ("qca/crbtfw21.tlv", "qca/crnv21.bin"));
    assert_eq!((n.patch.file(), n.nvm.file()), ("crbtfw21.tlv", "crnv21.bin"));
    assert_eq!(v(0x0200, 1).file_names().patch.file(), "crbtfw20.tlv");
    assert_eq!(v(0x0101, 1).file_names().nvm.file(), "crnv11.bin");
    assert_eq!(v(0x0f3a, 1).file_names().patch.file(), "crbtfwfa.tlv");
    assert_eq!(v(0x0201, vendor::QCA_WCN3991_SOC_ID).file_names().nvm.file(), "crnv21u.bin");
}

#[test]
fn segment_reply() {
    assert_eq!(vendor::parse_segment_reply(&[0, 4, 0]), Ok(()));
    assert_eq!(vendor::parse_segment_reply(&[0, 4]), Err(ReplyError::Length { got: 2, want: 3 }));
    assert_eq!(vendor::parse_segment_reply(&[1, 4, 0]), Err(ReplyError::WrongPacket { cresp: 1, rtype: 4 }));
    assert_eq!(vendor::parse_segment_reply(&[0, 4, 0x42]), Err(ReplyError::SegmentResult(0x42)));
}

// ---- TLV files ----

#[test]
fn patch_header() {
    let f = patch(SMALL_BODY, 3);
    let h = PatchHeader::parse(&f).unwrap();
    assert_eq!(
        h,
        PatchHeader {
            tlv_type: 1,
            length: 24 + SMALL_BODY as u32,
            total_size: 28 + SMALL_BODY as u32,
            data_length: SMALL_BODY as u32,
            format_version: 2,
            signature: 3,
            download_mode: 3,
            product_id: 0x000a,
            rom_build: 0x0201,
            patch_version: 2,
            entry: 0x0001_2345,
        }
    );
    assert!(h.skips_replies());
    assert_eq!(PatchHeader::parse(&f[..27]), Err(TlvError::TooShort { len: 27 }));
    assert!(PatchHeader::parse(&f[..28]).is_ok());

    let ok = PatchExpect { product_id: 0x000a, rom_build: 0x0201, patch_version: Some(2) };
    assert!(tlv::check_patch(&f, &ok).is_ok());
    let e = |x: PatchExpect| tlv::check_patch(&f, &x).unwrap_err();
    assert_eq!(e(PatchExpect { product_id: 0x0b, ..ok }), TlvError::Product { file: 0x0a, want: 0x0b });
    assert_eq!(e(PatchExpect { rom_build: 0x0200, ..ok }), TlvError::Rom { file: 0x0201, controller: 0x0200 });
    assert_eq!(e(PatchExpect { patch_version: Some(1), ..ok }), TlvError::PatchVersion { file: 2, want: 1 });
    let mut g = f.clone();
    g[0] = 2;
    assert_eq!(tlv::check_patch(&g, &ok), Err(TlvError::NotPatch { tlv_type: 2 }));
    g = f.clone();
    g[14] = 4;
    assert_eq!(tlv::check_patch(&g, &ok), Err(TlvError::DownloadMode(4)));
}

fn shape(data: &[u8], mode: u8) -> Vec<(usize, bool)> {
    tlv::segments(data, mode).map(|s| (s.data.len(), s.reply)).collect()
}

#[test]
fn segmenting() {
    let f = patch(SMALL_BODY, 3); // 1028 bytes
    assert_eq!(shape(&f, 3), [(243, false), (243, false), (243, false), (243, false), (56, true)]);
    assert_eq!(shape(&f, 1), shape(&f, 3));
    assert!(shape(&f, 0).iter().all(|&(_, r)| r));
    assert!(shape(&f, 2).iter().all(|&(_, r)| r));
    // An exact multiple: the last full segment is answered.
    let g = patch(3 * 243 - 28, 3);
    assert_eq!(shape(&g, 3), [(243, false), (243, false), (243, true)]);
    // Segments cover the file in order.
    let joined: Vec<u8> = tlv::segments(&f, 3).flat_map(|s| s.data.iter().copied()).collect();
    assert_eq!(joined, f);
    assert_eq!(tlv::segments(&f, 3).last().unwrap().offset, 4 * 243);
    let mut params = [0; 245];
    let n = vendor::segment_params(&f[..243], &mut params);
    assert_eq!((n, params[0], params[1], &params[2..n]), (245, 0x1E, 243, &f[..243]));
    // The OTA patch's size gives the plan's 896 segments.
    assert_eq!(tlv::segments(&vec![0; 217_676], 3).count(), 896);
}

#[test]
fn nvm_edits_when_unset() {
    let mut f = fake::nvm_unset();
    let before = f.clone();
    let e = tlv::edit_nvm(&mut f, vendor::QCA_BAUDRATE_3200000).unwrap();
    // Linux's loop stops one tag header before the end, so the final empty tag is not visited.
    assert_eq!((e.tlv_type, e.tags), (2, 4));
    assert_eq!(e.bd_addr, Some(fake::SYNTHETIC_BD_ADDR));
    let (ibs, baud, deep) = (e.ibs.unwrap(), e.baud.unwrap(), e.deep_sleep.unwrap());
    assert_eq!((ibs.before, ibs.after, baud.before, baud.after, deep.before, deep.after), (0x02, 0x82, 0, 17, 0, 1));
    assert_eq!(e.changed(), 3);
    // Tag 17 data starts after the file header, tag 2 (12 + 6) and its own header.
    assert_eq!(ibs.offset, 4 + 18 + 12);
    let diff: Vec<usize> = (0..f.len()).filter(|&i| f[i] != before[i]).collect();
    assert_eq!(diff, [ibs.offset, baud.offset, deep.offset]);
    // Editing again changes nothing.
    let again = f.clone();
    assert_eq!(tlv::edit_nvm(&mut f, 17).unwrap().changed(), 0);
    assert_eq!(f, again);
}

#[test]
fn nvm_already_set_is_untouched() {
    let mut f = fake::nvm_set();
    let before = f.clone();
    let e = tlv::edit_nvm(&mut f, vendor::QCA_BAUDRATE_3200000).unwrap();
    assert_eq!(e.changed(), 0);
    assert!(e.ibs.is_some() && e.baud.is_some() && e.deep_sleep.is_some());
    assert_eq!(f, before);
}

#[test]
fn nvm_enclosing_header_and_other_types() {
    let mut f = fake::nvm_sets(&fake::nvm_unset());
    let e = tlv::edit_nvm(&mut f, 17).unwrap();
    assert_eq!(e.changed(), 3);
    assert_eq!(e.ibs.unwrap().offset, 4 + 4 + 18 + 12);
    // A set of another type is sent unedited.
    let mut inner = fake::nvm_unset();
    inner[0] = 3;
    let mut g = fake::nvm_sets(&inner);
    let before = g.clone();
    assert_eq!(tlv::edit_nvm(&mut g, 17).unwrap().tlv_type, 3);
    assert_eq!(g, before);
}

#[test]
fn nvm_length_errors() {
    let mut f = fake::nvm_unset();
    let len = f.len();
    assert_eq!(tlv::edit_nvm(&mut f[..len - 1], 17), Err(TlvError::NvmLength { length: len - 4, file: len - 1 }));
    assert_eq!(tlv::edit_nvm(&mut [2, 0, 0], 17), Err(TlvError::TooShort { len: 3 }));
    assert_eq!(tlv::edit_nvm(&mut [4, 0, 0, 0, 2, 0], 17), Err(TlvError::TooShort { len: 6 }));
    // A tag running past the set.
    let mut g = fake::nvm_file(&[(40, &[1, 2, 3])]);
    g[6] = 4; // tag length 4 in a 15-byte set
    assert_eq!(tlv::edit_nvm(&mut g, 17), Err(TlvError::TagLength { tag: 40, len: 4 }));
    // A set shorter than one tag header.
    // Type 2, length 8, then 16 bytes so the tag header Linux reads lies inside the file.
    let mut h = vec![2, 8, 0, 0, 40, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    assert!(matches!(tlv::edit_nvm(&mut h, 17), Err(TlvError::TagLength { .. })));
    // Tags Linux edits must have the sizes it writes.
    for (tag, data) in [(2u16, &[0u8; 5][..]), (17, &[0x02, 0x01][..]), (27, &[][..])] {
        let mut t = fake::nvm_file(&[(tag, data), (40, &[0])]);
        assert_eq!(tlv::edit_nvm(&mut t, 17), Err(TlvError::TagLength { tag, len: data.len() as u16 }));
    }
    // A trailing partial tag shorter than a tag header is ignored, as by Linux.
    let mut k = fake::nvm_file(&[(27, &[0])]);
    k.extend_from_slice(&[0xAA; 12]);
    let n = (k.len() - 4) as u32;
    k[..4].copy_from_slice(&(2 | n << 8).to_le_bytes());
    let e = tlv::edit_nvm(&mut k, 17).unwrap();
    assert_eq!((e.tags, e.changed()), (1, 1));
}

// ---- Fake controller rules ----

#[test]
fn fake_ignores_everything_before_power_on() {
    let mut p = FakePort::new(Knobs::default());
    p.set_line(Line::Init115200Flow).unwrap();
    p.send(&[0x01, 0x00, 0xFC, 0x01, 0x19]).unwrap();
    // 0xFC with flow control on does not boot it either.
    p.send(&[0xFC]).unwrap();
    p.advance_to_ms(500);
    let mut buf = [0; 16];
    assert_eq!(p.recv(&mut buf).unwrap(), 0);
    assert!(!p.chip.powered());
    // Changing the line while bytes are in flight confuses it.
    p.set_line(Line::Boot2400NoFlow).unwrap();
    p.send(&[0xC0]).unwrap();
    p.set_line(Line::Init115200NoFlow).unwrap();
    assert_eq!(p.busy_line_changes, 1);
    assert!(p.chip.confused);
}

// ---- Start-up ----

#[test]
fn startup_whole_sequence() {
    let f = patch(SMALL_BODY, 3);
    let mut nvm = fake::nvm_unset();
    let mut edited = nvm.clone();
    tlv::edit_nvm(&mut edited, 17).unwrap();
    let (r, mut link) = start(Knobs::default(), Config::default(), &f, &mut nvm);
    let r = r.unwrap();
    let port = link.port();
    let chip = &port.chip;

    // Power pulses, in order, flow control off.
    let pulses: Vec<_> = chip.log.iter().filter(|r| matches!(r, Record::Pulse { .. })).cloned().collect();
    assert_eq!(
        pulses,
        [
            Record::Pulse { byte: 0xC0, baud: 2400, flow: false },
            Record::Pulse { byte: 0xFC, baud: 115_200, flow: false }
        ]
    );
    // Flow on (RTS asserted) for each settle, as qca_send_power_pulse; the port reopen after the
    // 100 ms sets it once more.
    let lines: Vec<Line> = port.lines.iter().map(|&(_, l)| l).collect();
    assert_eq!(
        lines,
        [
            Line::Boot2400NoFlow,
            Line::Init115200Flow,
            Line::Init115200NoFlow,
            Line::Init115200Flow,
            Line::Init115200Flow,
            Line::Init115200NoFlow,
            Line::Run3200000Flow
        ]
    );
    assert_eq!(port.busy_line_changes, 0);
    assert!(!chip.confused);
    // 100 ms between the power-on pulse and the version query.
    let on = port.lines[4].0 - port.lines[2].0;
    assert!(on >= 100_000, "{on}");
    // The baud command left at 115200 with flow off (RTS not ready); 3.2 Mbaud with flow came
    // BAUD_SETTLE_US (Linux's upper bound, 10 ms) after it had left, on the microsecond clock.
    let frame = vendor::baud_frame(17);
    let baud: Vec<_> = port.sent.iter().filter(|&&(_, l, _)| l == Line::Init115200NoFlow).skip(1).collect();
    assert_eq!(baud.iter().map(|&&(_, _, b)| b).collect::<Vec<_>>(), frame);
    let left = baud[0].0 + 5 * 87;
    let gap = port.lines[6].0 - left;
    assert!((startup::BAUD_SETTLE_US..=startup::BAUD_SETTLE_US + 50).contains(&gap), "{gap}");
    assert_eq!(chip.lost, 0, "the baud reply came at 3.2 Mbaud");
    // Held for RTS, it arrived after the line change.
    let reply_at = port.received.iter().find(|r| r.1 == Line::Run3200000Flow).unwrap().0;
    assert!(reply_at >= port.lines[6].0);

    let cmds: Vec<(u16, Vec<u8>, bool)> = chip.commands().map(|(o, p, r)| (o, p.to_vec(), r)).collect();
    assert_eq!(cmds[0], (0xFC00, vec![0x19], true));
    assert_eq!(cmds[1], (0xFC48, vec![17], true));
    let patch_cmds = &cmds[2..7];
    assert_eq!(patch_cmds.iter().map(|c| c.2).collect::<Vec<_>>(), [false, false, false, false, true]);
    let nvm_cmds = &cmds[7..cmds.len() - 1];
    assert!(nvm_cmds.iter().all(|c| c.0 == 0xFC00 && c.1[0] == 0x1E && c.2));
    assert_eq!(cmds.last().unwrap().0, 0x0C03);
    assert_eq!(chip.patch, f);
    assert_eq!(chip.nvm, edited);
    assert!(!chip.log.iter().any(|r| matches!(r, Record::DroppedAsleep(_))));

    assert_eq!(r.version, Knobs::default().version);
    assert_eq!((r.names.patch.file(), r.names.nvm.file()), ("crbtfw21.tlv", "crnv21.bin"));
    assert_eq!((r.patch_segments, r.patch_replies, r.nvm_segments), (5, 1, nvm_cmds.len() as u32));
    assert_eq!(r.nvm.changed(), 3);
    assert!(r.events_dropped >= 1, "baud reply dropped");
    assert!(r.timings.power_on >= 110 && r.timings.reset >= r.timings.nvm && r.timings.nvm > r.timings.patch);

    // In-band sleep: the reset's answer came behind a controller wake that the host acknowledged.
    assert!(link.ibs_enabled());
    let c = link.ibs().counters();
    assert_eq!((c.received_wakes, c.sent_wake_acks), (1, 1));
    assert!(link.port().chip.ibs_active());
}

/// `qca_send_power_pulse` (hci_qca.c:1401-1414): each pulse goes out with flow off, then flow
/// comes back on (RTS asserted) as soon as it has left, before the settle; nothing is sent while
/// flow is on until the version query.
#[test]
fn flow_on_as_soon_as_each_power_pulse_has_left() {
    let mut nvm = fake::nvm_set();
    let f = patch(10, 3);
    let (r, mut link) = start(Knobs::default(), Config::default(), &f, &mut nvm);
    r.unwrap();
    let port = link.port();
    let left = |byte: u8| {
        let &(at, line, _) = port.sent.iter().find(|&&(_, _, b)| b == byte).unwrap();
        // The pulse's stop bit leaves 10 bit times after it was queued.
        (at + 10_000_000 / u64::from(line.baud()), line)
    };
    let (off_left, off_line) = left(0xC0);
    let (on_left, on_line) = left(0xFC);
    assert_eq!((off_line, on_line), (Line::Boot2400NoFlow, Line::Init115200NoFlow));
    let changes = &port.lines[..5];
    // After 0xC0: flow on once it has left, and within the 1 ms drain poll of it.
    assert_eq!(changes[1].1, Line::Init115200Flow);
    assert!((off_left..off_left + 1_100).contains(&changes[1].0), "{changes:?} {off_left}");
    // The 10 ms settle (on the start-up's millisecond clock) runs with flow on; the power-on
    // pulse's line follows it.
    assert_eq!(changes[2].1, Line::Init115200NoFlow);
    assert!(changes[2].0 - changes[1].0 >= 9_000, "{changes:?}");
    // After 0xFC: flow on as soon as it has left, then the 100 ms, then the reopen.
    assert_eq!(changes[3].1, Line::Init115200Flow);
    assert!((on_left..on_left + 1_100).contains(&changes[3].0), "{changes:?} {on_left}");
    // 100 ms, likewise on the millisecond clock.
    assert_eq!(changes[4].1, Line::Init115200Flow);
    assert!(changes[4].0 - changes[3].0 >= 99_000, "{changes:?}");
    // Nothing was sent between the power-on pulse and the version query.
    let query = port.sent.iter().position(|&(_, l, b)| l == Line::Init115200Flow && b == 0x01).unwrap();
    assert_eq!(port.sent[query - 1].2, 0xFC);
    assert!(port.sent[query].0 >= changes[4].0);
    assert_eq!(port.busy_line_changes, 0);
}

#[test]
fn startup_full_size_patch_timing() {
    let f = patch(217_676 - 28, 3);
    let mut nvm = fake::nvm_set();
    let (r, link) = start(Knobs::default(), Config::default(), &f, &mut nvm);
    let r = r.unwrap();
    assert_eq!((r.patch_segments, r.patch_replies), (896, 1));
    // About 223 kB on the wire at 3.2 Mbaud: 0.7 s.
    let patch_ms = r.timings.patch - r.timings.baud;
    assert!((690..800).contains(&patch_ms), "{patch_ms}");
    assert_eq!(r.nvm.changed(), 0);
    assert_eq!(link.into_port().chip.patch.len(), 217_676);
}

#[test]
fn startup_waits_for_files() {
    let mut s = Startup::new(FakePort::new(Knobs::default()), Config::default());
    let names = loop {
        match s.step().unwrap() {
            Step::NeedFiles(n) => break n,
            Step::Wait(t) => fake::wait_until(s.port(), t),
            _ => {}
        }
    };
    assert_eq!(names.patch.file(), "crbtfw21.tlv");
    s.port().advance_to_ms(5_000);
    assert_eq!(s.step(), Ok(Step::NeedFiles(names)));
    assert!(!s.port().chip.commands().any(|(o, _, _)| o == 0xFC48));
    let f = patch(10, 0);
    let mut nvm = fake::nvm_set();
    s.provide_files(&f, &mut nvm).unwrap();
    assert_eq!(s.provide_files(&f, &mut []), Err(Error::Unexpected));
}

#[test]
fn silent_chip() {
    let config = Config { reply_timeout_ms: 1_000, ..Config::default() };
    let mut nvm = fake::nvm_set();
    let f = patch(10, 3);
    let (r, mut link) = start(Knobs { boots: false, ..Knobs::default() }, config, &f, &mut nvm);
    assert_eq!(r.unwrap_err(), Error::Timeout(Stage::Version));
    let now = link.port().now_us();
    assert!((1_110_000..1_200_000).contains(&now), "{now}");
    // A failed start-up still powers the chip off.
    let mut sd = Shutdown::new(link, false, 1_000);
    let rep = run_shutdown(&mut sd);
    assert_eq!(rep, ShutdownReport { pre_shutdown_answered: false, pulse_sent: true });
    assert_eq!(sd.into_port().chip.log.last(), Some(&Record::Pulse { byte: 0xC0, baud: 2400, flow: false }));
}

/// bt-stage3-5: the chip booted (RX idle-high after 0xFC) but nothing came during the version
/// wait while the host's RTS pin read not ready throughout. The fake chip hears the query and
/// queues its answer, but holds it for the host's RTS: start-up fails at the version.
#[test]
fn a_chip_never_cleared_to_send_is_silent_at_the_version() {
    let config = Config { reply_timeout_ms: 1_000, ..Config::default() };
    let mut nvm = fake::nvm_set();
    let f = patch(10, 3);
    let mut port = FakePort::new(Knobs::default());
    port.rts_never_ready = true;
    let mut s = Startup::new(port, config);
    assert_eq!(fake::run(&mut s, &f, &mut nvm).unwrap_err(), Error::Timeout(Stage::Version));
    let chip = &s.port().chip;
    assert!(chip.powered());
    let cmds: Vec<(u16, Vec<u8>, bool)> = chip.commands().map(|(o, p, r)| (o, p.to_vec(), r)).collect();
    assert_eq!(cmds, [(0xFC00, vec![0x19], true)], "query heard and answered");
    assert!(chip.waiting() > 0, "the answer is held");
    assert_eq!(chip.lost, 0);
}

/// Hardware flow control both ways: an answer due while the host's line has no flow waits, and
/// arrives whole when flow is on again.
#[test]
fn the_chip_holds_its_answer_until_the_host_rts_is_ready() {
    let mut p = FakePort::new(Knobs::default());
    p.set_line(Line::Init115200NoFlow).unwrap();
    p.send(&[0xFC]).unwrap();
    p.advance_to_ms(100);
    p.set_line(Line::Init115200Flow).unwrap();
    p.send(&[0x01, 0x00, 0xFC, 0x01, 0x19]).unwrap();
    // RTS dropped once the query has left (5 x 87 us) and before the answer is due (300 us
    // after that).
    let t = p.now_us();
    p.advance_to_us(t + 450);
    assert!(p.tx_empty().unwrap());
    p.set_line(Line::Init115200NoFlow).unwrap();
    assert_eq!((p.busy_line_changes, p.chip.confused), (0, false));
    p.advance_to_ms(150);
    let mut buf = [0; 32];
    assert_eq!(p.recv(&mut buf).unwrap(), 0);
    assert_eq!(p.next_event(), None, "held output is not an event");
    let held = p.chip.waiting();
    assert!(held > 0);
    p.set_line(Line::Init115200Flow).unwrap();
    p.advance_to_ms(151);
    assert_eq!(p.recv(&mut buf).unwrap(), held);
    assert_eq!(buf[..3], [h4::EVENT, vendor::HCI_EV_VENDOR, held as u8 - 3]);
}

#[test]
fn wrong_product_or_rom() {
    let mut nvm = fake::nvm_set();
    let f = fake::patch_file(500, 3, 0x000b, 0x0201, 2);
    let (r, mut link) = start(Knobs::default(), Config::default(), &f, &mut nvm);
    assert_eq!(r.unwrap_err(), Error::Patch(TlvError::Product { file: 0x0b, want: 0x0a }));
    assert!(!link.port().chip.commands().any(|(o, _, _)| o == 0xFC48), "stopped before the baud switch");

    let mut nvm = fake::nvm_set();
    let knobs = Knobs { version: SocVersion { rom_ver: 0x0200, ..Knobs::default().version }, ..Knobs::default() };
    let f = patch(500, 3);
    let mut s = Startup::new(FakePort::new(knobs), Config::default());
    let r = fake::run(&mut s, &f, &mut nvm);
    assert_eq!(r.unwrap_err(), Error::Patch(TlvError::Rom { file: 0x0201, controller: 0x0200 }));
    assert_eq!(s.version().unwrap().file_names().patch.file(), "crbtfw20.tlv");

    let mut nvm = fake::nvm_set();
    let config = Config { patch_version: Some(3), ..Config::default() };
    let (r, _) = start(Knobs::default(), config, &f, &mut nvm);
    assert_eq!(r.unwrap_err(), Error::Patch(TlvError::PatchVersion { file: 2, want: 3 }));
}

#[test]
fn bad_tlv_lengths() {
    let mut nvm = fake::nvm_set();
    let f = patch(500, 3);
    let (r, _) = start(Knobs::default(), Config::default(), &f[..20], &mut nvm);
    assert_eq!(r.unwrap_err(), Error::Patch(TlvError::TooShort { len: 20 }));

    let mut nvm = fake::nvm_file(&[(17, &[0x02, 0x01, 0x00])]);
    nvm[6] = 9; // tag 17 claims 9 bytes
    let (r, mut link) = start(Knobs::default(), Config::default(), &f, &mut nvm);
    assert_eq!(r.unwrap_err(), Error::Nvm(TlvError::TagLength { tag: 17, len: 9 }));
    assert!(!link.port().chip.commands().any(|(o, _, _)| o == 0xFC48));
}

/// The baud command's answer leaves at the new rate once the chip has switched and the host's
/// RTS is ready. A chip switching 5 ms after the command, with RTS ready after 2 ms: the answer
/// arrives at 3.2 Mbaud when the chip is ready. A chip switching after 1 ms (the default): it is
/// waiting at 2 ms or 10 ms and arrives at once. Its bytes are the phone's, `04 ff 02 92 01`.
#[test]
fn the_baud_answer_leaves_at_the_new_rate_once_switched_and_rts_is_ready() {
    for (switch_us, settle_us) in [(5_000, 2_000), (1_000, 2_000), (1_000, 10_000)] {
        let mut p = FakePort::new(Knobs { baud_switch_us: switch_us, ..Knobs::default() });
        p.set_line(Line::Init115200NoFlow).unwrap();
        p.send(&[0xFC]).unwrap();
        p.advance_to_ms(100);
        p.set_line(Line::Init115200Flow).unwrap();
        // qca_set_speed: RTS not ready before the command goes (hci_qca.c:1492).
        p.set_line(Line::Init115200NoFlow).unwrap();
        let left = p.now_us() + 5 * 87;
        p.send(&vendor::baud_frame(17)).unwrap();
        p.advance_to_us(left + settle_us);
        assert!(p.chip.waiting() > 0, "the answer waits for the switch and RTS");
        p.set_line(Line::Run3200000Flow).unwrap();
        p.advance_to_us(left + 6_000);
        p.advance_to_us(p.now_us() + 100);
        let mut buf = [0; 16];
        let n = p.recv(&mut buf).unwrap();
        assert_eq!((p.busy_line_changes, p.chip.confused), (0, false));
        assert_eq!(buf[..n], [h4::EVENT, vendor::HCI_EV_VENDOR, 2, vendor::EDL_SET_BAUDRATE_RSP_EVT, 0x01]);
        assert_eq!(p.chip.lost, 0);
        assert_eq!(p.chip.baud(), 3_200_000);
    }
}

/// The settle is a start-up setting in microseconds, within Linux's 1-10 ms. Both ends reach
/// HCI ready against the fake, each with its own gap from the command's last bit to 3.2 Mbaud.
#[test]
fn the_baud_settle_is_configurable_within_linux_range() {
    for settle_us in [2_000, 10_000] {
        let mut nvm = fake::nvm_set();
        let f = patch(500, 3);
        let config = Config { baud_settle_us: settle_us, ..Config::default() };
        let (r, mut link) = start(Knobs::default(), config, &f, &mut nvm);
        r.unwrap();
        let port = link.port();
        let baud = port.sent.iter().find(|&&(_, l, b)| l == Line::Init115200NoFlow && b == 0x01).unwrap().0;
        let switch = port.lines.iter().find(|&&(_, l)| l == Line::Run3200000Flow).unwrap().0;
        let gap = switch - (baud + 5 * 87);
        assert!((settle_us..=settle_us + 50).contains(&gap), "{settle_us}: {gap}");
    }
    for settle_us in [999, 10_001] {
        let mut nvm = fake::nvm_set();
        let f = patch(500, 3);
        let config = Config { baud_settle_us: settle_us, ..Config::default() };
        let (r, mut link) = start(Knobs::default(), config, &f, &mut nvm);
        assert_eq!(r.unwrap_err(), Error::Config);
        assert!(!link.port().chip.commands().any(|(o, _, _)| o == 0xFC48), "refused before the command");
    }
}

/// A controller that answers the baud command at once and at the old rate, ignoring the host's
/// RTS: the answer arrives during the settle. Linux's receive path runs then with
/// QCA_DROP_VENDOR_EVENT already set, so that vendor event completes the wait
/// (hci_qca.c:1499-1503, :1197-1211); the start-up reads it during the settle, changes rate as
/// usual and goes on without waiting for another.
#[test]
fn a_vendor_event_before_the_line_change_completes_the_baud_wait() {
    let mut nvm = fake::nvm_set();
    let f = patch(500, 3);
    let knobs = Knobs { baud_reply_at_old_speed: true, ignores_host_rts: true, ..Knobs::default() };
    let mut s = Startup::new(FakePort::new(knobs), Config::default());
    let r = fake::run(&mut s, &f, &mut nvm).unwrap();
    assert!(s.baud_answered_early());
    let port = s.port();
    let switch = port.lines.iter().find(|&&(_, l)| l == Line::Run3200000Flow).unwrap().0;
    let early: Vec<_> = port.received.iter().filter(|r| r.1 == Line::Init115200NoFlow && r.0 < switch).collect();
    assert_eq!(early.iter().map(|r| r.2).sum::<usize>(), 5, "{:?}", port.received);
    assert_eq!(port.chip.lost, 0);
    // The patch followed the line change without a 100 ms wait.
    let first_patch = port.sent.iter().find(|&&(t, l, _)| l == Line::Run3200000Flow && t >= switch).unwrap().0;
    assert!(first_patch - switch < 1_000, "{}", first_patch - switch);
    assert!(r.events_dropped >= 1);
}

/// A controller still switching after the settle and the 100 ms reply window: start-up stops at
/// the baud switch, as Linux's wait_for_completion_timeout does (hci_qca.c:1536-1542).
#[test]
fn a_chip_that_switches_after_the_reply_window_fails_the_baud_switch() {
    let mut nvm = fake::nvm_set();
    let f = patch(500, 3);
    let knobs = Knobs { baud_switch_us: startup::BAUD_SETTLE_US + 120_000, ..Knobs::default() };
    let (r, mut link) = start(knobs, Config::default(), &f, &mut nvm);
    assert_eq!(r.unwrap_err(), Error::Timeout(Stage::Baud));
    let chip = &link.port().chip;
    assert!(chip.patch.is_empty());
    assert!(chip.waiting() > 0, "its answer not yet sent");
}

/// The phone's byte stream around the baud switch (results/oneplus-6/bluetooth-20261112/
/// bt-stage3-boot-9-wait2000, 2 ms wait): the version's vendor event, then only `04 0e 04` of the
/// Command Complete the controller sends after it (its query at 3.2 Mbaud later showed the whole
/// pair) before RTS went not ready for the baud command; `01 20` caught across that line change;
/// then at 3.2 Mbaud, as soon as RTS was ready, the baud reply `04 ff 02 92 01` and a Command
/// Complete for opcode 0x0000, `04 0e 04 01 00 00 00`.
fn phone_knobs() -> Knobs {
    Knobs {
        version_cc_cut: Some(3),
        line_change_junk: vec![0x01, 0x20],
        baud_reply_cc: Some(0x0000),
        ..Knobs::default()
    }
}

/// What the host received after the version's vendor event and before the patch's first byte.
fn between_version_and_patch(port: &FakePort) -> Vec<u8> {
    let version = 3 + vendor::SocVersion::REPLY_LEN;
    port.got[version..].iter().take(3 + 2 + 5 + 7).copied().collect()
}

/// bt-stage3-9 (2 ms) took the stale `04 0e 04` with `01 20 04 ff` as one Command Complete and
/// lost the vendor event: FAIL at the baud switch. The start-up now drops what is left of the
/// version's events when it sends the baud command, and skips junk, so the same stream reaches
/// HCI ready.
#[test]
fn the_phones_baud_switch_stream_reaches_hci_ready() {
    let f = patch(SMALL_BODY, 3);
    let mut nvm = fake::nvm_set();
    let config = Config { baud_settle_us: 2_000, ..Config::default() };
    let mut s = Startup::new(FakePort::new(phone_knobs()), config);
    let r = fake::run(&mut s, &f, &mut nvm);
    let port = s.port();
    assert_eq!(
        between_version_and_patch(port),
        [0x04, 0x0e, 0x04, 0x01, 0x20, 0x04, 0xff, 0x02, 0x92, 0x01, 0x04, 0x0e, 0x04, 0x01, 0x00, 0x00, 0x00],
        "the phone's bytes"
    );
    let r = r.unwrap();
    assert_eq!((r.patch_segments, r.patch_replies), (5, 1));
    assert_eq!(port.chip.patch, f);
    assert!(!port.chip.confused);
    // `04 0e 04` and the `01 20` the line change brought, dropped before the command.
    assert_eq!((r.stale_bytes, r.skipped), (5, 5));
    // The version's event never finished, so the start-up waited VERSION_CC_WAIT_MS for it.
    assert!(r.timings.baud >= r.timings.version + startup::VERSION_CC_WAIT_MS);
}

/// The controller sends a Command Complete after its version reply; the start-up waits for it
/// before dropping RTS for the baud command, so nothing is cut.
#[test]
fn the_versions_command_complete_is_read_before_the_baud_command() {
    let f = patch(SMALL_BODY, 3);
    let mut nvm = fake::nvm_set();
    let knobs = Knobs { vendor_cc: true, baud_reply_cc: Some(0x0000), ..Knobs::default() };
    let mut s = Startup::new(FakePort::new(knobs), Config::default());
    fake::run(&mut s, &f, &mut nvm).unwrap();
    let port = s.port();
    let cc = [0x04, 0x0e, 0x04, 0x01, 0x00, 0xfc, 0x00];
    let version = 3 + vendor::SocVersion::REPLY_LEN;
    assert_eq!(port.got[version..version + 7], cc);
    // Received at 115200 with flow, before the line went to 115200 without flow for the command.
    let no_flow = port.lines.iter().rev().find(|&&(_, l)| l == Line::Init115200NoFlow).unwrap().0;
    let mut seen = 0;
    let cc_at = port.received.iter().find(|r| {
        seen += r.2;
        seen >= version + 7
    });
    assert!(cc_at.unwrap().0 < no_flow, "{:?} {no_flow}", port.received);
}

/// bt-stage3-boot-9 (10 ms): no reply at 3.2 Mbaud, and the probes after it unanswered at both
/// rates. The fake drops its reply when RTS is still not ready 5 ms after the command (the real
/// limit is not known; 2.8 ms worked and 10.8 ms did not). The start-up then stops at the baud
/// switch with nothing downloaded; 2 ms, the default, gets through.
#[test]
fn a_baud_reply_lost_to_a_long_wait_fails_the_baud_switch_cleanly() {
    let knobs = Knobs { baud_reply_hold_limit_us: Some(5_000), ..phone_knobs() };
    let f = patch(SMALL_BODY, 3);
    let mut nvm = fake::nvm_set();
    let config = Config { baud_settle_us: 10_000, ..Config::default() };
    let (r, mut link) = start(knobs.clone(), config, &f, &mut nvm);
    assert_eq!(r.unwrap_err(), Error::Timeout(Stage::Baud));
    let chip = &link.port().chip;
    assert!(chip.baud_reply_dropped && chip.patch.is_empty());

    let mut nvm = fake::nvm_set();
    let (r, _) = start(knobs, Config::default(), &f, &mut nvm);
    r.unwrap();
}

/// Junk before every vendor event from the baud reply on, in the baud switch and through both
/// downloads: an unknown byte, a command type byte (never sent by a controller) and `04 01 20`,
/// an event header with a code the start-up never gets, which would take the next 32 bytes.
#[test]
fn junk_before_each_reply_is_skipped_through_baud_patch_and_nvm() {
    let f = patch(SMALL_BODY, 3);
    let mut nvm = fake::nvm_file(&[(40, &[7; 600])]);
    let knobs = Knobs {
        vendor_cc: true,
        baud_reply_cc: Some(0x0000),
        junk_before_replies: vec![0x00, 0x01, 0x20, 0xc0, 0x04, 0x01, 0x20],
        ..Knobs::default()
    };
    let (r, mut link) = start(knobs, Config::default(), &f, &mut nvm);
    let r = r.unwrap();
    assert_eq!((r.patch_replies, r.nvm_segments), (1, 3));
    assert!(link.port().chip.ibs_active());
    // Seven bytes before the baud reply, the patch's last answer and three NVM answers.
    assert_eq!((r.stale_bytes, r.skipped), (0, 5 * 7));
    // Every Command Complete after a vendor event was dropped, not taken as an answer.
    assert!(r.events_dropped >= 5, "{}", r.events_dropped);
    assert!(!link.port().chip.confused);
}

/// A plausible vendor header in the junk (`04 ff 07`) would take the next 7 bytes, the real reply
/// among them. During start-up a whole event that begins inside it wins.
#[test]
fn a_whole_event_inside_a_false_vendor_header_is_taken() {
    let f = patch(SMALL_BODY, 3);
    let mut nvm = fake::nvm_set();
    let knobs = Knobs { vendor_cc: true, junk_before_replies: vec![0x04, 0xff, 0x07], ..Knobs::default() };
    let (r, _) = start(knobs, Config::default(), &f, &mut nvm);
    let r = r.unwrap();
    assert_eq!(r.patch_replies, 1);
    assert!(r.skipped >= 3 * 2, "{}", r.skipped);
}

#[test]
fn baud_reply_at_wrong_speed() {
    let mut nvm = fake::nvm_set();
    let f = patch(500, 3);
    let knobs = Knobs { baud_reply_at_old_speed: true, ..Knobs::default() };
    let (r, mut link) = start(knobs, Config::default(), &f, &mut nvm);
    assert_eq!(r.unwrap_err(), Error::Timeout(Stage::Baud));
    let chip = &link.port().chip;
    assert!(chip.lost > 0);
    assert_eq!(chip.baud(), 3_200_000);
    assert!(chip.patch.is_empty());
}

#[test]
fn segment_error_codes() {
    let f = patch(SMALL_BODY, 3);
    let mut nvm = fake::nvm_set();
    let (r, _) = start(Knobs { patch_result: 0x11, ..Knobs::default() }, Config::default(), &f, &mut nvm);
    assert_eq!(
        r.unwrap_err(),
        Error::Segment { stage: Stage::Patch, index: 4, error: ReplyError::SegmentResult(0x11) }
    );

    let mut nvm = fake::nvm_file(&[(40, &[7; 300])]);
    let (r, mut link) =
        start(Knobs { nvm_result: Some((1, 0x22)), ..Knobs::default() }, Config::default(), &f, &mut nvm);
    assert_eq!(r.unwrap_err(), Error::Segment { stage: Stage::Nvm, index: 1, error: ReplyError::SegmentResult(0x22) });
    assert!(!link.port().chip.commands().any(|(o, _, _)| o == 0x0C03), "no reset after a refused segment");
}

#[test]
fn version_reply_errors() {
    let f = patch(10, 3);
    for (reply, want) in [
        (vec![0, 2, 1], ReplyError::Length { got: 3, want: 14 }),
        ([vec![0, 3], vec![1; 12]].concat(), ReplyError::WrongPacket { cresp: 0, rtype: 3 }),
        ([vec![0, 2], vec![1; 8], vec![0; 4]].concat(), ReplyError::ZeroVersion),
    ] {
        let mut nvm = fake::nvm_set();
        let (r, _) = start(Knobs { version_reply: Some(reply), ..Knobs::default() }, Config::default(), &f, &mut nvm);
        assert_eq!(r.unwrap_err(), Error::Version(want));
    }
}

#[test]
fn ibs_after_reset() {
    let f = patch(300, 3);
    let mut nvm = fake::nvm_unset();
    let (r, mut link) = start(Knobs::default(), Config::default(), &f, &mut nvm);
    r.unwrap();
    let t0 = link.port().now_us() / 1000;
    // The controller goes to sleep after its own idle time.
    fake::pump(&mut link, t0 + 300);
    assert_eq!(link.ibs().rx(), Rx::Asleep);
    assert_eq!(link.port().chip.ibs_counts.sent_sleeps, 1);

    // Read_Local_Version: the host wakes the controller first.
    link.send_command(0x1001, &[]).unwrap();
    let got = fake::pump(&mut link, t0 + 350);
    assert_eq!(got, [(PacketType::Event, vec![0x0E, 4, 1, 0x01, 0x10, 0])]);
    let c = link.ibs().counters();
    assert_eq!((c.sent_wakes, c.received_wake_acks, c.received_wakes, c.sent_wake_acks), (1, 1, 2, 2));
    assert!(matches!(link.ibs().tx(), Tx::Awake { .. }));
    // Host idle 2 s: sleep.
    fake::pump(&mut link, t0 + 300 + 2_100);
    assert_eq!(link.ibs().counters().sent_sleeps, 1);
    assert_eq!(link.ibs().tx(), Tx::Asleep);
    assert_eq!(link.port().chip.ibs_counts.received_sleeps, 1);
    // And again.
    link.send_command(0x1009, &[]).unwrap();
    let got = fake::pump(&mut link, t0 + 2_500);
    assert_eq!(got.len(), 1);
    assert_eq!(link.ibs().counters().sent_wakes, 2);
    assert!(!link.port().chip.log.iter().any(|r| matches!(r, Record::DroppedAsleep(_))));
}

#[test]
fn ibs_wake_retransmit() {
    let f = patch(300, 3);
    let mut nvm = fake::nvm_set();
    let (r, mut link) = start(Knobs { ignore_wakes: 1, ..Knobs::default() }, Config::default(), &f, &mut nvm);
    r.unwrap();
    let t0 = link.port().now_us() / 1000;
    link.send_command(0x1001, &[]).unwrap();
    let got = fake::pump(&mut link, t0 + 99);
    assert!(got.is_empty());
    let got = fake::pump(&mut link, t0 + 150);
    assert_eq!(got.len(), 1);
    assert_eq!(link.ibs().counters().sent_wakes, 2);
    assert_eq!(link.port().chip.ibs_counts.ignored_wakes, 1);
}

#[test]
fn packets_without_wake_are_dropped_by_the_chip() {
    let f = patch(300, 3);
    let mut nvm = fake::nvm_set();
    let (r, mut link) = start(Knobs::default(), Config::default(), &f, &mut nvm);
    r.unwrap();
    let t0 = link.port().now_us() / 1000;
    link.set_ibs(false);
    link.send_command(0x1001, &[]).unwrap();
    assert!(fake::pump(&mut link, t0 + 300).is_empty());
    assert!(link.port().chip.log.iter().any(|r| matches!(r, Record::DroppedAsleep(_))));
}

#[test]
fn shutdown_after_startup() {
    let f = patch(300, 3);
    let mut nvm = fake::nvm_set();
    let (r, link) = start(Knobs::default(), Config::default(), &f, &mut nvm);
    r.unwrap();
    let mut sd = Shutdown::new(link, true, 1_000);
    let rep = run_shutdown(&mut sd);
    assert_eq!(rep, ShutdownReport { pre_shutdown_answered: true, pulse_sent: true });
    let port = sd.into_port();
    assert!(!port.chip.powered());
    assert_eq!(port.chip.commands().last().map(|c| c.0), Some(0xFC08));
    assert_eq!(port.chip.log.last(), Some(&Record::Pulse { byte: 0xC0, baud: 2400, flow: false }));
    assert_eq!(port.lines.last().map(|l| l.1), Some(Line::Boot2400NoFlow));
    assert_eq!(port.busy_line_changes, 0);
}

// ---- Transport for the host stack (Link::send, Link::recv) ----

/// Receive with [`Link::recv`] until `until_ms`, advancing the fake clock, as `fake::pump` does
/// with `poll`.
fn recv_until(link: &mut Link<FakePort>, until_ms: u64) -> Vec<(PacketType, Vec<u8>)> {
    let mut got = Vec::new();
    loop {
        while let Some(p) = link.recv().expect("fake port") {
            got.push(p);
        }
        let now = link.port().now_us();
        if now >= until_ms * 1000 {
            return got;
        }
        let mut next = until_ms * 1000;
        if let Some(t) = link.port().next_event() {
            next = next.min(t);
        }
        if let Some(t) = link.deadline() {
            next = next.min(t * 1000);
        }
        link.port().advance_to_us(next.max(now + 1));
    }
}

#[test]
fn transport_round_trips_against_the_fake_chip_after_startup() {
    let f = patch(300, 3);
    let mut nvm = fake::nvm_set();
    let (r, mut link) = start(Knobs::default(), Config::default(), &f, &mut nvm);
    r.unwrap();
    assert!(link.ibs_enabled());
    let t0 = link.port().now_us() / 1000;
    // The controller sleeps first, so every packet below needs a wake in each direction.
    assert!(recv_until(&mut link, t0 + 300).is_empty());
    assert_eq!(link.port().chip.ibs_counts.sent_sleeps, 1);

    // Read_Local_Version, then LE_Read_Buffer_Size, one at a time as bt-host's single command
    // credit sends them: opcode, length, parameters.
    link.send(PacketType::Command, &[0x01, 0x10, 0]).unwrap();
    assert_eq!(recv_until(&mut link, t0 + 350), [(PacketType::Event, vec![0x0E, 4, 1, 0x01, 0x10, 0])]);
    link.send(PacketType::Command, &[0x02, 0x20, 0]).unwrap();
    assert_eq!(recv_until(&mut link, t0 + 400), [(PacketType::Event, vec![0x0E, 4, 1, 0x02, 0x20, 0])]);
    // ACL out: the chip receives exactly these bytes as one ACL packet.
    let acl = [0x40, 0x00, 5, 0, 1, 0, 4, 0, 0x0A];
    link.send(PacketType::Acl, &acl).unwrap();
    assert!(recv_until(&mut link, t0 + 500).is_empty());

    let chip = &link.port().chip;
    let commands: Vec<_> = chip.commands().map(|(op, p, _)| (op, p.to_vec())).collect();
    assert_eq!(commands[commands.len() - 2..], [(0x1001, vec![]), (0x2002, vec![])]);
    assert_eq!(chip.log.last(), Some(&Record::Acl(acl.to_vec())));
    assert!(!chip.log.iter().any(|r| matches!(r, Record::DroppedAsleep(_))));
    assert_eq!(chip.framing_errors, 0);
    // Sleep bytes went both ways, and none came out of recv.
    let c = link.ibs().counters();
    assert!(c.sent_wakes >= 1 && c.received_wake_acks >= 1 && c.received_wakes >= 1 && c.received_sleeps >= 1);
    assert_eq!(link.stats().framing_errors, 0);
}

// ---- Link queues ----

/// A port whose transmitter can be blocked, with injected input and a set clock.
#[derive(Default)]
struct TestPort {
    now: u64,
    blocked: bool,
    inbox: alloc::collections::VecDeque<u8>,
    sent: Vec<u8>,
}

impl Port for TestPort {
    type Error = ();
    fn send(&mut self, bytes: &[u8]) -> Result<usize, ()> {
        if self.blocked {
            return Ok(0);
        }
        self.sent.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, ()> {
        let n = buf.len().min(self.inbox.len());
        for (slot, b) in buf.iter_mut().zip(self.inbox.drain(..n)) {
            *slot = b;
        }
        Ok(n)
    }
    fn set_line(&mut self, _: Line) -> Result<(), ()> {
        Ok(())
    }
    fn tx_empty(&mut self) -> Result<bool, ()> {
        Ok(!self.blocked)
    }
    fn flush_tx(&mut self) -> Result<(), ()> {
        Ok(())
    }
    fn now_ms(&mut self) -> u64 {
        self.now
    }
}

#[test]
fn link_holds_packets_and_keeps_room_for_sleep_bytes() {
    let mut link = Link::new(TestPort { blocked: true, ..TestPort::default() });
    link.set_ibs(true);
    let params = [0x5A; 200];
    let mut queued = 0;
    while link.send_command(0xFC00, &params).is_ok() {
        queued += 1;
    }
    assert_eq!(queued, 9);
    assert_eq!(link.send_command(0xFC00, &params), Err(crate::link::LinkError::QueueFull));
    // The controller wakes while the queues are full: the acknowledgement still fits.
    link.port().inbox.extend([h4::IBS_WAKE, 0x04, 0x0E, 0x03, 0x01, 0x00, 0x00]);
    assert_eq!(link.poll().unwrap().map(|p| p.kind), Some(PacketType::Event));
    link.port().blocked = false;
    link.port().now = 50;
    assert!(link.poll().unwrap().is_none());
    // Wake first, then the acknowledgement; the packets stay held until the wake is answered.
    assert_eq!(core::mem::take(&mut link.port().sent), [h4::IBS_WAKE, h4::IBS_WAKE_ACK]);
    link.port().inbox.push_back(h4::IBS_WAKE_ACK);
    assert!(link.poll().unwrap().is_none());
    let sent = core::mem::take(&mut link.port().sent);
    assert_eq!(sent.len(), queued * 204);
    assert!(sent.chunks(204).all(|f| f[..4] == [1, 0, 0xFC, 200] && f[4..] == params));
    assert!(link.idle());
    // A byte that starts no packet is counted and skipped.
    link.port().inbox.extend([0x07, 0x04, 0x0E, 0x03, 0x01, 0x00, 0x00]);
    assert!(link.poll().unwrap().is_some());
    assert_eq!(link.stats().framing_errors, 1);
}

#[test]
fn transport_adds_and_strips_the_h4_type_byte_and_keeps_sleep_bytes_inside() {
    let mut link = Link::new(TestPort::default());
    link.set_ibs(true);
    // Out: the link adds one type byte, behind a wake; nothing else.
    link.send(PacketType::Command, &[0x03, 0x0C, 0]).unwrap();
    assert_eq!(core::mem::take(&mut link.port().sent), [h4::IBS_WAKE]);
    link.port().inbox.push_back(h4::IBS_WAKE_ACK);
    assert_eq!(link.recv().unwrap(), None);
    assert_eq!(core::mem::take(&mut link.port().sent), [h4::COMMAND, 0x03, 0x0C, 0]);
    link.send(PacketType::Acl, &[0x40, 0x00, 1, 0, 0x55]).unwrap();
    assert_eq!(core::mem::take(&mut link.port().sent), [h4::ACL, 0x40, 0x00, 1, 0, 0x55]);
    // In: sleep bytes around and between packets are answered here; packets come out without
    // their type byte.
    link.port().inbox.extend([h4::IBS_WAKE, h4::EVENT, 0x0E, 4, 1, 0x03, 0x0C, 0, h4::IBS_SLEEP]);
    link.port().inbox.extend([h4::IBS_WAKE, h4::ACL, 0x40, 0x20, 2, 0, 0xAB, 0xCD]);
    assert_eq!(link.recv().unwrap(), Some((PacketType::Event, vec![0x0E, 4, 1, 0x03, 0x0C, 0])));
    assert_eq!(link.recv().unwrap(), Some((PacketType::Acl, vec![0x40, 0x20, 2, 0, 0xAB, 0xCD])));
    assert_eq!(link.recv().unwrap(), None);
    let c = link.ibs().counters();
    assert_eq!((c.received_wakes, c.received_sleeps), (2, 1));
    assert_eq!(c.sent_wake_acks, 2);
    // A malformed packet is refused before anything is queued.
    assert!(matches!(link.send(PacketType::Command, &[0x03, 0x0C, 5]), Err(crate::link::LinkError::Frame(_))));
}

// ---- A transmit that never finishes (bt-stage3-1) ----

/// The kernel UART as the phone's bt-stage3-1 left it: a transmit command
/// that never finishes, so every line change is refused (UART_LINE Busy) and
/// nothing new is taken, until the transmit is flushed.
#[derive(Default)]
struct StuckPort {
    now: u64,
    stuck: bool,
    flushes: u32,
    line: Option<Line>,
    sent: Vec<(Line, u8)>,
}

impl Port for StuckPort {
    type Error = &'static str;
    fn send(&mut self, bytes: &[u8]) -> Result<usize, &'static str> {
        if self.stuck {
            return Ok(0);
        }
        let line = self.line.ok_or("no line")?;
        self.sent.extend(bytes.iter().map(|&b| (line, b)));
        Ok(bytes.len())
    }
    fn recv(&mut self, _: &mut [u8]) -> Result<usize, &'static str> {
        Ok(0)
    }
    fn set_line(&mut self, line: Line) -> Result<(), &'static str> {
        if self.stuck {
            return Err("Busy");
        }
        self.line = Some(line);
        Ok(())
    }
    fn tx_empty(&mut self) -> Result<bool, &'static str> {
        Ok(!self.stuck)
    }
    fn flush_tx(&mut self) -> Result<(), &'static str> {
        self.flushes += 1;
        self.stuck = false;
        Ok(())
    }
    fn now_ms(&mut self) -> u64 {
        self.now += 1;
        self.now
    }
}

#[test]
fn a_stuck_transmit_is_flushed_before_each_power_byte() {
    // Start-up's first step: flush (hci_qca.c qca_send_power_pulse), 2400
    // baud without flow, then 0xC0.
    let mut s = Startup::new(StuckPort { stuck: true, ..StuckPort::default() }, Config::default());
    assert_eq!(s.step(), Ok(Step::Busy));
    assert_eq!(s.port().flushes, 1);
    assert_eq!(s.port().sent, [(Line::Boot2400NoFlow, 0xC0)]);
    // Shutdown after a failed start-up (no pre-shutdown): flush, then the
    // power-off byte, which is reported sent.
    let mut sd = Shutdown::new(Link::new(StuckPort { stuck: true, ..StuckPort::default() }), false, 1_000);
    let report = loop {
        match sd.step() {
            Ok(Step::Done) => break sd.report().unwrap(),
            Ok(_) => {}
            Err(e) => panic!("shutdown failed {e:?}"),
        }
    };
    assert_eq!(report, ShutdownReport { pre_shutdown_answered: false, pulse_sent: true });
    let port = sd.into_port();
    assert_eq!(port.flushes, 1);
    assert_eq!(port.sent, [(Line::Boot2400NoFlow, 0xC0)]);
}

#[test]
fn fake_flush_drops_queued_bytes_and_lets_the_leaving_one_finish() {
    // Three bytes at 2400 baud take 12.5 ms; flushed 1 ms in, only the first (4.2 ms) finishes.
    let mut port = FakePort::new(Knobs::default());
    port.set_line(Line::Boot2400NoFlow).unwrap();
    port.send(&[1, 2, 3]).unwrap();
    let t0 = port.now_us();
    port.advance_to_us(t0 + 1_000);
    port.flush_tx().unwrap();
    assert!(!port.tx_empty().unwrap());
    port.advance_to_us(t0 + 4_300);
    assert!(port.tx_empty().unwrap());
    assert_eq!(port.next_event(), port.chip.next_event(port.rts_ready()));
}
