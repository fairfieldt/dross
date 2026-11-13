use crate::{
    Error,
    board_data,
    handshake::{Action, CLIENT_PORT, Handshake, MSA_ASSIGN_DELAY_NS, REQUEST_NS, Stage},
    qmi::{Builder, Kind, Message},
    qrtr::{Address, Packet, Server},
    wlfw::{self, MsaRange, MsaRegion},
};
use alloc::{vec, vec::Vec};
const LOCAL: Address = Address { node: 1, port: CLIENT_PORT };
const REMOTE: Address = Address { node: 0, port: 83 };
const MS: u64 = 1_000_000;
fn grant() -> MsaRange {
    MsaRange::new(0x8df00000, 0x100000).unwrap()
}
fn start(now: u64) -> Handshake {
    let server = Server { service: 0x45, instance: 1, address: REMOTE };
    Handshake::new(LOCAL, server, grant(), now, now + 5_000 * MS).unwrap()
}
fn wrap(body: &[u8]) -> Vec<u8> {
    Packet { kind: 1, source: REMOTE, destination: LOCAL, confirm_rx: false, body }.encode().unwrap()
}
/// Response with QMI result/error and extra TLVs, as the WLFW service sends it.
fn reply(txn: u16, id: u16, result: u16, error: u16, fields: &[(u8, Vec<u8>)]) -> Vec<u8> {
    let mut b = Builder::new(Kind::Response, txn, id);
    let mut status = result.to_le_bytes().to_vec();
    status.extend_from_slice(&error.to_le_bytes());
    b.field(2, &status).unwrap();
    for (tag, value) in fields {
        b.field(*tag, value).unwrap();
    }
    wrap(&b.finish())
}
fn indication(id: u16) -> Vec<u8> {
    wrap(&Builder::new(Kind::Indication, 0, id).finish())
}
/// Next request: (transaction, message id, QMI body bytes).
fn sent(h: &mut Handshake, now: u64) -> (u16, u16, Vec<u8>) {
    let Action::Send(bytes) = h.next(now).unwrap() else { panic!("no request at {:?}", h.stage()) };
    let packet = Packet::parse(&bytes).unwrap();
    assert_eq!((packet.source, packet.destination), (LOCAL, REMOTE));
    let m = Message::parse(packet.body).unwrap();
    assert_eq!(m.kind, Kind::Request);
    (m.transaction, m.id, packet.body.to_vec())
}
fn regions(list: &[(u64, u32, u8)]) -> Vec<u8> {
    let mut v = vec![list.len() as u8];
    for (base, size, secure) in list {
        v.extend_from_slice(&base.to_le_bytes());
        v.extend_from_slice(&size.to_le_bytes());
        v.push(*secure);
    }
    v
}
fn capability(board: u32) -> Vec<(u8, Vec<u8>)> {
    let mut chip = 0x30214u32.to_le_bytes().to_vec();
    chip.extend_from_slice(&0x4001u32.to_le_bytes());
    vec![(0x10, chip), (0x11, board.to_le_bytes().to_vec()), (0x12, 0x40670000u32.to_le_bytes().to_vec())]
}
/// Drive through CAP; returns the time reached.
fn through_capabilities(h: &mut Handshake, board: u32) -> u64 {
    let mut now = 10 * MS;
    let (t, id, body) = sent(h, now);
    assert_eq!((t, id), (1, wlfw::IND_REGISTER));
    // client_id KNEL, fw_ready_enable and msa_ready_enable, as ath10k sends them.
    assert_eq!(&body[7..], &[0x10, 1, 0, 1, 0x13, 1, 0, 1, 0x15, 4, 0, 0x4c, 0x45, 0x4e, 0x4b]);
    assert_eq!(h.next(now).unwrap(), Action::Wait, "one request at a time");
    h.receive(&reply(t, id, 0, 0, &[(0x10, 0u64.to_le_bytes().to_vec())]), now);
    let (t, id, body) = sent(h, now);
    assert_eq!((t, id), (2, wlfw::HOST_CAPABILITIES));
    assert_eq!(&body[7..], &[0x10, 1, 0, 0], "8-bit daemon_support quirk");
    // Older firmware's NOT_SUPPORTED is not fatal (ath10k_qmi_host_cap_send_sync).
    h.receive(&reply(t, id, 1, wlfw::QMI_ERR_NOT_SUPPORTED, &[]), now);
    let (t, id, body) = sent(h, now);
    assert_eq!((t, id), (3, wlfw::MSA_INFO));
    assert_eq!(&body[7..], &[1, 8, 0, 0, 0, 0xf0, 0x8d, 0, 0, 0, 0, 2, 4, 0, 0, 0, 0x10, 0]);
    let list = [(0x8df00000, 0x40000, 0), (0x8df40000, 0xc0000, 1)];
    h.receive(&reply(t, id, 0, 0, &[(3, regions(&list))]), now);
    assert_eq!(h.stage(), Stage::MsaAssign);
    // ath10k sleeps 20 ms before the XPU update.
    assert_eq!(h.next(now).unwrap(), Action::Wait);
    assert_eq!(h.next(now + MSA_ASSIGN_DELAY_NS - 1).unwrap(), Action::Wait);
    now += MSA_ASSIGN_DELAY_NS;
    let first = MsaRegion { base: 0x8df00000, size: 0x40000, secure: false };
    let second = MsaRegion { base: 0x8df40000, size: 0xc0000, secure: true };
    assert_eq!(h.next(now).unwrap(), Action::Assign(first));
    assert_eq!(h.next(now).unwrap(), Action::Assign(first), "no MSA_READY before the SCM receipt");
    h.assigned(first).unwrap();
    assert_eq!(h.next(now).unwrap(), Action::Assign(second));
    h.assigned(second).unwrap();
    let (t, id, body) = sent(h, now);
    assert_eq!((t, id, body.len()), (4, wlfw::MSA_READY, 7));
    // A rejected MSA_READY is logged and start-up continues, as in Linux.
    h.receive(&reply(t, id, 1, 3, &[]), now);
    let (t, id, body) = sent(h, now);
    assert_eq!((t, id, body.len()), (5, wlfw::CAPABILITIES, 7));
    h.receive(&reply(t, id, 0, 0, &capability(board)), now);
    assert_eq!(h.stage(), Stage::MsaReadyInd);
    let o = h.observed();
    assert_eq!(o.host_cap_supported, Some(false));
    assert_eq!(o.regions, [Some(first), Some(second)]);
    assert_eq!(o.msa_ready_error, Some(Error::Remote { result: 1, error: 3 }));
    let identity = o.identity.unwrap();
    assert_eq!((identity.chip_id, identity.chip_family, identity.board_id), (0x30214, 0x4001, board));
    now
}
#[test]
fn ath10k_order_from_arrival_to_fw_ready() {
    let mut h = start(0);
    let mut now = through_capabilities(&mut h, 0x0b);
    // Board data waits for the MSA_READY indication.
    assert_eq!(h.next(now).unwrap(), Action::Wait);
    h.receive(&indication(wlfw::MSA_READY_IND), now);
    assert_eq!(h.next(now).unwrap(), Action::Board(0x0b));
    assert_eq!(h.next(now).unwrap(), Action::Board(0x0b));
    let board: Vec<u8> = (0..board_data::FILE_BYTES).map(|i| i as u8).collect();
    h.board(board.clone()).unwrap();
    let mut offset = 0;
    for segment in 0..4u32 {
        let (t, id, body) = sent(&mut h, now);
        assert_eq!((t, id), (6 + segment as u16, wlfw::BOARD_DOWNLOAD));
        let m = Message::parse(&body).unwrap();
        assert_eq!(m.field(0x10).unwrap().unwrap(), &[0; 4], "ath10k file_id 0");
        assert_eq!(m.field(0x11).unwrap().unwrap(), &19152u32.to_le_bytes());
        assert_eq!(m.field(0x12).unwrap().unwrap(), &segment.to_le_bytes());
        let data = m.field(0x13).unwrap().unwrap();
        let n = u16::from_le_bytes([data[0], data[1]]) as usize;
        assert_eq!(n, if segment < 3 { 6144 } else { 19152 - 3 * 6144 });
        assert_eq!(&data[2..], &board[offset..offset + n]);
        offset += n;
        let end = segment == 3;
        assert_eq!(m.field(0x14).unwrap().unwrap(), &[u8::from(end)]);
        // Final-segment BDF CRC failure is tolerated (ath10k_qmi_bdf_dnld_send_sync).
        h.receive(&reply(t, id, u16::from(end), u16::from(end), &[]), now);
    }
    let (t, id, body) = sent(&mut h, now);
    assert_eq!((t, id), (10, wlfw::CAL_REPORT));
    assert_eq!(&body[7..], &[1, 1, 0, 0], "meta_data_len 0, no cal data");
    // FW_READY may arrive before the cal report response; Linux handles it after.
    h.receive(&indication(wlfw::FW_READY), now);
    h.receive(&indication(0x38), now);
    assert_eq!(h.stage(), Stage::CalReport);
    h.receive(&reply(t, id, 1, 2, &[]), now);
    now += MS;
    assert_eq!(h.next(now).unwrap(), Action::PowerUp);
    let o = h.observed();
    assert_eq!((o.stage, o.board_sent, o.board_segments, o.board_tolerated), (Stage::PowerUp, 4, 4, Some(1)));
    assert_eq!((o.cal_error, o.other_indications, o.last_indication), (Some(Error::Remote { result: 1, error: 2 }), 1, Some(0x38)));
    assert_eq!((o.sent, o.fw_ready_at, o.ready_at, o.failure), (10, Some(now), None, None));
    mode_on(&mut h, now, 11);
}
/// ath10k_snoc_hif_power_up after FW_READY: rails, WLAN_CFG, WLAN_MODE(mission).
fn mode_on(h: &mut Handshake, mut now: u64, first: u16) {
    // Nothing is sent until the executor reports the acknowledged votes.
    assert_eq!(h.next(now).unwrap(), Action::PowerUp);
    assert_eq!(h.next(now).unwrap(), Action::PowerUp);
    now += MS;
    h.powered(now).unwrap();
    let (t, id, _) = sent(h, now);
    assert_eq!((t, id), (first, wlfw::WLAN_CONFIG));
    h.receive(&reply(t, id, 0, 0, &[]), now);
    let (t, id, _) = sent(h, now);
    assert_eq!((t, id), (first + 1, wlfw::WLAN_MODE));
    h.receive(&reply(t, id, 0, 0, &[]), now);
    assert_eq!(h.next(now).unwrap(), Action::Ready);
    assert_eq!(h.next(now).unwrap(), Action::Ready);
    assert_eq!(h.powered(now), Err(Error::Correlation), "one power-up receipt");
}
#[test]
fn mode_on_sends_the_snoc_configuration_then_mission_mode() {
    let mut h = start(0);
    let (t, id, _) = sent(&mut h, 0);
    // An already ready firmware goes straight to power-up (server_arrive).
    h.receive(&reply(t, id, 0, 0, &[(0x10, wlfw::FW_STATUS_READY.to_le_bytes().to_vec())]), 0);
    assert_eq!(h.next(1).unwrap(), Action::PowerUp);
    assert_eq!(h.observed().fw_ready_at, Some(0));
    h.powered(2).unwrap();
    let (t, id, body) = sent(&mut h, 3);
    assert_eq!((t, id), (2, wlfw::WLAN_CONFIG));
    assert_eq!(body, crate::wlfw::Request::Configuration(crate::snoc::configuration()).encode(2).unwrap());
    assert_eq!(h.next(3).unwrap(), Action::Wait, "one request at a time");
    h.receive(&reply(t, id, 0, 0, &[]), 4);
    let (t, id, body) = sent(&mut h, 5);
    assert_eq!((t, id), (3, wlfw::WLAN_MODE));
    // mode QMI_WLFW_MISSION_V01 (0), hw_debug_valid 1, hw_debug 0.
    assert_eq!(&body[7..], &[1, 4, 0, 0, 0, 0, 0, 0x10, 1, 0, 0]);
    h.receive(&reply(t, id, 0, 0, &[]), 6);
    assert_eq!(h.next(7).unwrap(), Action::Ready);
    let o = h.observed();
    assert_eq!((o.stage, o.sent, o.powered_at, o.config_at, o.ready_at), (Stage::Ready, 3, Some(2), Some(4), Some(6)));
    assert_eq!(o.failure, None);
}
#[test]
fn rejected_configuration_or_mode_stops_before_mission() {
    for (stage, reject) in [(Stage::WlanConfig, 0), (Stage::WlanMode, 1)] {
        let mut h = start(0);
        let (t, id, _) = sent(&mut h, 0);
        h.receive(&reply(t, id, 0, 0, &[(0x10, wlfw::FW_STATUS_READY.to_le_bytes().to_vec())]), 0);
        assert_eq!(h.next(1).unwrap(), Action::PowerUp);
        h.powered(1).unwrap();
        for step in 0..=reject {
            let (t, id, _) = sent(&mut h, 2);
            if step == reject {
                h.receive(&reply(t, id, 1, 0x1f, &[]), 3);
            } else {
                h.receive(&reply(t, id, 0, 0, &[]), 3);
            }
        }
        assert_eq!(h.observed().failure, Some((stage, Error::Remote { result: 1, error: 0x1f })));
        assert!(h.next(4).is_err());
        assert_eq!(h.observed().ready_at, None);
    }
    // A mode request left unanswered is bounded like every other request.
    let mut h = start(0);
    let (t, id, _) = sent(&mut h, 0);
    h.receive(&reply(t, id, 0, 0, &[(0x10, wlfw::FW_STATUS_READY.to_le_bytes().to_vec())]), 0);
    h.next(0).unwrap();
    h.powered(0).unwrap();
    let (t, id, _) = sent(&mut h, 0);
    h.receive(&reply(t, id, 0, 0, &[]), 0);
    sent(&mut h, 0);
    assert_eq!(h.next(REQUEST_NS), Err(Error::Uncertain));
    assert_eq!(h.observed().failure, Some((Stage::WlanMode, Error::Uncertain)));
}
#[test]
fn power_up_receipt_only_at_its_stage() {
    let mut h = start(0);
    assert_eq!(h.powered(0), Err(Error::Correlation));
    assert_eq!(h.observed().failure, Some((Stage::Register, Error::Correlation)));
}
#[test]
fn rejections_stop_at_their_stage() {
    // IND_REGISTER and HOST_CAP (other than NOT_SUPPORTED) rejections are fatal.
    let mut h = start(0);
    let (t, id, _) = sent(&mut h, 0);
    h.receive(&reply(t, id, 1, 5, &[]), 0);
    assert_eq!(h.next(0), Err(Error::Remote { result: 1, error: 5 }));
    assert_eq!(h.observed().failure, Some((Stage::Register, Error::Remote { result: 1, error: 5 })));
    let mut h = start(0);
    let (t, id, _) = sent(&mut h, 0);
    h.receive(&reply(t, id, 0, 0, &[]), 0);
    let (t, id, _) = sent(&mut h, 0);
    h.receive(&reply(t, id, 1, 4, &[]), 0);
    assert_eq!(h.observed().failure, Some((Stage::HostCap, Error::Remote { result: 1, error: 4 })));
    // A non-final BDF failure is fatal; the final one is tolerated (tested above).
    let mut h = start(0);
    let now = through_capabilities(&mut h, 0xff);
    h.receive(&indication(wlfw::MSA_READY_IND), now);
    assert_eq!(h.next(now).unwrap(), Action::Board(0xff));
    h.board(vec![7; 7000]).unwrap();
    let (t, id, _) = sent(&mut h, now);
    h.receive(&reply(t, id, 1, 1, &[]), now);
    assert_eq!(h.observed().failure, Some((Stage::BoardData, Error::Remote { result: 1, error: 1 })));
    assert!(h.next(now).is_err());
}
#[test]
fn msa_outside_grant_or_wrong_receipt_never_reaches_msa_ready() {
    let mut h = start(0);
    for _ in 0..2 {
        let (t, id, _) = sent(&mut h, 0);
        h.receive(&reply(t, id, 0, 0, &[]), 0);
    }
    let (t, id, _) = sent(&mut h, 0);
    h.receive(&reply(t, id, 0, 0, &[(3, regions(&[(0x8e000000, 0x1000, 0)]))]), 0);
    assert_eq!(h.observed().failure, Some((Stage::MsaInfo, Error::Range)));
    let mut h = start(0);
    let now = MSA_ASSIGN_DELAY_NS;
    for _ in 0..2 {
        let (t, id, _) = sent(&mut h, 0);
        h.receive(&reply(t, id, 0, 0, &[]), 0);
    }
    let (t, id, _) = sent(&mut h, 0);
    h.receive(&reply(t, id, 0, 0, &[(3, regions(&[(0x8df00000, 0x1000, 1)]))]), 0);
    assert_eq!(h.next(0).unwrap(), Action::Wait);
    assert!(matches!(h.next(now).unwrap(), Action::Assign(_)));
    let wrong = MsaRegion { base: 0x8df00000, size: 0x1000, secure: false };
    assert_eq!(h.assigned(wrong), Err(Error::Correlation));
    assert!(h.next(now).is_err());
}
#[test]
fn silent_firmware_is_bounded_per_request_and_overall() {
    let mut h = start(0);
    sent(&mut h, 0);
    assert_eq!(h.next(REQUEST_NS - 1).unwrap(), Action::Wait);
    assert_eq!(h.next(REQUEST_NS), Err(Error::Uncertain));
    assert_eq!(h.observed().failure, Some((Stage::Register, Error::Uncertain)));
    // A late response cannot revive the failed start-up.
    h.receive(&reply(1, wlfw::IND_REGISTER, 0, 0, &[]), REQUEST_NS);
    assert_eq!(h.observed().stage, Stage::Register);
    // Waiting for FW_READY is bounded by the overall deadline.
    let mut h = start(0);
    let now = through_capabilities(&mut h, 0xff);
    assert_eq!(h.next(now).unwrap(), Action::Wait);
    assert_eq!(h.next(5_000 * MS), Err(Error::Uncertain));
    assert_eq!(h.observed().failure, Some((Stage::MsaReadyInd, Error::Uncertain)));
}
#[test]
fn foreign_or_mismatched_responses_fail_without_advancing() {
    let mut h = start(0);
    let (t, _, _) = sent(&mut h, 0);
    h.receive(&reply(t, wlfw::CAPABILITIES, 0, 0, &[]), 0);
    assert_eq!(h.observed().failure, Some((Stage::Register, Error::Correlation)));
    let mut h = start(0);
    let (t, id, _) = sent(&mut h, 0);
    let mut b = Builder::new(Kind::Response, t, id);
    b.field(2, &[0; 4]).unwrap();
    let wrong = Packet { kind: 1, source: Address { node: 0, port: 84 }, destination: LOCAL, confirm_rx: false, body: &b.finish() }
        .encode()
        .unwrap();
    h.receive(&wrong, 0);
    assert_eq!(h.observed().failure, Some((Stage::Register, Error::Correlation)));
}
#[test]
fn board_files_select_only_exact_vendor_names() {
    assert_eq!(&board_data::name(0x0b).unwrap(), b"bdwlan.b0b");
    assert_eq!(&board_data::name(0x3f).unwrap(), b"bdwlan.b3f");
    assert_eq!(&board_data::name(0xff).unwrap(), b"bdwlan.bin");
    for id in [0, 1, 0x05, 0x102, 0x1ff, u32::MAX] {
        assert_eq!(board_data::name(id), None);
        assert_eq!(board_data::index(id), None);
    }
    assert_eq!((board_data::LOGICAL_BYTES, board_data::MODULE_BYTES), (421344, 421888));
    // The table is the manifest: same order, IDs and digests.
    let manifest = include_str!("../BOARD-DATA.json");
    let mut rest = manifest;
    for (id, digest) in board_data::FILES {
        let hex: alloc::string::String = digest.iter().map(|b| alloc::format!("{b:02x}")).collect();
        let at = rest.find(&alloc::format!("\"board_id\": {id},")).unwrap();
        rest = &rest[at..];
        let file = rest.find("\"sha256\": \"").unwrap() + 11;
        assert_eq!(&rest[file..file + 64], hex);
    }
}
#[test]
fn board_bundle_is_verified_before_use() {
    use crate::wlan_asset::ImmutableSource;
    struct Bytes(Vec<u8>);
    unsafe impl ImmutableSource for Bytes {
        fn len(&self) -> u64 {
            self.0.len() as u64
        }
        fn read(&self, offset: u64, out: &mut [u8]) -> crate::Result<()> {
            let start = offset as usize;
            out.copy_from_slice(self.0.get(start..start + out.len()).ok_or(Error::Range)?);
            Ok(())
        }
    }
    assert!(matches!(board_data::BoardData::verify(Bytes(vec![0; 4096])), Err(Error::Length)));
    let zero = vec![0; board_data::MODULE_BYTES as usize];
    assert!(matches!(board_data::BoardData::verify(Bytes(zero)), Err(Error::Correlation)));
}
#[test]
fn tftp_board_file_requests_are_counted_by_class_only() {
    use crate::rfs_request::{Path, inspect};
    assert_eq!(inspect(b"\0\x01/readonly/firmware/image/bdwlan.b0b\0octet\0").path, Path::BoardData);
    assert_eq!(inspect(b"\0\x01/readonly/firmware/image/wlanmdsp.mbn\0octet\0").path, Path::Firmware);
    assert_eq!(inspect(b"\0\x01/readonly/firmware/image/modem.mdt\0octet\0").path, Path::Unknown);
}
