// SPDX-License-Identifier: GPL-2.0-only
//! apple-usbd's handoffs in dross_rt::service's typed form (every handle's kind and rights checked, all or nothing),
//! and the older byte formats (`handoff`), still read so a build can replace one that wrote them.
use crate::{cable::Cable, handoff};
use alloc::vec::Vec;
use dross_rt::{Handle, service::{Handoff, Reader, Writer}};

/// What a port owner leaves: its cable, its DMA domain and next free address, the disk window its client maps (with
/// the window's record) and the kernel's PHY description as it arrived.
pub struct Port {
    pub cable: Cable,
    pub domain: Option<(Handle, u64)>,
    pub disk: Option<(Handle, handoff::Disk)>,
    pub description: (Vec<u8>, Vec<Handle>),
}

const PORT: &[u8] = b"apple-usbd port";
const WATCHER: &[u8] = b"apple-usbd watcher";

fn description(w: &mut Writer, (bytes, handles): &(Vec<u8>, Vec<Handle>)) {
    w.bytes(bytes).u64(handles.len() as u64);
    for &h in handles { w.handle(h); }
}

fn read_description(r: &mut Reader) -> Option<(Vec<u8>, Vec<Handle>)> {
    let bytes = r.bytes()?.to_vec();
    let n = r.u64()?;
    let handles = (0..n).map(|_| r.handle()).collect::<Option<Vec<_>>>()?;
    Some((bytes, handles))
}

pub fn write_port(port: &Port) -> Writer {
    let mut w = Writer::default();
    w.bytes(PORT).u64(port.cable.encode()[0] as u64);
    match port.domain {
        Some((domain, next)) => { w.u64(1).u64(next).handle(domain); }
        None => { w.u64(0); }
    }
    match &port.disk {
        Some((window, d)) => {
            w.u64(1).u64(d.iova).u64(d.len).u64(d.generation).u64(d.shared as u64)
                .bytes(d.identity.as_deref().unwrap_or(&[])).handle(*window);
        }
        None => { w.u64(0); }
    }
    description(&mut w, &port.description);
    w
}

pub fn read_port(h: &Handoff) -> Option<Port> {
    if h.bytes.starts_with(b"USB1") || h.bytes.starts_with(b"USB2") {
        // An older build's handoff: domain, then window, then the description's handles.
        let p = handoff::parse_port(&h.bytes)?;
        let mut at = 0;
        let domain = match p.domain { Some(next) => { at += 1; Some((*h.handles.first()?, next)) } None => None };
        let disk = match p.disk { Some(d) => { at += 1; Some((*h.handles.get(at - 1)?, d)) } None => None };
        return Some(Port { cable: p.cable, domain, disk, description: (p.description.to_vec(), h.handles.get(at..)?.to_vec()) });
    }
    let mut r = Reader::new(h);
    if r.bytes()? != PORT { return None; }
    let cable = Cable::parse(&[u8::try_from(r.u64()?).ok()?])?;
    let domain = match r.u64()? { 0 => None, 1 => { let next = r.u64()?; Some((r.handle()?, next)) } _ => return None };
    let disk = match r.u64()? {
        0 => None,
        1 => {
            let (iova, len, generation, shared) = (r.u64()?, r.u64()?, r.u64()?, r.u64()?);
            let identity = r.bytes()?;
            let d = handoff::Disk { iova, len, generation, shared: shared == 1, identity: (!identity.is_empty()).then(|| identity.to_vec()) };
            Some((r.handle()?, d))
        }
        _ => return None,
    };
    let description = read_description(&mut r)?;
    r.done().then_some(Port { cable, domain, disk, description })
}

pub fn write_watcher(kept: &(Vec<u8>, Vec<Handle>)) -> Writer {
    let mut w = Writer::default();
    w.bytes(WATCHER);
    description(&mut w, kept);
    w
}

pub fn read_watcher(h: &Handoff) -> Option<(Vec<u8>, Vec<Handle>)> {
    if let Some(bytes) = handoff::parse_watcher(&h.bytes) { return Some((bytes.to_vec(), h.handles.clone())); }
    let mut r = Reader::new(h);
    if r.bytes()? != WATCHER { return None; }
    let kept = read_description(&mut r)?;
    r.done().then_some(kept)
}
