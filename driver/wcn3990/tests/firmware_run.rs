//! A whole firmware run against a scripted modem, on a host.
//!
//! The modem here follows the pattern the phone shows on every Wi-Fi gate
//! (results/oneplus-6/port-20261111/gps-gate-8: rx 1004, tx 803, locator 4,
//! RMTFS 12, RFSA 1, TFTP 10 requests / 6 rejected / 3 finished / 1 written,
//! 3035876 firmware bytes sent, WLFW announced last): it opens the channel,
//! greets, announces its services, uses every service we advertise, reads the
//! whole firmware image under TX back-pressure, and only then announces WLFW.
//! The test then does what the kernel does when a run reports WLFW found:
//! starts the WLFW handshake and lets its first request reach the modem.
//!
//! The modem reads our FIFO at a varying rate, so writes are refused with Busy
//! and frames wait in our queues; it offers one large intent only when asked,
//! so firmware blocks also wait for room. Every firmware block is checked
//! against the asset, in order.
extern crate alloc;
pub use wcn3990::*;
#[path = "../src/discovery.rs"]
mod discovery;
#[path = "../src/wlan_asset.rs"]
mod wlan_asset;
use alloc::{vec, vec::Vec};
use discovery::Edge;
use std::collections::{BTreeMap, VecDeque};

/// What either side may hold unread in one FIFO.
const FIFO: usize = glink::FIFO_BYTES - 8;
/// Our channel id, and the modem's (gate 8: lcid=1 rcid=Some(2)).
const HOST: u16 = 1;
const PEER: u16 = 2;
const MODEM_NODE: u32 = 0;
const BLKSIZE: usize = 7680;
const WSIZE: usize = 10;
const WLFW_PORT: u32 = 82;
/// The location service, at the port the census gives service 16.
const LOC_PORT: u32 = 0x4000 + 16;

fn byte(i: u64) -> u8 {
    (i.wrapping_mul(2_654_435_761) >> 13) as u8
}

#[derive(Clone)]
struct Asset;

/// # Safety
/// The bytes are a pure function of the offset; nothing can change them.
unsafe impl wlan_asset::ImmutableSource for Asset {
    fn len(&self) -> u64 {
        wlan_asset::LOGICAL_BYTES
    }
    fn read(&self, offset: u64, out: &mut [u8]) -> Result<()> {
        if offset + out.len() as u64 > wlan_asset::LOGICAL_BYTES {
            return Err(Error::Range);
        }
        for (n, b) in out.iter_mut().enumerate() {
            *b = byte(offset + n as u64);
        }
        Ok(())
    }
}

/// RMTFS and RFSA: every request is answered once, in order.
#[derive(Default)]
struct Files {
    queue: VecDeque<(u32, qrtr::Address)>,
    serial: u64,
    outstanding: usize,
}

impl file_service::Services for Files {
    fn bind(&mut self, _node: u32) -> Result<()> {
        Ok(())
    }
    fn receive(&mut self, local: u32, peer: qrtr::Address, _request: &[u8]) -> Result<()> {
        self.queue.push_back((local, peer));
        Ok(())
    }
    fn poll(&mut self, _memory: &mut impl file_service::Memory) -> Result<Option<file_service::Reply>> {
        let Some((local, peer)) = self.queue.pop_front() else {
            return Ok(None);
        };
        self.serial += 1;
        self.outstanding += 1;
        Ok(Some(file_service::Reply {
            ticket: file_service::Ticket { owner: 1, serial: self.serial },
            local,
            peer,
            bytes: vec![2, 0, 0, 1, 0, 7, 0, 2, 4, 0, 0, 0, 0, 0],
        }))
    }
    fn sent(&mut self, _ticket: file_service::Ticket) -> Result<()> {
        self.outstanding = self.outstanding.checked_sub(1).ok_or(Error::Correlation)?;
        Ok(())
    }
    fn drained(&self) -> bool {
        self.queue.is_empty() && self.outstanding == 0
    }
    fn quarantine(&mut self) {}
}

