//! Compare the Rust code with the pinned Linux code, byte for byte.
//!
//! Reads the `vectors.txt` that `tools/check-source.py` writes from Linux's `btqca.c` and
//! `hci_qca.c`, recomputes every line with this crate and stops at the first difference.
//! Start-up runs are checked twice: with the crate's functions in `qca_uart_setup`'s order, and
//! by running [`Startup`] against the fake controller and reading what the controller heard.
use std::collections::{BTreeMap, VecDeque};

use qca_bt::fake::{self, FakePort, Knobs};
use qca_bt::h4::{self, PacketType};
use qca_bt::ibs;
use qca_bt::link::Link;
use qca_bt::port::{Line, Port};
use qca_bt::startup::{self, Config, Shutdown, Startup, Step};
use qca_bt::tlv::{self, PatchHeader};
use qca_bt::vendor::{self, ReplyError, SocVersion};

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn check(group: &str, rust: &[String], c: &[&str], counts: &mut BTreeMap<String, usize>) {
    for (i, (r, c)) in rust.iter().zip(c).enumerate() {
        assert_eq!(r, c, "{group}: line {i} differs");
    }
    assert_eq!(rust.len(), c.len(), "{group}: line count differs\nrust: {rust:#?}\nc: {c:#?}");
    *counts.entry(group.split('-').next().unwrap().to_string()).or_default() += rust.len();
}

fn reply_err(e: ReplyError) -> &'static str {
    match e {
        ReplyError::Length { .. } | ReplyError::ZeroVersion => "EILSEQ",
        ReplyError::WrongPacket { .. } => "EIO",
        ReplyError::SegmentResult(_) => "segment",
    }
}

fn segment_line(case: &str, params: &[u8], reply: bool) -> String {
    let op = vendor::EDL_PATCH_CMD_OPCODE;
    if reply {
        format!("{case} sync {op:04x} ev {:02x} {}", vendor::HCI_EV_VENDOR, hex(params))
    } else {
        format!("{case} send {op:04x} {}", hex(params))
    }
}

fn reset_line(case: &str) -> String {
    // __hci_cmd_sync: waits for the Command Complete of the opcode (event 0).
    format!("{case} sync {:04x} ev 00 ", vendor::HCI_OP_RESET)
}

/// `qca_uart_setup` for WCN3990 with this crate's pieces, in Linux's order.
fn model_setup(case: &str, version: SocVersion, patch: &[u8], nvm: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let names = version.file_names();
    out.push(format!("{case} fw {}", names.patch.as_str()));
    let header = match PatchHeader::parse(patch) {
        Ok(h) => h,
        Err(_) => {
            out.push(format!("{case} ret EINVAL"));
            return out;
        }
    };
    let mut params = [0; vendor::MAX_SIZE_PER_TLV_SEGMENT + 2];
    for s in tlv::segments(patch, header.download_mode) {
        let n = vendor::segment_params(s.data, &mut params);
        out.push(segment_line(case, &params[..n], s.reply));
    }
    out.push(format!("{case} sleep {}", startup::NVM_PAUSE_MS));
    out.push(format!("{case} fw {}", names.nvm.as_str()));
    let mut nvm = nvm.to_vec();
    if tlv::edit_nvm(&mut nvm, vendor::QCA_BAUDRATE_3200000).is_err() {
        out.push(format!("{case} ret EINVAL"));
        return out;
    }
    for s in tlv::segments(&nvm, 0) {
        let n = vendor::segment_params(s.data, &mut params);
        out.push(segment_line(case, &params[..n], s.reply));
    }
    out.push(reset_line(case));
    out.push(format!("{case} ret 0"));
    out
}

