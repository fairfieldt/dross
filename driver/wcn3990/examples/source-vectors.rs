use std::{collections::BTreeMap, fs};
use wcn3990::{
    fifo::{Fifo, Role, Shared},
    glink::Endpoint,
    qmi::Message,
    smem::Smem,
    wlfw::{self, MsaRange, Request},
};
fn main() {
    let file = std::env::args().nth(1).expect("vectors.txt");
    let data = fs::read_to_string(file).unwrap();
    let vectors: BTreeMap<_, Vec<u8>> = data
        .lines()
        .map(|line| {
            let (name, hex) = line.split_once(' ').unwrap();
            let bytes = hex
                .as_bytes()
                .chunks_exact(2)
                .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
                .collect();
            (name, bytes)
        })
        .collect();
    use wcn3990::config::{Configuration, Direction, Pipe, Service, Shadow};
    let pipes = [
        Pipe { number: 0, direction: Direction::Out, entries: 32, max_bytes: 2048, flags: 0 },
        Pipe { number: 2, direction: Direction::In, entries: 64, max_bytes: 2048, flags: 0 },
    ];
    let services = [
        Service { id: 0x100, direction: Direction::Out, pipe: 0 },
        Service { id: 0x100, direction: Direction::In, pipe: 2 },
    ];
    let shadows = [Shadow { pipe: 0, offset: 0x3c }, Shadow { pipe: 2, offset: 0x40 }];
    let config = Configuration { pipes: &pipes, services: &services, shadows: &shadows };
    let board: Vec<_> = (0..6149).map(|v| v as u8).collect();
    for (name, request) in [
        ("indications", Request::Indications),
        ("host-cap-8bit", Request::HostCapabilities),
        ("msa-info", Request::MsaInfo(MsaRange::new(0x8df00000, 0x100000).unwrap())),
        ("msa-ready", Request::MsaReady),
        ("capabilities", Request::Capabilities),
        ("wlan-config", Request::Configuration(config)),
        ("wlan-config-snoc", Request::Configuration(wcn3990::snoc::configuration())),
        ("mission", Request::Mission),
        ("off", Request::Off),
        ("board-first", Request::BoardChunk { board: &board, segment: 0 }),
        ("board-last", Request::BoardChunk { board: &board, segment: 1 }),
    ] {
        let bytes = request.encode(0x1234).unwrap();
        assert_eq!(&bytes, &vectors[name], "{name}");
        for n in 0..bytes.len() {
            assert!(Message::parse(&bytes[..n]).is_err(), "{name} prefix {n}");
        }
        assert!(Message::parse(&bytes).is_ok());
    }
    {
        use wcn3990::wmi::{self, Chunk, ServiceReady};
        let plain = ServiceReady::default();
        assert_eq!(wmi::init(&plain, &[]).unwrap(), vectors["wmi-init-plain"], "wmi-init-plain");
        let mut services = vec![0u32; 32];
        services[16] = 1 << 1;
        services[1] = (1 << 14) | (1 << 19);
        let all = ServiceReady { services, ..ServiceReady::default() };
        assert!(all.rx_full_reorder() && all.tx_ack_rssi() && all.extend_address());
        let chunks = [
            Chunk { req_id: 3, address: 0x1_2345_6000, bytes: 0x8000 },
            Chunk { req_id: 7, address: 0x4000_0000, bytes: 0x100 },
        ];
        assert_eq!(wmi::init(&all, &chunks).unwrap(), vectors["wmi-init-chunks"], "wmi-init-chunks");
        let ours: Vec<u32> = vec![
            wmi::tag::SERVICE_READY_EVENT.into(),
            wmi::tag::HAL_REG_CAPABILITIES.into(),
            wmi::tag::WLAN_HOST_MEM_REQ.into(),
            wmi::tag::READY_EVENT.into(),
            wmi::tag::INIT_CMD.into(),
            wmi::tag::RESOURCE_CONFIG.into(),
            wmi::tag::WLAN_HOST_MEMORY_CHUNK.into(),
            wmi::tag::ARRAY_UINT32.into(),
            wmi::tag::ARRAY_STRUCT.into(),
            wmi::INIT_CMDID,
            wmi::SERVICE_READY_EVENTID,
            wmi::READY_EVENTID,
            wmi::SERVICE_RX_FULL_REORDER,
            wmi::SERVICE_TX_DATA_MGMT_ACK_RSSI,
            wmi::SERVICE_SUPPORT_EXTEND_ADDRESS,
            wmi::MAX_SERVICE,
            wmi::ABI[0],
            wmi::ABI[1],
            wmi::ABI[2],
            wmi::ABI[3],
            wmi::ABI[4],
            wmi::ABI[5],
            wmi::SVC_RDY_EV_BYTES as u32,
            wmi::HAL_REG_BYTES as u32,
            wmi::MEM_REQ_BYTES as u32,
            wmi::RDY_EV_BYTES as u32,
            wmi::CMD_ID_MASK,
            wmi::NUM_UNITS_IS_NUM_VDEVS,
            wmi::NUM_UNITS_IS_NUM_PEERS,
            wmi::NUM_UNITS_IS_NUM_ACTIVE_PEERS,
            wmi::MAX_MEM_REQS as u32,
            wmi::NUM_VDEVS,
            wmi::NUM_PEERS,
            wmi::MAX_EXT_SERVICE,
        ];
        let bytes: Vec<u8> = ours.iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(bytes, vectors["wmi-constants"], "wmi-constants");
    }
    {
        use wcn3990::{ath_regd, wmi_scan as s};
        let pair = ath_regd::RegPair { reg_domain: 0x3a, ctl_5ghz: 0x30, ctl_2ghz: 0x10, alpha2: *b"US", world: false };
        assert_eq!(s::set_regdomain(&pair), vectors["wmi-set-rd"], "wmi-set-rd");
        let ch = |freq, passive, allow_ibss, ht40plus, radar, antenna_gain, mode| s::Channel {
            freq,
            passive,
            allow_ibss,
            ht40plus,
            radar,
            max_power: 40,
            max_reg_power: 40,
            antenna_gain,
            mode,
        };
        let list = [
            ch(2412, false, true, true, false, 0, s::MODE_11G),
            ch(2467, true, false, false, false, 0, s::MODE_11G),
            ch(5260, true, false, true, true, 3, s::MODE_11A),
        ];
        assert_eq!(s::channel_list(&list).unwrap(), vectors["wmi-chan-list"], "wmi-chan-list");
        let mac = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
        assert_eq!(s::vdev_create(0, s::VDEV_TYPE_STA, 0, mac), vectors["wmi-vdev-create"], "wmi-vdev-create");
        assert_eq!(s::start_passive_scan(0, &[2412, 2467, 5260]).unwrap(), vectors["wmi-start-scan"], "wmi-start-scan");
        let ours: Vec<u32> = vec![
            s::cmd::PDEV_SET_REGDOMAIN,
            s::cmd::SCAN_CHAN_LIST,
            s::cmd::VDEV_CREATE,
            s::cmd::START_SCAN,
            s::event::SCAN,
            s::event::MGMT_RX,
            0x24,
            0x2c,
            0x11,
            s::scan_event::STARTED,
            s::scan_event::COMPLETED,
            s::scan_event::START_FAILED,
            s::scan_event::FOREIGN_CHANNEL,
            s::scan_event::DEQUEUED,
            s::SCAN_EVENT_BYTES as u32,
            s::MGMT_RX_HDR_BYTES as u32,
            4,
            s::NOISE_FLOOR as u32,
            s::VDEV_TYPE_STA,
            s::MODE_11A.into(),
            s::MODE_11G.into(),
        ];
        let bytes: Vec<u8> = ours.iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(bytes, vectors["wmi-scan-constants"], "wmi-scan-constants");
        let pairs: Vec<u8> = ath_regd::REG_DOMAIN_PAIRS
            .iter()
            .flat_map(|p| [p.0.to_le_bytes(), p.1.to_le_bytes(), p.2.to_le_bytes()].concat())
            .collect();
        assert_eq!(pairs, vectors["ath-regpairs"], "ath-regpairs");
        let countries: Vec<u8> =
            ath_regd::COUNTRIES.iter().flat_map(|c| [c.0.to_le_bytes(), c.1.to_le_bytes(), c.2].concat()).collect();
        assert_eq!(countries, vectors["ath-countries"], "ath-countries");
        assert_eq!(s::pdev_set_param(s::pdev_param::RX_CHAIN_MASK, 3), vectors["wmi-pdev-set-param"], "wmi-pdev-set-param");
        let start: Vec<u32> = vec![
            s::PDEV_SET_PARAM_CMDID,
            s::CHAN_INFO_EVENTID,
            0x26,
            s::CHAN_INFO_BYTES as u32,
            s::pdev_param::PMF_QOS,
            s::pdev_param::DYNAMIC_BW,
            s::pdev_param::BURST_ENABLE,
            s::pdev_param::IDLE_PS_CONFIG,
            s::pdev_param::TX_CHAIN_MASK,
            s::pdev_param::RX_CHAIN_MASK,
            s::pdev_param::ARP_AC_OVERRIDE,
            s::pdev_param::ANI_ENABLE,
            s::SERVICE_BURST,
            3,
            u32::from(s::HTT_VERSION_REQUEST[0]),
            0,
        ];
        let bytes: Vec<u8> = start.iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(bytes, vectors["wmi-start-constants"], "wmi-start-constants");
        use wcn3990::htt_rx as h;
        assert_eq!(h::frag_desc_bank(0x1201_0000), vectors["htt-frag-desc-bank"], "htt-frag-desc-bank");
        assert_eq!(h::rx_ring_cfg(0x1200_0000, 0x1200_1000, h::FILL_LEVEL as u16), vectors["htt-rx-ring-cfg"], "htt-rx-ring-cfg");
        assert_eq!(h::aggr_cfg(), vectors["htt-aggr-cfg"], "htt-aggr-cfg");
        let layout: Vec<u32> = vec![
            h::RX_DESC_BYTES as u32,
            4,
            h::RX_DESC_BYTES as u32,
            h::MSDU_EXT_DESC_BYTES as u32,
            h::ATTENTION_MSDU_DONE,
            h::ATTENTION_MGMT_TYPE,
            h::DESC_ALIGN as u32,
            12,
            h::IN_ORD_OFFLOAD.into(),
        ];
        let bytes: Vec<u8> = layout.iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(bytes, vectors["htt-layout"], "htt-layout");
        use wcn3990::{ieee80211 as f, wmi_sta as t};
        assert_eq!(t::vdev_set_param(0, t::vdev_param::DEF_KEYID, 0), vectors["sta-def-keyid"], "sta-def-keyid");
        assert_eq!(t::vdev_set_param(0, t::vdev_param::TX_ENCAP_TYPE, t::TXRX_NATIVE_WIFI), vectors["sta-tx-encap"], "sta-tx-encap");
        let ch = t::VdevChannel { freq: 5240, mode: s::MODE_11A, max_power: 40, max_reg_power: 40, antenna_gain: 0 };
        assert_eq!(t::vdev_start(0, 100, 0, &ch), vectors["sta-vdev-start"], "sta-vdev-start");
        let ap = [0x7e, 0x11, 0x22, 0x33, 0x44, 0x55];
        assert_eq!(t::peer_create(0, ap, t::PEER_TYPE_DEFAULT), vectors["sta-peer-create"], "sta-peer-create");
        let auth = f::auth_open(ap, [0x02, 0xaa, 0xbb, 0xcc, 0xdd, 0xee]);
        assert_eq!(t::mgmt_tx(0, 7, 0x1300_0000, &auth).unwrap(), vectors["sta-mgmt-tx"], "sta-mgmt-tx");
        let ids: Vec<u32> = vec![
            t::cmd::VDEV_START_REQUEST,
            t::cmd::VDEV_SET_PARAM,
            t::cmd::PEER_CREATE,
            t::cmd::MGMT_TX_SEND,
            t::event::VDEV_START_RESP,
            t::event::VDEV_STOPPED,
            t::event::PEER_STA_KICKOUT,
            t::event::MGMT_TX_COMPLETION,
            0x28,
            0x1a7,
            t::vdev_param::BEACON_INTERVAL,
            t::vdev_param::DEF_KEYID,
            t::vdev_param::TX_ENCAP_TYPE,
            t::HTT_T2H_PEER_MAP.into(),
            1,
            3,
            20,
            t::MGMT_TX_COPY_MAX as u32,
        ];
        let bytes: Vec<u8> = ids.iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(bytes, vectors["sta-ids"], "sta-ids");
        // The event parsers read the layouts the fixture reports.
        let mut ev = vec![20, 0, 0xa7, 0x01];
        ev.extend_from_slice(&[7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(t::parse_mgmt_tx_compl(&ev).unwrap(), t::MgmtTxCompl { desc_id: 7, status: 0 });
        let pa = t::PeerAssoc {
            vdev: 0,
            mac: ap,
            aid: 22,
            flags: t::peer_flag::AUTH | t::peer_flag::NEED_PTK_4_WAY,
            caps: 0x1011,
            listen_interval: 1,
            nss: 1,
            phymode: s::MODE_11A.into(),
            legacy_rates: t::legacy_rates(false, &[0x8c, 0x12, 0x98, 0x24, 0xb0, 0x48, 0x60, 0x6c]),
        };
        assert_eq!(t::peer_assoc(&pa).unwrap(), vectors["sta-peer-assoc"], "sta-peer-assoc");
        assert_eq!(t::vdev_up(0, 22, ap), vectors["sta-vdev-up"], "sta-vdev-up");
        assert_eq!(t::peer_set_param(0, ap, t::PEER_PARAM_AUTHORIZE, 1), vectors["sta-authorize"], "sta-authorize");
        let key: Vec<u8> = (0x10..0x20).collect();
        assert_eq!(t::install_key(0, ap, 0, t::KEY_PAIRWISE, &key).unwrap(), vectors["sta-key-pairwise"], "sta-key-pairwise");
        assert_eq!(t::install_key(0, ap, 1, t::KEY_GROUP, &key).unwrap(), vectors["sta-key-group"], "sta-key-group");
        let ids: Vec<u32> = vec![
            t::cmd::PEER_ASSOC,
            t::cmd::VDEV_UP,
            t::cmd::VDEV_INSTALL_KEY,
            t::cmd::PEER_SET_PARAM,
            t::event::VDEV_INSTALL_KEY_COMPLETE,
            t::event::PEER_ASSOC_CONF,
            t::peer_flag::QOS,
        ];
        let bytes: Vec<u8> = ids.iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(bytes, vectors["sta-ids2"], "sta-ids2");
        use t::sta_ps as ps;
        assert_eq!(t::sta_ps_param(0, ps::PARAM_RX_WAKE_POLICY, ps::RX_WAKE_POLICY_WAKE), vectors["sta-ps-rx-wake"], "sta-ps-rx-wake");
        assert_eq!(t::sta_ps_param(0, ps::PARAM_TX_WAKE_THRESHOLD, ps::TX_WAKE_THRESHOLD_ALWAYS), vectors["sta-ps-tx-wake"], "sta-ps-tx-wake");
        assert_eq!(t::sta_ps_param(0, ps::PARAM_PSPOLL_COUNT, ps::PSPOLL_COUNT_NO_MAX), vectors["sta-ps-pspoll"], "sta-ps-pspoll");
        assert_eq!(t::sta_ps_mode(0, ps::MODE_DISABLED), vectors["sta-ps-off"], "sta-ps-off");
        assert_eq!(t::peer_set_param(0, ap, t::PEER_PARAM_DUMMY_VAR, 1), vectors["sta-dummy-var"], "sta-dummy-var");
        let ids3: Vec<u8> = [t::cmd::STA_POWERSAVE_MODE, t::cmd::STA_POWERSAVE_PARAM].iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(ids3, vectors["sta-ids3"], "sta-ids3");
        use wcn3990::htt_tx as x;
        let tx: Vec<u32> = vec![
            x::H2T_TX_FRM.into(),
            x::TX_FRM_HEADER as u32,
            1,
            3,
            5,
            7,
            15,
            x::EXT_DESC_BYTES as u32,
            24,
            8,
            1,
            4,
            5,
            6,
            1 << 11,
            x::TID_NON_QOS.into(),
            x::INVALID_PEERID.into(),
        ];
        let bytes: Vec<u8> = tx.iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(bytes, vectors["htt-tx-layout"], "htt-tx-layout");
        // The message fields sit at those offsets (+1 for htt_cmd_hdr).
        let m = x::tx_frm(0, 3, true, 0x1200_50d8, &[0x08; 60]).unwrap();
        assert_eq!((m[0], u16::from_le_bytes([m[6], m[7]]), &m[16..18]), (1, 3, &[0xff, 0xff][..]));
    }
    let grant = MsaRange::new(0x8df00000, 0x100000).unwrap();
    let regions = wlfw::msa_regions(Message::parse(&vectors["msa-response"]).unwrap(), grant).unwrap();
    assert_eq!(regions.len(), 2);
    assert_eq!((regions[0].base, regions[0].size, regions[0].secure), (0x8df00000, 0x80000, true));
    assert_eq!((regions[1].base, regions[1].size, regions[1].secure), (0x8df80000, 0x80000, false));
    assert!(
        wlfw::msa_regions(
            Message::parse(&vectors["msa-response"]).unwrap(),
            MsaRange::new(0x8df00000, 0x80000).unwrap()
        )
        .is_err()
    );
    let cap = wlfw::capabilities(Message::parse(&vectors["cap-response"]).unwrap()).unwrap();
    assert_eq!(cap.chip, Some((0x3990, 1)));
    assert_eq!(cap.board, Some(0x123));
    assert_eq!(cap.soc, Some(0x845));
    assert_eq!(cap.build_id, Some(&b"source-fixture"[..]));
    assert_eq!(wlfw::registered_status(Message::parse(&vectors["ind-response"]).unwrap()).unwrap(), Some(6));
    for name in ["qrtr-v1", "qrtr-v2"] {
        let packet = wcn3990::qrtr::Packet::parse(&vectors[name]).unwrap();
        assert_eq!(packet.body, b"abc");
        assert!(packet.confirm_rx);
        assert_eq!(packet.source, wcn3990::qrtr::Address { node: 3, port: wcn3990::qrtr::CONTROL_PORT });
        assert_eq!(packet.destination, wcn3990::qrtr::Address { node: 1, port: wcn3990::qrtr::CONTROL_PORT });
        for n in 0..vectors[name].len() {
            assert!(wcn3990::qrtr::Packet::parse(&vectors[name][..n]).is_err());
        }
    }
    let tx = wcn3990::ce::transmit(0x712345678, 1024, 0xabc).unwrap();
    assert_eq!(&tx[..12], vectors["ce-transmit"]);
    assert_eq!(&tx[12..], &[0; 4]);
    assert_eq!(&wcn3990::ce::receive(0x712345678).unwrap()[..], vectors["ce-receive"]);
    assert_eq!(vectors["ce-published-index"], 1u32.to_le_bytes());
    let mut endpoint = Endpoint::new(1).unwrap();
    assert_eq!(endpoint.begin().unwrap(), vectors["glink-version"]);
    let mut ack = vectors["glink-version"].clone();
    ack[..2].copy_from_slice(&1u16.to_le_bytes());
    assert_eq!(endpoint.receive(&ack).unwrap().transmit[0], vectors["glink-open"]);
    let snapshot = &vectors["smem-snapshot"];
    let smem = Smem::parse(snapshot).unwrap();
    let partition = smem.partition(1).unwrap().unwrap();
    assert_eq!((partition.offset, partition.size, partition.cacheline), (0x3000, 0xc000, 64));
    assert_eq!((smem.item(1, 478).unwrap().unwrap().offset, smem.item(1, 478).unwrap().unwrap().size), (0x3030, 32));
    assert_eq!(smem.item(1, 479).unwrap().unwrap().size, 16384);
    assert_eq!(smem.item(1, 480).unwrap().unwrap().size, 16384);
    let cached = smem.item(1, 420).unwrap().unwrap();
    assert!(cached.cached);
    assert_eq!(cached.size, 128);
    let footer = snapshot.len() - 4096;
    let mut valid = vec![0..208, footer..snapshot.len()];
    assert_eq!(Smem::parse_sparse(snapshot, &valid).unwrap().partition_geometry(1).unwrap(), Some(partition));
    assert_eq!(Smem::parse_sparse(snapshot, &valid).unwrap().partition(1), Err(wcn3990::Error::Missing));
    valid.push(partition.offset..partition.offset + 32);
    assert_eq!(Smem::parse_sparse(snapshot, &valid).unwrap().item(1, 478), Err(wcn3990::Error::Missing));
    let mut at = partition.offset + 32;
    for _ in 0..3 {
        valid.push(at..at + 16);
        let size = u32::from_le_bytes(snapshot[at + 4..at + 8].try_into().unwrap()) as usize;
        let hpad = u16::from_le_bytes(snapshot[at + 10..at + 12].try_into().unwrap()) as usize;
        at += 16 + hpad + size;
    }
    let cached_header = partition.offset + partition.size - 64;
    valid.push(cached_header..cached_header + 16);
    let sparse = Smem::parse_sparse(snapshot, &valid).unwrap();
    for id in [478, 479, 480, 420] {
        assert_eq!(sparse.item(1, id), smem.item(1, id));
    }
    // Unknown capture holes cannot become valid allocator metadata through zero filling.
    let mut zeroed = vec![0; snapshot.len()];
    for r in &valid {
        zeroed[r.clone()].copy_from_slice(&snapshot[r.clone()]);
    }
    let sparse = Smem::parse_sparse(&zeroed, &valid).unwrap();
    assert_eq!(sparse.item(1, 478), smem.item(1, 478));
    let missing = valid.pop().unwrap();
    assert_eq!(missing.start, cached_header);
    assert_eq!(Smem::parse_sparse(&zeroed, &valid).unwrap().item(1, 478), Err(wcn3990::Error::Missing));
    let plan = partition.plan_allocation(snapshot, 481, 9).unwrap();
    let mut allocated = snapshot.clone();
    allocated[plan.header_offset..plan.header_offset + 16].copy_from_slice(&plan.header);
    allocated[plan.publish_offset..plan.publish_offset + 4].copy_from_slice(&plan.new_free.to_le_bytes());
    assert_eq!(allocated, vectors["smem-allocated"], "actual Linux private allocator");
    // Match Linux's real TX availability/wrap/publish routines on the same state.
    let mut memory = vec![0u32; 18];
    memory[0] = 56;
    memory[1] = 40;
    let shared = unsafe { Shared::new(memory.as_mut_ptr().cast(), memory.len() * 4) }.unwrap();
    let mut fifo = Fifo::new(shared, 8, 64, 0, 4, Role::Transmit).unwrap();
    let mut values = Vec::new();
    values.extend_from_slice(&(fifo.available().unwrap() as u32).to_le_bytes());
    fifo.write(b"abcdefghijklmnop").unwrap();
    values.extend_from_slice(&memory[0].to_le_bytes());
    values.extend_from_slice(&(fifo.available().unwrap() as u32).to_le_bytes());
    assert_eq!(values, vectors["fifo-values"]);
    let actual: Vec<_> = memory[2..].iter().flat_map(|v| v.to_le_bytes()).collect();
    assert_eq!(actual, vectors["fifo-published"]);
    println!("Linux QMI encoder, ath10k tables, SMEM private allocator and GLINK FIFO source vectors passed");
}