/// Both FIFOs. `tx` holds what we wrote and the modem has not read yet.
#[derive(Default)]
struct Pipe {
    rx: VecDeque<u8>,
    tx: VecDeque<Vec<u8>>,
    tx_bytes: usize,
    busy: usize,
    notifications: usize,
    kicks: usize,
    dma: Vec<u8>,
    /// Every frame we wrote, in order: the run's whole transcript.
    log: Vec<Vec<u8>>,
    /// The step being run, as the edge's clock.
    step: u64,
}

impl Edge for Pipe {
    fn write(&mut self, b: &[u8]) -> Result<()> {
        if self.tx_bytes + b.len() > FIFO {
            self.busy += 1;
            return Err(Error::Busy);
        }
        self.tx_bytes += b.len();
        self.tx.push_back(b.to_vec());
        self.log.push(b.to_vec());
        Ok(())
    }
    fn read_notification(&mut self) -> Result<()> {
        self.notifications += 1;
        Ok(())
    }
    fn available(&mut self) -> Result<usize> {
        Ok(self.rx.len())
    }
    fn peek(&mut self, o: usize, n: usize) -> Result<Vec<u8>> {
        if o + n > self.rx.len() {
            return Err(Error::Length);
        }
        Ok(self.rx.iter().skip(o).take(n).copied().collect())
    }
    fn consume(&mut self, n: usize) -> Result<()> {
        if n > self.rx.len() {
            return Err(Error::Length);
        }
        self.rx.drain(..n);
        Ok(())
    }
    fn kick(&mut self) -> Result<()> {
        self.kicks += 1;
        Ok(())
    }
    fn now(&self) -> u64 {
        self.step
    }
}

impl file_service::Memory for Pipe {
    fn begin(&mut self) -> Result<()> {
        Ok(())
    }
    fn read(&mut self, offset: usize, out: &mut [u8]) -> Result<()> {
        let end = offset.checked_add(out.len()).ok_or(Error::Range)?;
        out.copy_from_slice(self.dma.get(offset..end).ok_or(Error::Range)?);
        Ok(())
    }
    fn write(&mut self, offset: usize, bytes: &[u8]) -> Result<()> {
        let end = offset.checked_add(bytes.len()).ok_or(Error::Range)?;
        self.dma.get_mut(offset..end).ok_or(Error::Range)?.copy_from_slice(bytes);
        Ok(())
    }
    fn end(&mut self) -> Result<()> {
        Ok(())
    }
}

fn header(command: u16, channel: u16, value: u32) -> Vec<u8> {
    glink::Header { command, channel, value }.encode()
}

fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes(b[..4].try_into().unwrap())
}

/// A name-service record from the modem's node, in the legacy port encoding
/// the modem uses.
fn record(kind: u32, words: [u32; 4], to: u32) -> Vec<u8> {
    let mut body = kind.to_le_bytes().to_vec();
    for w in words {
        body.extend_from_slice(&w.to_le_bytes());
    }
    let mut b = qrtr::Packet {
        kind,
        source: qrtr::Address { node: MODEM_NODE, port: qrtr::CONTROL_PORT },
        destination: qrtr::Address { node: to, port: qrtr::CONTROL_PORT },
        confirm_rx: false,
        body: &body,
    }
    .encode()
    .unwrap();
    b[12..16].copy_from_slice(&0xffffu32.to_le_bytes());
    b[28..32].copy_from_slice(&0xffffu32.to_le_bytes());
    b
}

fn datagram(from: u32, to: u32, body: &[u8]) -> Vec<u8> {
    qrtr::Packet {
        kind: 1,
        source: qrtr::Address { node: MODEM_NODE, port: from },
        destination: qrtr::Address { node: 1, port: to },
        confirm_rx: true,
        body,
    }
    .encode()
    .unwrap()
}

fn tftp_request(opcode: u8, path: &[u8], options: &[(&str, usize)]) -> Vec<u8> {
    let mut b = vec![0, opcode];
    b.extend_from_slice(path);
    b.push(0);
    b.extend_from_slice(b"octet\0");
    for (name, value) in options {
        b.extend_from_slice(name.as_bytes());
        b.push(0);
        b.extend_from_slice(value.to_string().as_bytes());
        b.push(0);
    }
    b
}

