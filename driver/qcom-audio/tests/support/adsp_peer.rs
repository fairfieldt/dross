//! Simulated ADSP GLINK peer on fake SMEM, shared by tests/adsp_apr.rs and
//! tools/check-adsp-start.py (which runs it behind the kernel's APR stage).
#![allow(dead_code)]
extern crate alloc;
use self::alloc::{vec, vec::Vec};
use qcom_audio::{adsp_glink::{Shared, TX_BYTES}, q6core};

pub const DESC: usize = 0x100;
pub const TX: usize = 0x200;
pub const RX: usize = TX + TX_BYTES;
pub const PEER: u16 = 7;
pub const STEP_US: u64 = 200;

#[derive(Clone, Copy, PartialEq)]
pub enum Reply {
    State(u32, usize),
    Unsupported,
    /// PHONE_REPLY verbatim.
    Phone,
    Never,
    Late(u64),
}
#[derive(Clone, Copy)]
pub struct Script {
    pub fifo_at: u64,
    pub rx_bytes: usize,
    pub version: bool,
    pub open: bool,
    pub intents: bool,
    pub others: usize,
    /// The ADSP's channel id for apr_audio_svc, and its VERSION features.
    pub rcid: u16,
    pub features: u32,
    /// Extra one-intent INTENT commands after our OPEN_ACK, and after our
    /// GET_STATE arrives (before the reply), as the ADSP sent in adsp-apr-1.
    pub single_intents: usize,
    pub late_intents: usize,
    /// Commands for channels we never opened: INTENT, SIGNALS, data, RX_DONE,
    /// INTENT_REQ(_ACK), CLOSE and CLOSE_ACK.
    pub foreign: bool,
    pub reply: Reply,
}
impl Default for Script {
    fn default() -> Self {
        Self {
            fifo_at: 0,
            rx_bytes: 16384,
            version: true,
            open: true,
            intents: true,
            others: 2,
            rcid: PEER,
            features: 1,
            single_intents: 0,
            late_intents: 0,
            foreign: false,
            reply: Reply::State(1, 0),
        }
    }
}
pub struct World {
    pub words: Vec<u32>,
    pub kicks: u32,
}
impl Shared for World {
    fn read32(&mut self, o: usize) -> qcom_audio::Result<u32> {
        assert!(o & 3 == 0);
        Ok(self.words[o / 4])
    }
    fn write32(&mut self, o: usize, v: u32) -> qcom_audio::Result<()> {
        // Host writes: TX FIFO, TX head and RX tail only.
        assert!((TX..TX + TX_BYTES).contains(&o) || o == DESC + 4 || o == DESC + 8, "host write at {o:#x}");
        self.words[o / 4] = v;
        Ok(())
    }
    fn barrier(&mut self) {}
    fn kick(&mut self) -> qcom_audio::Result<()> {
        self.kicks += 1;
        Ok(())
    }
}
pub fn control(cmd: u16, ch: u16, value: u32) -> Vec<u8> {
    let mut b = cmd.to_le_bytes().to_vec();
    b.extend_from_slice(&ch.to_le_bytes());
    b.extend_from_slice(&value.to_le_bytes());
    b
}
pub fn open(ch: u16, name: &[u8]) -> Vec<u8> {
    let mut b = control(2, ch, name.len() as u32);
    b.extend_from_slice(name);
    b.resize((b.len() + 7) & !7, 0);
    b
}
/// The ADSP's GET_STATE reply in adsp-apr-2 as read from the console: APR
/// version 1, 8-word header, message type 0, token 1, state 1.
pub const PHONE_REPLY: [u8; 36] = [
    0x81, 0x00, 0x24, 0x00, 0x03, 0x04, 0x00, 0x00, 0x03, 0x05, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x0d, 0x29, 0x01,
    0x00, 0x02, 0x01, 0x00, 0x04, 0x0b, 0x9c, 0x9f, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
];
/// Channels the ADSP opened besides apr_audio_svc on the phone (adsp-apr-1).
pub const PHONE_CHANNELS: [&[u8]; 5] =
    [b"fastrpcglink-apps-dsp\0", b"glink_ssr\0", b"IPCRTR\0", b"LOOPBACK_CTL_LPASS\0", b"apr_apps2\0"];