/// Run [`Startup`] against the fake and list the downloads and reset the controller heard; then
/// shut down and return the pre-shutdown command line.
fn fake_setup(case: &str, version: SocVersion, patch: &[u8], nvm: &[u8]) -> (Vec<String>, String) {
    let mut nvm = nvm.to_vec();
    let knobs = Knobs { version, ..Knobs::default() };
    let mut s = Startup::new(FakePort::new(knobs), Config::default());
    let report = fake::run(&mut s, patch, &mut nvm).unwrap_or_else(|e| panic!("{case}: {e:?}"));
    assert_eq!(report.names, version.file_names());
    let mut sd = Shutdown::new(s.into_link(), true, 1_000);
    loop {
        match sd.step().unwrap() {
            Step::Busy => {}
            Step::Wait(t) => fake::wait_until(sd.port(), t),
            Step::Done => break,
            Step::NeedFiles(_) => unreachable!(),
        }
    }
    assert!(sd.report().unwrap().pre_shutdown_answered);
    let port = sd.into_port();
    assert_eq!(port.busy_line_changes, 0);
    let mut lines = Vec::new();
    let mut shutdown = String::new();
    for (opcode, params, replied) in port.chip.commands() {
        match opcode {
            vendor::EDL_PATCH_CMD_OPCODE if params.first() == Some(&vendor::EDL_PATCH_TLV_REQ_CMD) => {
                lines.push(segment_line(case, params, replied))
            }
            vendor::HCI_OP_RESET => lines.push(reset_line(case)),
            vendor::QCA_PRE_SHUTDOWN_CMD => {
                shutdown = format!("sync {opcode:04x} ev {:02x} {}", vendor::HCI_EV_CMD_COMPLETE, hex(params))
            }
            _ => {}
        }
    }
    (lines, shutdown)
}