#[derive(Clone, Copy, Debug)]
enum Step {
    /// The server check the modem writes first.
    Write,
    /// A file this side does not serve; answered with an error.
    Missing(usize),
    /// A size probe: OACK, then the modem aborts.
    Probe,
    /// The whole image, window by window.
    Read,
}

struct Transfer {
    step: Step,
    port: u32,
    host: Option<u32>,
    next: u16,
    bytes: u64,
}

/// The modem: a GLINK peer, a QRTR node, and the three clients that use what
/// we advertise.
struct Modem {
    rng: u64,
    /// Read everything we wrote on every turn: no back-pressure at all.
    eager: bool,
    /// Our receive intents as we announced them: id, size, in use by the modem.
    host_intents: Vec<(u32, usize, bool)>,
    /// Receive intents the modem gave us, by id.
    own_intents: BTreeMap<u32, usize>,
    next_intent: u32,
    partial: BTreeMap<u32, Vec<u8>>,
    /// GLINK frames the modem owes us, in order, ahead of any data.
    control: VecDeque<Vec<u8>>,
    /// QRTR packets waiting for one of our intents.
    packets: VecDeque<Vec<u8>>,
    greeted: bool,
    censused: bool,
    offered: BTreeMap<u32, u32>,
    started: bool,
    requests: VecDeque<(u32, u32, Vec<u8>)>,
    waiting: Option<u32>,
    answered: BTreeMap<u32, usize>,
    steps: VecDeque<Step>,
    transfer: Option<Transfer>,
    next_port: u32,
    tftp_done: usize,
    firmware_bytes: u64,
    wlfw_announced: bool,
    wlfw_requests: usize,
    loc_requests: usize,
    resumes: usize,
    read_frames: usize,
    sent_frames: usize,
}

impl Modem {
    fn new(seed: u64, eager: bool) -> Self {
        let mut steps = VecDeque::from([Step::Write]);
        steps.extend((0..6).map(Step::Missing));
        steps.extend([Step::Probe, Step::Probe, Step::Read]);
        Self {
            rng: seed,
            eager,
            host_intents: Vec::new(),
            own_intents: BTreeMap::new(),
            next_intent: 0,
            partial: BTreeMap::new(),
            control: VecDeque::new(),
            packets: VecDeque::new(),
            greeted: false,
            censused: false,
            offered: BTreeMap::new(),
            started: false,
            requests: VecDeque::new(),
            waiting: None,
            answered: BTreeMap::new(),
            steps,
            transfer: None,
            next_port: 0x5000,
            tftp_done: 0,
            firmware_bytes: 0,
            wlfw_announced: false,
            wlfw_requests: 0,
            loc_requests: 0,
            resumes: 0,
            read_frames: 0,
            sent_frames: 0,
        }
    }

    fn random(&mut self) -> u64 {
        self.rng = self.rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.rng >> 33
    }

    fn intent(&mut self, size: usize) -> Vec<u8> {
        let id = self.next_intent;
        self.next_intent += 1;
        self.own_intents.insert(id, size);
        let mut b = header(5, PEER, 1);
        b.extend_from_slice(&(size as u32).to_le_bytes());
        b.extend_from_slice(&id.to_le_bytes());
        b
    }

