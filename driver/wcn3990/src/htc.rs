//! ath10k HTC over SNOC copy engines (Linux v6.12 htc.c/htc.h, adc218676eef):
//! frame header and credit trailer, the READY / CONNECT_SERVICE /
//! SETUP_COMPLETE_EX control exchange, and per-endpoint credits and sequence
//! numbers. WCN3990 has use_fw_tx_credits = false: the host starts with one
//! credit, which the WMI control service alone takes.
//!
//! Pure protocol state; the executor moves the returned frames over the CE
//! pipes `snoc::service_pipes` names and feeds received frames back.
use crate::{Error, Result, snoc};
use alloc::{vec, vec::Vec};

pub const HEADER: usize = 8;
pub const MAX_LEN: usize = 4096;
pub const EP_COUNT: usize = 9;
pub const MAX_CTRL_MSG_LEN: usize = 256;
pub const FLAG_NEED_CREDIT_UPDATE: u8 = 0x01;
pub const FLAG_TRAILER_PRESENT: u8 = 0x02;
pub const MSG_READY: u16 = 1;
pub const MSG_CONNECT_SERVICE: u16 = 2;
pub const MSG_CONNECT_SERVICE_RESP: u16 = 3;
pub const MSG_SETUP_COMPLETE_EX: u16 = 5;
pub const CONN_FLAGS_DISABLE_CREDIT_FLOW_CTRL: u16 = 1 << 3;
pub const CONN_FLAGS_RECV_ALLOC_LSB: u16 = 8;
const RECORD_CREDITS: u8 = 1;

/// One received HTC frame, trailer removed and credit reports extracted.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Frame {
    pub eid: u8,
    pub flags: u8,
    pub payload: Vec<u8>,
    pub credits: Vec<(u8, u8)>,
}
/// ath10k_htc_rx_completion_handler's checks, then ath10k_htc_process_trailer
/// for credit records (other records are ignored, as with no lookahead buffer).
pub fn parse(bytes: &[u8]) -> Result<Frame> {
    if bytes.len() < HEADER {
        return Err(Error::Length);
    }
    let eid = bytes[0];
    let flags = bytes[1];
    let len = u16::from_le_bytes([bytes[2], bytes[3]]) as usize;
    if eid as usize >= EP_COUNT {
        return Err(Error::Range);
    }
    if len + HEADER > MAX_LEN || bytes.len() - HEADER < len {
        return Err(Error::Length);
    }
    let mut payload = bytes[HEADER..HEADER + len].to_vec();
    let mut credits = Vec::new();
    if flags & FLAG_TRAILER_PRESENT != 0 {
        let trailer_len = bytes[4] as usize;
        if trailer_len < 4 || trailer_len > len {
            return Err(Error::Length);
        }
        let mut trailer = &payload[len - trailer_len..];
        while !trailer.is_empty() {
            if trailer.len() < 4 || trailer[1] as usize > trailer.len() - 4 {
                return Err(Error::Length);
            }
            let (id, n) = (trailer[0], trailer[1] as usize);
            let body = &trailer[4..4 + n];
            if id == RECORD_CREDITS {
                if n < 4 {
                    return Err(Error::Length);
                }
                for report in body.chunks_exact(4) {
                    if report[0] as usize >= EP_COUNT {
                        break;
                    }
                    credits.push((report[0], report[1]));
                }
            }
            trailer = &trailer[4 + n..];
        }
        payload.truncate(len - trailer_len);
    }
    Ok(Frame { eid, flags, payload, credits })
}
/// ath10k_htc_prepare_tx_skb: header in front of the payload.
pub fn encode(eid: u8, flags: u8, seq: u8, payload: &[u8]) -> Result<Vec<u8>> {
    if payload.len() + HEADER > MAX_LEN {
        return Err(Error::Length);
    }
    let mut b = vec![eid, flags];
    b.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    b.extend_from_slice(&[0, seq, 0, 0]);
    b.extend_from_slice(payload);
    Ok(b)
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Ready {
    pub credit_count: u16,
    pub credit_size: u16,
    pub max_endpoints: u8,
    /// ath10k_htc_ready_extended, when the message is long enough.
    pub version: Option<u8>,
    pub max_msgs_per_bundle: Option<u8>,
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Connected {
    pub service: u16,
    pub eid: u8,
    pub max_msg_size: u16,
    pub ul_pipe: u32,
    pub dl_pipe: u32,
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, PartialOrd, Ord)]
pub enum Stage {
    #[default]
    WaitReady,
    ConnectHtt,
    ConnectWmi,
    Start,
    Started,
}
/// One frame for the executor to send on `pipe` with CE transfer id `eid`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Outgoing {
    pub pipe: u32,
    pub eid: u8,
    pub bytes: Vec<u8>,
}
#[derive(Clone, Copy, Debug, Default)]
struct Endpoint {
    service: u16,
    credit_flow: bool,
    credits: u32,
    seq: u8,
    ul_pipe: u32,
    dl_pipe: u32,
}