/// The synthetic inputs each case should have, built with this crate's builders.
fn inputs(case: &str) -> (Vec<u8>, Vec<u8>) {
    let p = |body, mode, rom| fake::patch_file(body, mode, 0x000a, rom, 2);
    let nvm_unset_type3 = || {
        let mut n = fake::nvm_unset();
        n[0] = 3;
        n
    };
    match case {
        "setup-mode3" => (p(1000, 3, 0x0201), fake::nvm_unset()),
        "setup-exact" => (p(3 * 243 - 28, 3, 0x0201), fake::nvm_set()),
        "setup-mode0" => (p(500, 0, 0x0201), fake::nvm_unset()),
        "setup-mode1" => (p(600, 1, 0x0201), fake::nvm_set()),
        "setup-mode2" => (p(300, 2, 0x0201), fake::nvm_set()),
        "setup-sets" => (p(300, 3, 0x0201), fake::nvm_sets(&fake::nvm_unset())),
        "setup-type3" => (p(300, 3, 0x0201), fake::nvm_sets(&nvm_unset_type3())),
        "setup-bignvm" => {
            (p(300, 3, 0x0201), fake::nvm_file(&[(40, &[7; 300]), (17, &[0x02, 0x01, 0x00, 0x20]), (27, &[0])]))
        }
        "setup-3991" => (p(300, 3, 0x0201), fake::nvm_set()),
        "setup-rom20" => (p(300, 3, 0x0200), fake::nvm_set()),
        "err-short-patch" => (p(500, 3, 0x0201)[..27].to_vec(), fake::nvm_set()),
        "err-nvm-short" => {
            let n = fake::nvm_unset();
            (p(300, 3, 0x0201), n[..n.len() - 1].to_vec())
        }
        "err-nvm-overrun" => {
            let mut n = fake::nvm_file(&[(40, &[1, 2, 3])]);
            n[6] = 4;
            (p(300, 3, 0x0201), n)
        }
        "err-nvm-tiny" => (p(300, 3, 0x0201), vec![2, 8, 0, 0, 40, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
        "err-tag2" => (p(300, 3, 0x0201), fake::nvm_file(&[(2, &fake::SYNTHETIC_BD_ADDR[..5]), (40, &[0])])),
        "err-tag17" => (p(300, 3, 0x0201), fake::nvm_file(&[(17, &[0x82, 0x01]), (40, &[0])])),
        "err-tag27" => (p(300, 3, 0x0201), fake::nvm_file(&[(27, &[]), (40, &[0])])),
        _ => panic!("unknown case {case}"),
    }
}

/// A port driven by a script: fixed time, injected bytes, sent bytes recorded.
#[derive(Default)]
struct ScriptPort {
    now: u64,
    inbox: VecDeque<u8>,
    sent: Vec<u8>,
}

impl Port for ScriptPort {
    type Error = ();
    fn send(&mut self, bytes: &[u8]) -> Result<usize, ()> {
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
        Ok(true)
    }
    fn flush_tx(&mut self) -> Result<(), ()> {
        Ok(())
    }
    fn now_ms(&mut self) -> u64 {
        self.now
    }
}

/// The C fixture's in-band sleep script, through [`Link`].
fn ibs_script() -> Vec<String> {
    let mut link = Link::new(ScriptPort::default());
    link.set_ibs(true);
    let mut out = Vec::new();
    fn report(link: &mut Link<ScriptPort>, out: &mut Vec<String>, t: u64, what: &str) {
        let sent = std::mem::take(&mut link.port().sent);
        let st = (link.ibs().tx().linux_value(), link.ibs().rx() as u8);
        out.push(format!("ibs {t} {what} tx={} st={}/{}", hex(&sent), st.0, st.1));
    }
    fn timers(link: &mut Link<ScriptPort>, out: &mut Vec<String>, until: u64) {
        while let Some(d) = link.deadline().filter(|&d| d <= until) {
            link.port().now = d;
            assert!(link.poll().unwrap().is_none());
            report(link, out, d, "timer");
        }
    }
    let enqueue = |link: &mut Link<ScriptPort>, out: &mut Vec<String>, t, kind, bytes: &[u8]| {
        timers(link, out, t);
        link.port().now = t;
        link.send_packet(kind, bytes).unwrap();
        report(link, out, t, "enqueue");
    };
    let receive = |link: &mut Link<ScriptPort>, out: &mut Vec<String>, t, byte: u8| {
        timers(link, out, t);
        link.port().now = t;
        link.port().inbox.push_back(byte);
        assert!(link.poll().unwrap().is_none());
        let what = match byte {
            h4::IBS_WAKE => "wake",
            h4::IBS_SLEEP => "sleep",
            _ => "ack",
        };
        report(link, out, t, what);
    };
    let cmd = PacketType::Command;
    enqueue(&mut link, &mut out, 0, cmd, &[0x03, 0x0c, 0x00]);
    receive(&mut link, &mut out, 150, h4::IBS_WAKE_ACK);
    receive(&mut link, &mut out, 160, h4::IBS_WAKE);
    enqueue(&mut link, &mut out, 170, cmd, &[0x01, 0x10, 0x00]);
    receive(&mut link, &mut out, 180, h4::IBS_SLEEP);
    receive(&mut link, &mut out, 2200, h4::IBS_WAKE_ACK);
    enqueue(&mut link, &mut out, 2300, PacketType::Acl, &[0x01, 0x00, 0x02, 0x00, 0xaa, 0xbb]);
    enqueue(&mut link, &mut out, 2310, cmd, &[0x05, 0x0c, 0x00]);
    receive(&mut link, &mut out, 2320, h4::IBS_WAKE);
    receive(&mut link, &mut out, 2330, h4::IBS_WAKE_ACK);
    receive(&mut link, &mut out, 2340, h4::IBS_WAKE_ACK);
    enqueue(&mut link, &mut out, 2400, cmd, &[0x06, 0x0c, 0x00]);
    receive(&mut link, &mut out, 2450, h4::IBS_WAKE);
    timers(&mut link, &mut out, 5000);
    let c = link.ibs().counters();
    out.push(format!(
        "ibs counters {} {} {} {} {} {}",
        c.sent_wakes, c.sent_wake_acks, c.sent_sleeps, c.received_wakes, c.received_wake_acks, c.received_sleeps
    ));
    out
}

fn main() {
    let file = std::env::args().nth(1).expect("usage: source-vectors VECTORS.TXT");
    let text = std::fs::read_to_string(file).unwrap();
    let mut groups: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut order = Vec::new();
    for line in text.lines() {
        let key = line.split(' ').next().unwrap();
        if !groups.contains_key(key) {
            order.push(key);
        }
        groups.entry(key).or_default().push(line);
    }
    let mut counts = BTreeMap::new();

    let consts = vec![
        format!("const sleep {:02x} wake {:02x} ack {:02x}", h4::IBS_SLEEP, h4::IBS_WAKE, h4::IBS_WAKE_ACK),
        format!(
            "const retrans {} host-idle {} soc-idle {} cmd-trans {}",
            ibs::WAKE_RETRANSMIT_MS,
            ibs::HOST_TX_IDLE_MS,
            ibs::CONTROLLER_TX_IDLE_MS,
            startup::TX_EMPTY_TIMEOUT_MS
        ),
        format!(
            "const pulse-on {:02x} pulse-off {:02x} segment {} pre-shutdown {:04x}",
            vendor::POWER_ON_PULSE,
            vendor::POWER_OFF_PULSE,
            vendor::MAX_SIZE_PER_TLV_SEGMENT,
            vendor::QCA_PRE_SHUTDOWN_CMD
        ),
        format!(
            "const tlv-hdr {} patch-hdr {} nvm-tag-hdr {} version {}",
            tlv::TLV_HDR_LEN,
            tlv::PATCH_HDR_LEN,
            tlv::NVM_TAG_HDR_LEN,
            SocVersion::REPLY_LEN - 2
        ),
    ];
    check("const", &consts, &groups["const"], &mut counts);

    // Baud: the frame for 3.2 Mbaud, and the fake's index table against qca_get_baudrate_value.
    for line in &groups["baud"] {
        let mut f = line.split(' ').skip(1);
        let speed: u32 = f.next().unwrap().parse().unwrap();
        let frame = unhex(f.next().unwrap());
        if speed == 3_200_000 {
            check(
                "baud",
                &[format!("baud {speed} {}", hex(&vendor::baud_frame(vendor::QCA_BAUDRATE_3200000)))],
                &[line],
                &mut counts,
            );
        } else {
            let rate = fake::baud_for_index(frame[4]).unwrap();
            assert!(rate == speed || (frame[4] == vendor::QCA_BAUDRATE_115200 && rate == 115_200), "{line}");
            *counts.entry("baud".to_string()).or_default() += 1;
        }
    }

    let mut setup_runs = 0;
    let mut shutdown_line = None;
    for case in order {
        let c = &groups[case];
        if case.starts_with("ver-") {
            let reply = unhex(c[0].rsplit(' ').next().unwrap());
            let mut rust = vec![c[0].to_string()];
            rust.push(format!(
                "{case} sync {:04x} ev {:02x} {:02x}",
                vendor::EDL_PATCH_CMD_OPCODE,
                vendor::HCI_EV_VENDOR,
                vendor::EDL_PATCH_VER_REQ_CMD
            ));
            rust.push(match SocVersion::parse(&reply) {
                Ok(v) => {
                    format!("{case} ret 0 {:08x} {:04x} {:04x} {:08x}", v.product_id, v.patch_ver, v.rom_ver, v.soc_id)
                }
                Err(e) => format!("{case} ret {}", reply_err(e)),
            });
            check(case, &rust, c, &mut counts);
        } else if case.starts_with("setup-") || case.starts_with("err-") {
            let v: Vec<&str> = c[0].split(' ').collect();
            let version = SocVersion {
                product_id: u32::from_str_radix(v[2], 16).unwrap(),
                patch_ver: u16::from_str_radix(v[3], 16).unwrap(),
                rom_ver: u16::from_str_radix(v[4], 16).unwrap(),
                soc_id: u32::from_str_radix(v[5], 16).unwrap(),
            };
            let patch = unhex(c[1].strip_prefix(&format!("{case} input-patch ")).unwrap());
            let nvm = unhex(c[2].strip_prefix(&format!("{case} input-nvm ")).unwrap());
            let (want_patch, want_nvm) = inputs(case);
            assert_eq!(hex(&want_patch), hex(&patch), "{case}: patch builders differ");
            assert_eq!(hex(&want_nvm), hex(&nvm), "{case}: NVM builders differ");
            let mut rust: Vec<String> = c[..3].iter().map(|s| s.to_string()).collect();
            rust.extend(model_setup(case, version, &patch, &nvm));
            check(case, &rust, c, &mut counts);
            if c.last().unwrap().ends_with(" ret 0") {
                let commands: Vec<&str> =
                    c.iter().copied().filter(|l| l.contains(" sync ") || l.contains(" send ")).collect();
                let (heard, shutdown) = fake_setup(case, version, &patch, &nvm);
                check(&format!("fake-{case}"), &heard, &commands, &mut counts);
                shutdown_line = Some(shutdown);
                setup_runs += 1;
            }
        }
    }
    let pre = &groups["pre-shutdown"];
    check(
        "pre-shutdown",
        &[format!("pre-shutdown {}", shutdown_line.unwrap()), "pre-shutdown ret 0".to_string()],
        pre,
        &mut counts,
    );
    check("ibs", &ibs_script(), &groups["ibs"], &mut counts);

    let total: usize = counts.values().sum();
    println!("source-vectors: {total} lines identical to Linux v6.12 ({setup_runs} start-ups on the fake)");
    for (group, n) in counts {
        println!("  {group}: {n}");
    }
}