    /// One frame we wrote, as the modem reads it.
    fn frame(&mut self, f: &[u8]) {
        let h = glink::Header::parse(f).unwrap();
        self.read_frames += 1;
        match h.command {
            0 => {
                self.control.push_back(header(1, 1, h.value));
                let mut open = header(2, PEER, 7);
                open.extend_from_slice(b"IPCRTR\0\0");
                self.control.push_back(open);
            }
            2 => {
                assert_eq!(h.channel, HOST);
                self.control.push_back(header(4, HOST, 0));
                // Small reusable intents: enough for control traffic, too small
                // for a firmware block, which has to ask.
                let mut b = header(5, PEER, 4);
                for _ in 0..4 {
                    let id = self.next_intent;
                    self.next_intent += 1;
                    self.own_intents.insert(id, 1024);
                    b.extend_from_slice(&1024u32.to_le_bytes());
                    b.extend_from_slice(&id.to_le_bytes());
                }
                self.control.push_back(b);
            }
            4 => assert_eq!(h.channel, PEER),
            5 => {
                for pair in f[8..8 + 8 * h.value as usize].chunks(8) {
                    self.host_intents.push((le32(&pair[4..]), le32(pair) as usize, false));
                }
                if !self.greeted {
                    self.greeted = true;
                    let mut hello = record(2, [0; 4], 0);
                    hello[24..28].copy_from_slice(&0u32.to_le_bytes());
                    self.packets.push_back(hello);
                }
            }
            6 | 14 => {
                let i = self.host_intents.iter().position(|i| i.0 == h.value).expect("done names a host intent");
                assert!(self.host_intents[i].2, "done for an intent the modem was not using");
                if h.command == 14 {
                    self.host_intents[i].2 = false;
                } else {
                    self.host_intents.remove(i);
                }
            }
            7 => {
                let frame = self.intent(h.value as usize);
                self.control.push_back(frame);
                self.control.push_back(header(8, PEER, 1));
            }
            9 | 12 => {
                let size = *self.own_intents.get(&h.value).expect("data into an intent the modem gave");
                let chunk = le32(&f[8..12]) as usize;
                let left = le32(&f[12..16]) as usize;
                let data = self.partial.entry(h.value).or_default();
                assert_eq!(h.command == 9, data.is_empty(), "first chunk is 9, the rest 12");
                data.extend_from_slice(&f[16..16 + chunk]);
                assert!(data.len() + left <= size, "packet larger than the intent");
                if left == 0 {
                    let packet = self.partial.remove(&h.value).unwrap();
                    self.control.push_back(header(14, PEER, h.value));
                    self.packet(&packet);
                }
            }
            c => panic!("the modem does not expect command {c} from us"),
        }
    }

    /// One QRTR packet from us.
    fn packet(&mut self, bytes: &[u8]) {
        let p = qrtr::Packet::parse(bytes).unwrap();
        match p.kind {
            // The modem answers our HELLO with its whole server list; it has
            // no NEW_LOOKUP case, and we never send one (discovery.rs).
            2 if !self.censused => {
                self.censused = true;
                // The census gate 8 read (stageB.md), WLFW held back until the
                // firmware is loaded, as the modem does.
                for service in [
                    1, 2, 3, 4, 5, 7, 8, 9, 10, 11, 12, 15, 16, 17, 18, 21, 22, 23, 24, 26, 29, 33, 34, 36, 41,
                    42, 43, 47, 48, 49, 50, 51, 54, 55, 66, 68, 71, 74, 77, 225, 769, 1031, 4097,
                ] {
                    let version = if service == 16 { 2 } else { 1 };
                    self.packets.push_back(record(4, [service, version, MODEM_NODE, 0x4000 + service], 1));
                }
            }
            4 => {
                let service = le32(&p.body[4..]);
                self.offered.insert(service, le32(&p.body[16..]));
            }
            7 => self.resumes += 1,
            1 => self.data(p.source.port, p.destination.port, p.body),
            _ => {}
        }
    }