pub fn word(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}
/// After GET_STATE, the simulated ADSP's AFE/ASM/ADM services: every command
/// is answered as the phone's ADSP answers (APR version 1, 8-word header),
/// WRITE_DONE `write_us` after each write, RENDERED_EOS `eos_us` after EOS.
#[derive(Clone, Default)]
pub struct AudioDsp {
    /// Opcode to answer with a nonzero status instead, and that status.
    pub fail: Option<(u32, u32)>,
    /// Opcodes never answered.
    pub silent: Vec<u32>,
    pub write_us: u64,
    pub eos_us: u64,
    /// Every request received, in order.
    pub requests: Vec<Vec<u8>>,
    pub queue: Vec<(u64, Vec<u8>)>,
}
pub const MAP_HANDLE: u32 = 0x5a5a_0001;
pub const COPP_ID: u16 = 2;
impl AudioDsp {
    fn answer(&mut self, request: &[u8], now: u64) {
        self.requests.push(request.to_vec());
        let op = word(request, 16);
        if self.silent.contains(&op) {
            return;
        }
        let basic = |status: u32| {
            let mut p = op.to_le_bytes().to_vec();
            p.extend_from_slice(&status.to_le_bytes());
            (0x0001_10e8, p, 0)
        };
        let (opcode, payload, delay): (u32, Vec<u8>, u64) = match self.fail {
            Some((f, status)) if f == op => basic(status),
            _ => match op {
                0x0001_0d92 => (0x0001_0d93, MAP_HANDLE.to_le_bytes().to_vec(), 0),
                0x0001_0326 => {
                    let mut p = 0u32.to_le_bytes().to_vec();
                    p.extend_from_slice(&COPP_ID.to_le_bytes());
                    p.extend_from_slice(&0u16.to_le_bytes());
                    (0x0001_0329, p, 0)
                }
                0x0001_0dab => {
                    let mut p = request[20..32].to_vec();
                    p.extend_from_slice(&0u32.to_le_bytes());
                    (0x0001_0d99, p, self.write_us)
                }
                0x0001_0bdb => (0x0001_0c1c, Vec::new(), self.eos_us),
                _ => basic(0),
            },
        };
        let mut p = vec![0u8; 32];
        p[0..2].copy_from_slice(&if opcode == 0x0001_0c1c || opcode == 0x0001_0d99 { 0x0081u16 } else { 0x0181u16 }.to_le_bytes());
        p[2..4].copy_from_slice(&((32 + payload.len()) as u16).to_le_bytes());
        p[4] = request[8];
        p[5] = 4;
        p[6..8].copy_from_slice(&request[10..12]);
        p[8] = request[4];
        p[9] = 5;
        p[10..12].copy_from_slice(&request[6..8]);
        let token = if opcode == 0x0001_0c1c { 0 } else { word(request, 12) };
        p[12..16].copy_from_slice(&token.to_le_bytes());
        p[16..20].copy_from_slice(&opcode.to_le_bytes());
        p.extend_from_slice(&payload);
        self.queue.push((now + delay, p));
    }
    fn due(&mut self, now: u64) -> Vec<Vec<u8>> {
        let (ready, later): (Vec<_>, Vec<_>) = self.queue.drain(..).partition(|(at, _)| *at <= now);
        self.queue = later;
        ready.into_iter().map(|(_, p)| p).collect()
    }
}
/// Simulated ADSP: its TX FIFO is our RX FIFO at `RX`.
pub struct Peer {
    pub audio: Option<AudioDsp>,
    pub s: Script,
    pub head: usize,
    pub host_channel: Option<u16>,
    pub host_intents: Vec<(u32, u32)>,
    pub started: bool,
    pub request: Option<(Vec<u8>, u64)>,
    pub replied: bool,
    pub host_rx_done: u32,
    pub host_intent_count: usize,
    pub seen: Vec<u16>,
}
impl Peer {
    pub fn new(s: Script) -> Self {
        Self { audio: None, s, head: 0, host_channel: None, host_intents: Vec::new(), started: false, request: None, replied: false, host_rx_done: 0, host_intent_count: 0, seen: Vec::new() }
    }
    pub fn send(&mut self, w: &mut World, frame: &[u8]) {
        let n = self.s.rx_bytes;
        let tail = w.words[(DESC + 8) / 4] as usize;
        let used = (self.head + n - tail) % n;
        assert!(used + frame.len() + 8 <= n, "peer FIFO full");
        for (k, chunk) in frame.chunks(4).enumerate() {
            let mut v = [0u8; 4];
            v[..chunk.len()].copy_from_slice(chunk);
            w.words[(RX + (self.head + k * 4) % n) / 4] = u32::from_le_bytes(v);
        }
        self.head = (self.head + frame.len()) % n;
        w.words[(DESC + 12) / 4] = self.head as u32;
    }
    pub fn host_frames(&mut self, w: &mut World) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        loop {
            let tail = w.words[DESC / 4] as usize;
            let head = w.words[(DESC + 4) / 4] as usize;
            if tail == head {
                return out;
            }
            let at = |k: usize| w.words[(TX + (tail + k) % TX_BYTES) / 4].to_le_bytes();
            let mut b: Vec<u8> = [at(0), at(4)].concat();
            let cmd = u16::from_le_bytes([b[0], b[1]]);
            let value = word(&b, 4) as usize;
            let size = match cmd {
                2 => 8 + value,
                5 => 8 + 8 * value,
                9 | 12 => {
                    b.extend_from_slice(&at(8));
                    16 + word(&b, 8) as usize
                }
                _ => 8,
            };
            let size = (size + 7) & !7;
            b.clear();
            for k in (0..size).step_by(4) {
                b.extend_from_slice(&at(k));
            }
            w.words[DESC / 4] = ((tail + size) % TX_BYTES) as u32;
            out.push(b);
        }
    }
    fn reply(&self, request: &[u8], opcode: u32, payload: &[u8]) -> Vec<u8> {
        let mut p = vec![0u8; 20];
        p[0..2].copy_from_slice(&0x0150u16.to_le_bytes());
        p[2..4].copy_from_slice(&((20 + payload.len()) as u16).to_le_bytes());
        p[4] = 3;
        p[5] = 4;
        p[8] = 3;
        p[9] = 5;
        p[12..16].copy_from_slice(&request[12..16]);
        p[16..20].copy_from_slice(&opcode.to_le_bytes());
        p.extend_from_slice(payload);
        p
    }
    fn deliver(&mut self, w: &mut World, packet: &[u8]) {
        let (_, id) = self.host_intents.remove(0);
        let mut f = control(9, self.s.rcid, id);
        f.extend_from_slice(&(packet.len() as u32).to_le_bytes());
        f.extend_from_slice(&0u32.to_le_bytes());
        f.extend_from_slice(packet);
        f.resize((f.len() + 7) & !7, 0);
        self.send(w, &f);
    }
    pub fn single_intent(&mut self, w: &mut World, id: u32) {
        let mut b = control(5, self.s.rcid, 1);
        b.extend_from_slice(&512u32.to_le_bytes());
        b.extend_from_slice(&id.to_le_bytes());
        self.send(w, &b);
    }
    /// Linux drops these for channels it has no endpoint on.
    pub fn foreign(&mut self, w: &mut World) {
        let mut b = control(5, 20, 1);
        b.extend_from_slice(&1024u32.to_le_bytes());
        b.extend_from_slice(&7u32.to_le_bytes());
        self.send(w, &b);
        self.send(w, &control(15, 21, 3));
        let mut d = control(9, 22, 1);
        d.extend_from_slice(&8u32.to_le_bytes());
        d.extend_from_slice(&0u32.to_le_bytes());
        d.extend_from_slice(&[0xab; 8]);
        self.send(w, &d);
        self.send(w, &control(14, 20, 1));
        self.send(w, &control(7, 21, 64));
        self.send(w, &control(8, 22, 1));
        self.send(w, &control(3, 23, 0));
        self.send(w, &control(11, 9, 0));
    }
    pub fn run(&mut self, w: &mut World, now: u64) {
        if now < self.s.fifo_at {
            return;
        }
        if !self.started {
            self.started = true;
            if self.s.version {
                self.send(w, &control(0, 1, self.s.features));
            }
            for n in 0..self.s.others {
                let name: &[u8] = PHONE_CHANNELS[n % PHONE_CHANNELS.len()];
                self.send(w, &open(20 + n as u16, name));
            }
            if self.s.open {
                self.send(w, &open(self.s.rcid, b"apr_audio_svc\0"));
            }
        }
        for f in self.host_frames(w) {
            let cmd = u16::from_le_bytes([f[0], f[1]]);
            let ch = u16::from_le_bytes([f[2], f[3]]);
            let value = word(&f, 4);
            self.seen.push(cmd);
            match cmd {
                0 if self.s.version => self.send(w, &control(1, 1, value & self.s.features)),
                2 => {
                    assert_eq!(&f[8..8 + value as usize], b"apr_audio_svc\0");
                    self.host_channel = Some(ch);
                    self.send(w, &control(4, ch, 0));
                }
                4 => {
                    assert_eq!(ch, self.s.rcid);
                    if self.s.foreign {
                        self.foreign(w);
                    }
                    for n in 0..self.s.single_intents {
                        self.single_intent(w, 100 + n as u32);
                    }
                    if self.s.intents {
                        let mut b = control(5, self.s.rcid, 2);
                        for id in [50u32, 51] {
                            b.extend_from_slice(&512u32.to_le_bytes());
                            b.extend_from_slice(&id.to_le_bytes());
                        }
                        self.send(w, &b);
                    }
                }
                5 => {
                    for pair in f[8..].chunks(8).take(value as usize) {
                        self.host_intents.push((word(pair, 0), word(pair, 4)));
                    }
                    self.host_intent_count += value as usize;
                }
                7 => {
                    let mut b = control(5, self.s.rcid, 1);
                    b.extend_from_slice(&value.to_le_bytes());
                    b.extend_from_slice(&60u32.to_le_bytes());
                    self.send(w, &b);
                    self.send(w, &control(8, self.s.rcid, 1));
                }
                9 => {
                    let n = word(&f, 8) as usize;
                    let packet = f[16..16 + n].to_vec();
                    for n in 0..self.s.late_intents {
                        self.single_intent(w, 200 + n as u32);
                    }
                    if self.s.foreign {
                        self.foreign(w);
                    }
                    self.send(w, &control(14, self.s.rcid, value));
                    match self.audio.as_mut() {
                        Some(audio) if self.replied => audio.answer(&packet, now),
                        _ => self.request = Some((packet, now)),
                    }
                }
                6 | 14 => {
                    self.host_rx_done += 1;
                    if cmd == 14 && self.audio.is_some() {
                        self.host_intents.push((512, value));
                    }
                }
                _ => {}
            }
        }
        if self.replied {
            if let Some(mut audio) = self.audio.take() {
                for p in audio.due(now) {
                    self.deliver(w, &p);
                }
                self.audio = Some(audio);
            }
        }
        if let Some((request, at)) = self.request.clone() {
            if self.replied {
                return;
            }
            let reply = match self.s.reply {
                Reply::State(state, extra) => {
                    let mut payload = state.to_le_bytes().to_vec();
                    payload.resize(4 + extra, 0xee);
                    Some(self.reply(&request, q6core::STATE_RESPONSE, &payload))
                }
                Reply::Phone => Some(PHONE_REPLY.to_vec()),
                Reply::Unsupported => {
                    let mut payload = q6core::GET_STATE.to_le_bytes().to_vec();
                    payload.extend_from_slice(&3u32.to_le_bytes());
                    Some(self.reply(&request, 0x0001_10e8, &payload))
                }
                Reply::Late(after) if now >= at + after => Some(self.reply(&request, q6core::STATE_RESPONSE, &1u32.to_le_bytes())),
                _ => None,
            };
            if let Some(p) = reply {
                self.replied = true;
                self.deliver(w, &p);
            }
        }
    }
}
pub fn world(s: &Script) -> World {
    World { words: vec![0; (RX + s.rx_bytes) / 4], kicks: 0 }
}