/// ath10k_htc_init, wait_target, htt/wmi connect and htc_start, as a state machine.
pub struct Htc {
    stage: Stage,
    endpoints: [Endpoint; EP_COUNT],
    credit_size: u32,
    pending: bool,
    pub ready: Option<Ready>,
    pub htt: Option<Connected>,
    pub wmi: Option<Connected>,
}
impl Htc {
    pub fn new() -> Result<Self> {
        let mut endpoints = [Endpoint { credit_flow: true, ..Endpoint::default() }; EP_COUNT];
        // ath10k_htc_init connects the pseudo control service on EP0 without credits.
        let (ul, dl) = snoc::service_pipes(snoc::service::RSVD_CTRL).ok_or(Error::Missing)?;
        endpoints[0] = Endpoint { service: snoc::service::RSVD_CTRL as u16, credit_flow: false, credits: 0, seq: 0, ul_pipe: ul, dl_pipe: dl };
        Ok(Self { stage: Stage::WaitReady, endpoints, credit_size: 0, pending: false, ready: None, htt: None, wmi: None })
    }
    pub fn stage(&self) -> Stage {
        self.stage
    }
    /// The connection state, for a restarted owner that keeps the running firmware (`restore`).
    pub fn save(&self, out: &mut Vec<u64>) {
        out.push(self.stage as u64);
        out.push(u64::from(self.credit_size));
        out.push(self.pending as u64);
        for e in &self.endpoints {
            out.extend([u64::from(e.service), e.credit_flow as u64, u64::from(e.credits), u64::from(e.seq), u64::from(e.ul_pipe), u64::from(e.dl_pipe)]);
        }
        let r = self.ready.unwrap_or_default();
        out.extend([self.ready.is_some() as u64, u64::from(r.credit_count), u64::from(r.credit_size), u64::from(r.max_endpoints)]);
        for c in [self.htt, self.wmi] {
            let c = c.map(|c| [1, u64::from(c.service), u64::from(c.eid), u64::from(c.max_msg_size), u64::from(c.ul_pipe), u64::from(c.dl_pipe)]);
            out.extend(c.unwrap_or([0; 6]));
        }
    }
    pub fn restore(words: &mut impl Iterator<Item = u64>) -> Option<Self> {
        let mut h = Self::new().ok()?;
        let mut w = || words.next();
        h.stage = match w()? {
            0 => Stage::WaitReady,
            1 => Stage::ConnectHtt,
            2 => Stage::ConnectWmi,
            3 => Stage::Start,
            4 => Stage::Started,
            _ => return None,
        };
        h.credit_size = w()? as u32;
        h.pending = w()? == 1;
        for e in h.endpoints.iter_mut() {
            *e = Endpoint { service: w()? as u16, credit_flow: w()? == 1, credits: w()? as u32, seq: w()? as u8, ul_pipe: w()? as u32, dl_pipe: w()? as u32 };
        }
        let ready = w()? == 1;
        let r = Ready { credit_count: w()? as u16, credit_size: w()? as u16, max_endpoints: w()? as u8, version: None, max_msgs_per_bundle: None };
        h.ready = ready.then_some(r);
        let mut connected = || -> Option<Option<Connected>> {
            let present = w()? == 1;
            let c = Connected { service: w()? as u16, eid: w()? as u8, max_msg_size: w()? as u16, ul_pipe: w()? as u32, dl_pipe: w()? as u32 };
            Some(present.then_some(c))
        };
        h.htt = connected()?;
        h.wmi = connected()?;
        Some(h)
    }
    pub fn credits(&self, eid: u8) -> u32 {
        self.endpoints.get(eid as usize).map_or(0, |e| e.credits)
    }
    /// ath10k_htc_send: credit check and consumption, header, sequence number.
    pub fn send(&mut self, eid: u8, payload: &[u8]) -> Result<Outgoing> {
        let ep = self.endpoints.get_mut(eid as usize).ok_or(Error::Range)?;
        if ep.service == 0 {
            return Err(Error::Missing);
        }
        let len = payload.len() + HEADER;
        if ep.credit_flow {
            let needed = len.div_ceil(self.credit_size.max(1) as usize) as u32;
            if ep.credits < needed {
                return Err(Error::Busy);
            }
            ep.credits -= needed;
        }
        let flags = if ep.credit_flow { FLAG_NEED_CREDIT_UPDATE } else { 0 };
        let bytes = encode(eid, flags, ep.seq, payload)?;
        ep.seq = ep.seq.wrapping_add(1);
        Ok(Outgoing { pipe: ep.ul_pipe, eid, bytes })
    }
    fn control(&mut self, id: u16, body: &[u8]) -> Result<Outgoing> {
        let mut msg = id.to_le_bytes().to_vec();
        msg.extend_from_slice(body);
        self.send(0, &msg)
    }
    fn connect(&mut self, service: u32) -> Result<Outgoing> {
        // ath10k_htc_get_credit_allocation: WMI control takes every credit;
        // every other service disables credit flow control.
        let (alloc, mut flags) = if service == snoc::service::WMI_CONTROL {
            (self.ready.map_or(0, |_| 1u16), 0)
        } else {
            (0, CONN_FLAGS_DISABLE_CREDIT_FLOW_CTRL)
        };
        flags |= alloc << CONN_FLAGS_RECV_ALLOC_LSB;
        let mut body = (service as u16).to_le_bytes().to_vec();
        body.extend_from_slice(&flags.to_le_bytes());
        body.extend_from_slice(&[0, 0]);
        self.pending = true;
        self.control(MSG_CONNECT_SERVICE, &body)
    }
    /// The next control frame to send, if the exchange is waiting on the host.
    pub fn next(&mut self) -> Result<Option<Outgoing>> {
        if self.pending {
            return Ok(None);
        }
        match self.stage {
            Stage::WaitReady | Stage::Started => Ok(None),
            Stage::ConnectHtt => self.connect(snoc::service::HTT_DATA_MSG).map(Some),
            Stage::ConnectWmi => self.connect(snoc::service::WMI_CONTROL).map(Some),
            Stage::Start => {
                // ath10k_htc_start: SETUP_COMPLETE_EX, all fields zero on SNOC.
                let out = self.control(MSG_SETUP_COMPLETE_EX, &[0; 10])?;
                self.stage = Stage::Started;
                Ok(Some(out))
            }
        }
    }
    /// A received frame: control messages advance the exchange; others are returned.
    pub fn receive(&mut self, bytes: &[u8]) -> Result<Option<Frame>> {
        let frame = parse(bytes)?;
        for &(eid, credits) in &frame.credits {
            self.endpoints[eid as usize].credits += u32::from(credits);
        }
        if self.endpoints[frame.eid as usize].service == 0 {
            return Err(Error::Correlation);
        }
        if frame.payload.is_empty() {
            return Ok(None);
        }
        if frame.eid != 0 {
            return Ok(Some(frame));
        }
        let p = &frame.payload;
        if p.len() < 2 || p.len() > MAX_CTRL_MSG_LEN {
            return Err(Error::Length);
        }
        let id = u16::from_le_bytes([p[0], p[1]]);
        match (self.stage, id) {
            (Stage::WaitReady, MSG_READY) => {
                if p.len() < 2 + 6 {
                    return Err(Error::Length);
                }
                let ready = Ready {
                    credit_count: u16::from_le_bytes([p[2], p[3]]),
                    credit_size: u16::from_le_bytes([p[4], p[5]]),
                    max_endpoints: p[6],
                    version: (p.len() >= 2 + 10).then(|| p[8]),
                    max_msgs_per_bundle: (p.len() >= 2 + 10).then(|| p[9]),
                };
                if ready.credit_size == 0 {
                    return Err(Error::Range);
                }
                // use_fw_tx_credits = false: one credit, whatever the target offers.
                self.credit_size = u32::from(ready.credit_size);
                self.ready = Some(ready);
                self.stage = Stage::ConnectHtt;
            }
            (Stage::ConnectHtt | Stage::ConnectWmi, MSG_CONNECT_SERVICE_RESP) if self.pending => {
                if p.len() < 2 + 6 {
                    return Err(Error::Length);
                }
                let service = u16::from_le_bytes([p[2], p[3]]);
                let (status, eid) = (p[4], p[5]);
                let max_msg_size = u16::from_le_bytes([p[6], p[7]]);
                let wanted = if self.stage == Stage::ConnectHtt { snoc::service::HTT_DATA_MSG } else { snoc::service::WMI_CONTROL };
                if status != 0 {
                    return Err(Error::Remote { result: u16::from(status), error: service });
                }
                if service as u32 != wanted || eid == 0 || eid as usize >= EP_COUNT || max_msg_size == 0 {
                    return Err(Error::Correlation);
                }
                if self.endpoints[eid as usize].service != 0 {
                    return Err(Error::Duplicate);
                }
                let (ul, dl) = snoc::service_pipes(wanted).ok_or(Error::Missing)?;
                let wmi = wanted == snoc::service::WMI_CONTROL;
                self.endpoints[eid as usize] = Endpoint {
                    service,
                    credit_flow: wmi,
                    credits: u32::from(wmi),
                    seq: 0,
                    ul_pipe: ul,
                    dl_pipe: dl,
                };
                let c = Connected { service, eid, max_msg_size, ul_pipe: ul, dl_pipe: dl };
                if wmi {
                    self.wmi = Some(c);
                    self.stage = Stage::Start;
                } else {
                    self.htt = Some(c);
                    self.stage = Stage::ConnectWmi;
                }
                self.pending = false;
            }
            _ => return Err(Error::Correlation),
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn control(id: u16, body: &[u8]) -> Vec<u8> {
        let mut p = id.to_le_bytes().to_vec();
        p.extend_from_slice(body);
        encode(0, 0, 0, &p).unwrap()
    }
    #[test]
    fn ready_connect_htt_then_wmi_then_setup_complete() {
        let mut h = Htc::new().unwrap();
        assert_eq!(h.next().unwrap(), None, "nothing before READY");
        // READY extended: 2 credits of 1792 bytes, 9 endpoints, HTC 2.1.
        h.receive(&control(MSG_READY, &[2, 0, 0, 7, 9, 0, 1, 1, 0, 0])).unwrap();
        assert_eq!(h.ready.unwrap().credit_size, 1792);
        let out = h.next().unwrap().unwrap();
        // EP0, no credit update, seq 0; CONNECT_SERVICE HTT_DATA_MSG flags 0x0008.
        assert_eq!((out.pipe, out.eid), (0, 0));
        assert_eq!(out.bytes, [0, 0, 8, 0, 0, 0, 0, 0, 2, 0, 0, 3, 8, 0, 0, 0]);
        assert_eq!(h.next().unwrap(), None, "one control request at a time");
        h.receive(&control(MSG_CONNECT_SERVICE_RESP, &[0, 3, 0, 1, 0x00, 0x08])).unwrap();
        assert_eq!(h.htt.unwrap(), Connected { service: 0x300, eid: 1, max_msg_size: 2048, ul_pipe: 4, dl_pipe: 1 });
        let out = h.next().unwrap().unwrap();
        // seq 1; WMI_CONTROL with RECV_ALLOC 1 and credit flow on.
        assert_eq!(out.bytes, [0, 0, 8, 0, 0, 1, 0, 0, 2, 0, 0, 1, 0, 1, 0, 0]);
        h.receive(&control(MSG_CONNECT_SERVICE_RESP, &[0, 1, 0, 2, 0x00, 0x08])).unwrap();
        assert_eq!(h.wmi.unwrap().eid, 2);
        assert_eq!((h.wmi.unwrap().ul_pipe, h.wmi.unwrap().dl_pipe), (3, 2));
        assert_eq!(h.credits(2), 1);
        let out = h.next().unwrap().unwrap();
        assert_eq!(out.bytes, [0, 0, 12, 0, 0, 2, 0, 0, 5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(h.stage(), Stage::Started);
        // WMI send consumes the one credit and asks for an update.
        let w = h.send(2, &[1, 0, 0, 0]).unwrap();
        assert_eq!((w.pipe, w.eid, &w.bytes[..6]), (3, 2, &[2, 1, 4, 0, 0, 0][..]));
        assert_eq!(h.send(2, &[1, 0, 0, 0]), Err(Error::Busy));
        // A credit report in a trailer returns it; the frame body is delivered.
        let mut frame = encode(2, FLAG_TRAILER_PRESENT, 0, &[9, 9, 1, 4, 0, 0, 2, 1, 0, 0]).unwrap();
        frame[4] = 8;
        let got = h.receive(&frame).unwrap().unwrap();
        assert_eq!((got.eid, got.payload.as_slice(), got.credits.as_slice()), (2, &[9, 9][..], &[(2, 1)][..]));
        assert_eq!(h.credits(2), 1);
        assert!(h.send(2, &[0; 1792]).is_err(), "two credits needed for 1800 bytes");
    }
    #[test]
    fn refusals_do_not_advance() {
        let mut h = Htc::new().unwrap();
        assert_eq!(h.receive(&control(MSG_READY, &[1, 0, 0, 0, 9, 0])), Err(Error::Range));
        assert_eq!(h.receive(&control(MSG_CONNECT_SERVICE_RESP, &[0, 3, 0, 1, 0, 8])), Err(Error::Correlation));
        h.receive(&control(MSG_READY, &[1, 0, 0, 8, 9, 0])).unwrap();
        assert!(h.ready.unwrap().version.is_none());
        h.next().unwrap();
        assert_eq!(
            h.receive(&control(MSG_CONNECT_SERVICE_RESP, &[0, 3, 2, 1, 0, 8])),
            Err(Error::Remote { result: 2, error: 0x300 })
        );
        assert_eq!(h.stage(), Stage::ConnectHtt);
        // Frames for unconnected endpoints, bad lengths and trailers are refused.
        assert_eq!(h.receive(&encode(4, 0, 0, &[1]).unwrap()), Err(Error::Correlation));
        assert_eq!(parse(&[0, 0, 9, 0, 0, 0, 0, 0, 1]), Err(Error::Length));
        assert_eq!(parse(&[9, 0, 0, 0, 0, 0, 0, 0]), Err(Error::Range));
        let mut bad = encode(0, FLAG_TRAILER_PRESENT, 0, &[1, 4, 0, 0]).unwrap();
        bad[4] = 2;
        assert_eq!(parse(&bad), Err(Error::Length));
    }
}