    /// A datagram from our port `from` to the modem's port `to`.
    fn data(&mut self, from: u32, to: u32, body: &[u8]) {
        if from == handshake::CLIENT_PORT {
            assert_eq!(to, WLFW_PORT, "a WLFW request goes to the announced port");
            self.wlfw_requests += 1;
            return;
        }
        if to == LOC_PORT {
            // The location service answers a request twice, as two-stage LOC
            // requests do: the response, then an indication with the status.
            let request = qmi::Message::parse(body).expect("a LOC request is a QMI message");
            self.loc_requests += 1;
            let mut response = qmi::Builder::new(qmi::Kind::Response, request.transaction, request.id);
            response.field(2, &[0, 0, 0, 0]).unwrap();
            let mut answer = qmi::Builder::new(qmi::Kind::Indication, 0, request.id);
            answer.field(1, &0u32.to_le_bytes()).unwrap();
            self.packets.push_back(datagram(LOC_PORT, from, &response.finish()));
            self.packets.push_back(datagram(LOC_PORT, from, &answer.finish()));
            return;
        }
        if self.waiting == Some(to) && [servreg::LISTENER, file_service::RMTFS_PORT, file_service::RFSA_PORT].contains(&from) {
            self.waiting = None;
            *self.answered.entry(from).or_default() += 1;
            return;
        }
        let t = self.transfer.as_mut().expect("TFTP traffic belongs to a transfer");
        assert_eq!(to, t.port, "TFTP reply to the transfer's own port");
        if let Some(host) = t.host {
            assert_eq!(from, host, "one transfer, one host port");
        }
        t.host = Some(from);
        let opcode = u16::from_be_bytes([body[0], body[1]]);
        let (port, host, step, next) = (t.port, from, t.step, t.next);
        match (step, opcode) {
            (Step::Write, 4) if body[3] == 0 => {
                let mut b = vec![0, 3, 0, 1];
                b.extend_from_slice(b"server check");
                self.packets.push_back(datagram(port, host, &b));
            }
            (Step::Write, 4) => self.finish(),
            (Step::Missing(_), 5) => self.finish(),
            (Step::Probe, 6) => {
                let mut b = vec![0, 5, 0, 9];
                b.extend_from_slice(b"probe\0");
                self.packets.push_back(datagram(port, host, &b));
                self.finish();
            }
            (Step::Read, 6) => self.packets.push_back(datagram(port, host, &[0, 4, 0, 0])),
            (Step::Read, 3) => {
                let block = u16::from_be_bytes([body[2], body[3]]);
                assert_eq!(block, next, "firmware blocks arrive in order");
                let payload = &body[4..];
                let offset = (block as u64 - 1) * BLKSIZE as u64;
                for (n, b) in payload.iter().enumerate() {
                    assert_eq!(*b, byte(offset + n as u64), "firmware byte {} of block {block}", offset + n as u64);
                }
                let t = self.transfer.as_mut().unwrap();
                t.next += 1;
                t.bytes += payload.len() as u64;
                let bytes = t.bytes;
                let last = payload.len() < BLKSIZE;
                if last || block as usize % WSIZE == 0 {
                    self.packets.push_back(datagram(port, host, &[0, 4, body[2], body[3]]));
                }
                if last {
                    self.firmware_bytes = bytes;
                    self.finish();
                }
            }
            (step, opcode) => panic!("TFTP {step:?} got opcode {opcode}"),
        }
    }

    fn finish(&mut self) {
        self.transfer = None;
        self.tftp_done += 1;
    }

    /// The clients: once every service we advertise has been seen, the
    /// locator, RMTFS and RFSA requests go one at a time, and the TFTP
    /// transfers alongside them.
    fn work(&mut self) {
        if !self.started && [tftp::SERVICE, servreg::SERVICE, 14, 28].iter().all(|s| self.offered.contains_key(s)) {
            self.started = true;
            let mut txn = 1u16;
            for name in [&b"kernel/elf_loader"[..], b"wlan/fw", b"tms/servreg", b"kernel/elf_loader"] {
                let mut q = qmi::Builder::new(qmi::Kind::Request, txn, servreg::GET_DOMAIN_LIST);
                q.field(1, name).unwrap();
                self.requests.push_back((0x4100, servreg::LISTENER, q.finish()));
                txn += 1;
            }
            for (n, port) in (0..13).map(|n| (n, if n == 12 { file_service::RFSA_PORT } else { file_service::RMTFS_PORT })) {
                let mut q = qmi::Builder::new(qmi::Kind::Request, txn + n, 0x20 + n % 4);
                q.field(1, &[0, 0, 0, 0]).unwrap();
                let from = if port == file_service::RFSA_PORT { 0x4300 } else { 0x4200 };
                self.requests.push_back((from, port, q.finish()));
            }
        }
        if !self.started {
            return;
        }
        if self.waiting.is_none() {
            if let Some((from, to, body)) = self.requests.pop_front() {
                self.waiting = Some(from);
                self.packets.push_back(datagram(from, to, &body));
            }
        }
        if self.transfer.is_none() {
            if let Some(step) = self.steps.pop_front() {
                let port = self.next_port;
                self.next_port += 1;
                let request = match step {
                    Step::Write => tftp_request(2, tftp::SERVER_CHECK_PATH, &[]),
                    Step::Missing(n) => {
                        tftp_request(1, format!("/readonly/firmware/image/wlanmdsp.b0{n}").as_bytes(), &[])
                    }
                    Step::Probe => tftp_request(1, tftp::FIRMWARE_PATH, &[("tsize", 0), ("blksize", BLKSIZE)]),
                    Step::Read => tftp_request(
                        1,
                        tftp::FIRMWARE_PATH,
                        &[("blksize", BLKSIZE), ("wsize", WSIZE), ("timeoutms", 1000)],
                    ),
                };
                self.transfer = Some(Transfer { step, port, host: None, next: 1, bytes: 0 });
                self.packets.push_back(datagram(port, self.offered[&tftp::SERVICE], &request));
            }
        }
        let clients_done = self.requests.is_empty() && self.waiting.is_none();
        if clients_done && self.steps.is_empty() && self.transfer.is_none() && !self.wlfw_announced {
            self.wlfw_announced = true;
            for port in 0..23 {
                self.packets.push_back(record(6, [MODEM_NODE, 0x6000 + port, 0, 0], u32::MAX));
            }
            self.packets.push_back(record(4, [qrtr::WLFW_SERVICE, 1, MODEM_NODE, WLFW_PORT], 1));
        }
    }

    /// One turn of the modem: read some of what we wrote, do its work, and
    /// write what fits.
    fn tick(&mut self, pipe: &mut Pipe) {
        let mut budget = [0usize, 512, 4096, 9000, 16384][self.random() as usize % 5];
        if self.eager {
            budget = usize::MAX;
        }
        while let Some(f) = pipe.tx.front() {
            if f.len() > budget {
                break;
            }
            budget -= f.len();
            let f = pipe.tx.pop_front().unwrap();
            pipe.tx_bytes -= f.len();
            self.frame(&f);
        }
        self.work();
        let fits = |pipe: &Pipe, n: usize| pipe.rx.len() + n <= FIFO;
        while let Some(c) = self.control.front() {
            if !fits(pipe, c.len()) {
                return;
            }
            let c = self.control.pop_front().unwrap();
            pipe.rx.extend(c);
            self.sent_frames += 1;
        }
        for _ in 0..1 + self.random() % 4 {
            let Some(p) = self.packets.front() else { return };
            let Some(i) = self.host_intents.iter().position(|i| !i.2 && i.1 >= p.len()) else { return };
            let mut b = header(9, PEER, self.host_intents[i].0);
            b.extend_from_slice(&(p.len() as u32).to_le_bytes());
            b.extend_from_slice(&0u32.to_le_bytes());
            b.extend_from_slice(p);
            b.resize((b.len() + 7) & !7, 0);
            if !fits(pipe, b.len()) {
                return;
            }
            self.host_intents[i].2 = true;
            self.packets.pop_front();
            pipe.rx.extend(b);
            self.sent_frames += 1;
        }
    }
}

type Run = discovery::firmware::FirmwareDiscovery<Asset, Files>;

struct Outcome {
    pipe: Pipe,
    modem: Modem,
    run: Run,
    found_at: Option<usize>,
    error: Option<(Error, &'static str)>,
}

/// Steps a run against the modem until it reports WLFW or the step budget is
/// spent. Each step is one host poll and one modem turn, as the kernel loop
/// polls about once a millisecond while the modem works.
fn drive(seed: u64, eager: bool) -> Outcome {
    let mut run = discovery::firmware::FirmwareDiscovery::new(
        wlan_asset::Verified::assume_verified(Asset),
        Files::default(),
    )
    .unwrap();
    let mut pipe = Pipe { dma: vec![0; 4096], ..Default::default() };
    let mut modem = Modem::new(seed, eager);
    run.begin().unwrap();
    let mut found_at = None;
    let mut error = None;
    for step in 0..200_000 {
        pipe.step = step as u64;
        match run.poll(&mut pipe) {
            Ok(Some(_)) => {
                found_at = Some(step);
                break;
            }
            Ok(None) => {}
            Err(e) => {
                error = Some((e, run.firmware_observed().failure_stage));
                break;
            }
        }
        modem.tick(&mut pipe);
    }
    Outcome { pipe, modem, run, found_at, error }
}

/// FNV-1a over every frame we wrote, in order, so two builds of the run can be
/// compared by what they put on the wire.
fn transcript(log: &[Vec<u8>]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for frame in log {
        for b in (frame.len() as u32).to_le_bytes().iter().chain(frame) {
            h = (h ^ *b as u64).wrapping_mul(0x100_0000_01b3);
        }
    }
    h
}

fn report(o: &Outcome) -> String {
    let f = o.run.firmware_observed();
    let d = o.run.observed();
    format!(
        "wire={:016x} found_at={:?} error={:?} rx={} tx={} busy={} notifications={} locator={}/{} rmtfs={}/{} rfsa={}/{} \
         tftp requests={} rejected={} finished={} written={} sent_bytes={} modem_bytes={} modem_tftp_done={} \
         resumes={} wlfw={:?}",
        transcript(&o.pipe.log),
        o.found_at,
        o.error,
        d.rx,
        d.tx,
        o.pipe.busy,
        o.pipe.notifications,
        f.locator_requests,
        f.locator_sent,
        f.rmtfs_requests,
        f.rmtfs_sent,
        f.rfsa_requests,
        f.rfsa_sent,
        f.requests,
        f.rejected,
        f.finished,
        f.written,
        f.sent_bytes,
        o.modem.firmware_bytes,
        o.modem.tftp_done,
        o.modem.resumes,
        d.wlfw,
    )
}

/// What the kernel does with a run that reports WLFW found (qcom_wlfw.rs
/// `discover`): start the handshake on the server it reported, then keep
/// polling while the handshake's first request goes out.
fn start_handshake(o: &mut Outcome) -> Result<()> {
    let grant = wlfw::MsaRange::new(0x8df0_0000, 0x10_0000)?;
    o.run.begin_handshake(grant, 1_000, 10_000_000_000)?;
    for step in 0..2_000u64 {
        o.run.handshake_next(1_000 + step)?;
        o.run.poll(&mut o.pipe)?;
        o.modem.tick(&mut o.pipe);
        if o.modem.wlfw_requests > 0 {
            return Ok(());
        }
    }
    Err(Error::Busy)
}

/// The phone's pattern, end to end: every service used, the firmware sent
/// whole and in order under back-pressure, WLFW found, and the handshake
/// started on it with its first request delivered.
#[test]
fn a_run_with_the_phones_pattern_finds_wlfw_and_starts_the_handshake() {
    for seed in [1u64, 2, 3, 0x2035, 0xdcf3_2233] {
        let mut o = drive(seed, false);
        let line = report(&o);
        eprintln!("seed {seed:#x}: {line}");
        assert!(o.error.is_none(), "seed {seed:#x}: the run refused: {line}");
        assert!(o.found_at.is_some(), "seed {seed:#x}: WLFW was never reported: {line}");
        let f = o.run.firmware_observed();
        assert!(o.pipe.busy > 0, "seed {seed:#x}: the modem never pushed back, so this tested nothing");
        assert_eq!(o.modem.firmware_bytes, wlan_asset::LOGICAL_BYTES, "seed {seed:#x}: {line}");
        assert_eq!(f.sent_bytes, wlan_asset::LOGICAL_BYTES, "seed {seed:#x}: {line}");
        assert_eq!((f.requests, f.rejected, f.finished, f.written), (10, 6, 3, 1), "seed {seed:#x}: {line}");
        assert_eq!((f.rmtfs_requests, f.rmtfs_sent, f.rfsa_requests, f.rfsa_sent), (12, 12, 1, 1), "{line}");
        assert_eq!((f.locator_requests, f.locator_sent), (4, 4), "seed {seed:#x}: {line}");
        // Timed in steps: every firmware block counted, at most a window of
        // blocks per ACK, the large intent asked for, and the ACK waits seen.
        let t = f.tftp;
        eprintln!("seed {seed:#x}: {t:?}");
        let blocks = wlan_asset::LOGICAL_BYTES.div_ceil(BLKSIZE as u64) as u32;
        assert!(t.blocks >= blocks && t.acks >= blocks / WSIZE as u32, "seed {seed:#x}: {t:?}");
        assert!(t.intent_requests > 0 && t.intent_ns > 0, "seed {seed:#x}: {t:?}");
        assert!(t.ack_wait_ns > 0 && t.ack_wait_max_ns <= t.ack_wait_ns, "seed {seed:#x}: {t:?}");
        assert!(t.answer_max_ns <= t.answer_ns, "seed {seed:#x}: {t:?}");
        assert_eq!(o.run.server().map(|s| s.address.port), Some(WLFW_PORT), "seed {seed:#x}: found, so it is the server");
        let started = start_handshake(&mut o);
        let f = o.run.firmware_observed();
        assert!(
            started.is_ok(),
            "seed {seed:#x}: handshake {started:?} stage={:?} raw={:?}: {line}",
            f.failure_stage,
            f.raw
        );
        assert!(o.run.handshake().is_some());
    }
}

/// The same run with a modem that reads everything we write on every turn, so
/// a written frame is never refused (firmware blocks still wait for an
/// intent). This is the shape gates 3-8 reached on the phone: the service
/// found, then the handshake refused.
#[test]
fn a_run_without_back_pressure_finds_wlfw_and_starts_the_handshake() {
    for seed in [1u64, 0xdcf3_2233] {
        let mut o = drive(seed, true);
        let line = report(&o);
        eprintln!("eager seed {seed:#x}: {line}");
        assert!(o.error.is_none() && o.found_at.is_some(), "seed {seed:#x}: {line}");
        assert_eq!(o.run.firmware_observed().sent_bytes, wlan_asset::LOGICAL_BYTES, "{line}");
        let started = start_handshake(&mut o);
        let f = o.run.firmware_observed();
        assert!(
            started.is_ok(),
            "seed {seed:#x}: handshake {started:?} stage={:?} raw={:?}: {line}",
            f.failure_stage,
            f.raw
        );
    }
}

/// After WLFW is found the same session carries a client port to the location
/// service (QRTR_OPEN/SEND/RECV over MODEM_SERVE): the request goes out behind
/// the file services, and the response and indication come back on the port,
/// under back-pressure, while the modem keeps being served.
#[test]
fn a_client_port_reaches_the_location_service_on_the_same_session() {
    for seed in [1u64, 0x2035] {
        let mut o = drive(seed, false);
        assert!(o.found_at.is_some(), "seed {seed:#x}: {}", report(&o));
        start_handshake(&mut o).unwrap();
        assert_eq!(o.run.open_port(0x7777), Err(Error::Missing), "an unannounced service has no port");
        let port = o.run.open_port(qrtr::LOC_SERVICE).unwrap();
        assert!(port >= router::FIRST_CLIENT_PORT);
        let mut request = qmi::Builder::new(qmi::Kind::Request, 1, 0x32);
        request.field(0x10, &[0]).unwrap();
        o.run.send_port(port, &request.finish()).unwrap();
        let mut got = Vec::new();
        for step in 0..5_000u64 {
            o.run.handshake_next(10_000 + step).unwrap();
            o.run.poll(&mut o.pipe).unwrap();
            o.modem.tick(&mut o.pipe);
            while let Some(body) = o.run.receive_port(port).unwrap() {
                got.push(qmi::Message::parse(&body).unwrap().kind);
            }
            if got.len() == 2 {
                break;
            }
        }
        assert_eq!(o.modem.loc_requests, 1, "seed {seed:#x}");
        assert_eq!(got, [qmi::Kind::Response, qmi::Kind::Indication], "seed {seed:#x}");
        let f = o.run.firmware_observed();
        assert_eq!((f.client_sent, f.client_received), (1, 2), "seed {seed:#x}");
        assert!(o.modem.resumes > 71, "seed {seed:#x}: the router answered confirm_rx on the client port");
    }
}
