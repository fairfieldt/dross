//! What one run of modemd leaves the next, so that `ship.py --restart modemd` (init's `service/stop`) keeps the
//! modem running (unified-architecture §2.6: firmware one-shots restart only by handing over the session).
//!
//! The bytes are [`MAGIC`], the state's length and whether the MSS lease follows; the handles, in [`HANDLES`] order:
//! the SecureFirmware session, SMEM's header, table and pair windows, the watchdog and GLINK interrupt resources, the
//! remote file service's shared buffer, the sealed wlanmdsp, a Memory holding the state, and the MSS lease when its
//! handle can travel (leases that follow their handle, phone/lease-handles: the modem's lease passes to the next run
//! only that way, which adopts it). The state: the SMP2P edge and its receiver, the GLINK
//! FIFOs' indices, the link (channel, router, locator, finished transfers), the remote file service (handles,
//! written sectors, per-port history) and the location ports. A stop waits, serving, until the link is between
//! requests; a location session is closed first. A run that can't read the handoff can't serve the modem, and
//! can't start it again either: it says so and serves location as unavailable.
use alloc::vec::Vec;

pub const MAGIC: &[u8; 8] = b"modemd 2";
pub const HANDLES: [&str; 10] = [
    "session", "smem-header", "smem-table", "smem-pair", "watchdog-irq", "glink-irq", "share", "wlanmdsp", "state",
    "mss-lease",
];

/// The handoff's bytes: the state's length and whether the lease (the last handle) follows.
pub fn bytes(state_len: u64, lease: bool) -> Vec<u8> {
    let mut b = MAGIC.to_vec();
    b.extend_from_slice(&state_len.to_le_bytes());
    b.push(lease as u8);
    b
}
/// The state's length and whether the lease follows, if `b` is this version's handoff with all its handles.
pub fn parse(b: &[u8], handles: usize) -> Option<(u64, bool)> {
    if b.len() != 17 || &b[..8] != MAGIC || b[16] > 1 {
        return None;
    }
    let lease = b[16] == 1;
    if handles != HANDLES.len() - 1 + lease as usize {
        return None;
    }
    Some((u64::from_le_bytes(b[8..16].try_into().ok()?), lease))
}

#[cfg(all(feature = "native", target_arch = "aarch64"))]
pub use native::*;
#[cfg(all(feature = "native", target_arch = "aarch64"))]
mod native {
    use super::*;
    use crate::{
        boot::{self, Backend, Bell, EPOCH, GLINK_BIT, Smem},
        link::{Link, Share, WlanSource},
        loc::Port,
        modem::{Modem, Up},
    };
    use dross_abi::{secure_firmware as sf, vm};
    use dross_rt::{Handle, deadline::Duration, println, service::{Handoff, Service}, sys, thread};
    use qcom_ipc::{
        fifo_edge::{FifoEdge, Resume},
        save::{Reader, Writer},
        smem::Item,
        smem_owner::Epoch,
        smp2p::{INBOUND_ITEM, Receiver},
        smp2p_host::Host,
        window::{self, Mapped, Segment},
    };
    use qcom_rmtfs::service::Service as Files;
    use wcn3990::{discovery::firmware::FirmwareDiscovery, wlan_asset::Verified};

    /// How long a stop serves the link waiting for it to be between requests.
    const QUIET_LIMIT_NS: u64 = 3_000_000_000;
    /// How long a stop waits for a start-up to finish (about 10 s; a run that left mid-boot would lose the modem).
    const START_LIMIT_NS: u64 = 45_000_000_000;
    /// How long a stop waits for a location session to close.
    const SETTLE_LIMIT_NS: u64 = 5_000_000_000;

    fn item(w: &mut Writer, i: Item) {
        w.u64(i.offset as u64).u64(i.size as u64);
    }
    fn read_item(r: &mut Reader<'_>) -> qcom_ipc::Result<Item> {
        Ok(Item { offset: r.usize()?, size: r.usize()?, cached: false })
    }

    /// The state, or Busy while the link is mid-request.
    fn save(up: &Up) -> Result<Vec<u8>, &'static str> {
        let b = &up.running;
        let mut w = Writer::new();
        let receiver = b.receiver.save().ok_or("SMP2P receiver not qualified")?;
        item(&mut w, b.host.out());
        w.option(b.host.remote(), item);
        for v in receiver {
            w.u64(v);
        }
        w.bool(b.handover).bool(b.proxy_released);
        let edge = up.link.edge.handoff().map_err(|_| "GLINK edge uncertain")?;
        item(&mut w, edge.descriptor);
        item(&mut w, edge.tx);
        w.option(edge.rx, item);
        w.u32(edge.head).u32(edge.tail);
        // The files first: the next run builds the link around them.
        up.link.protocol.files().save(&mut w).map_err(|_| "files busy")?;
        up.link.protocol.save(&mut w).map_err(|_| "link busy")?;
        w.option(up.port, |w, p| {
            w.u32(p.number);
        });
        w.option(up.dms, |w, p| {
            w.u32(p.number);
        });
        Ok(w.finish())
    }

    fn state_memory(state: &[u8]) -> Result<Handle, &'static str> {
        let size = (state.len() as u64).next_multiple_of(4096).max(4096);
        let memory = sys::mem_create(size, 0).map_err(|_| "state memory")?;
        let at = sys::vm_map(memory, 0, size, 0, vm::READ | vm::WRITE).map_err(|_| "state map")?;
        // SAFETY: `size` bytes of this process's own fresh Memory, mapped just now.
        unsafe { core::ptr::copy_nonoverlapping(state.as_ptr(), at as *mut u8, state.len()) };
        let _ = sys::vm_unmap(at, size);
        Ok(memory)
    }

    /// `service/stop`: settle, hand the running modem over, exit. Returns the exit code.
    pub fn stop(service: &Service, modem: &mut Modem) -> i32 {
        let began = sys::clock();
        while modem.starting() && sys::clock() - began < START_LIMIT_NS {
            modem.pump(sys::clock());
            thread::sleep(Duration::from_nanos(10_000_000));
        }
        if modem.session_open() {
            let _ = oscar_location_control::service::Backend::stop(modem, sys::clock());
            let closing = sys::clock();
            while modem.session_open() && sys::clock() - closing < SETTLE_LIMIT_NS {
                modem.pump(sys::clock());
                modem.wait(5_000_000);
            }
        }
        let quiet_from = sys::clock();
        let state = loop {
            let Some(up) = modem.up() else {
                println!("modemd: stopping with no running modem");
                return 0;
            };
            match save(up) {
                Ok(state) => break state,
                Err(why) if sys::clock() - quiet_from < QUIET_LIMIT_NS => {
                    let _ = why;
                    modem.pump(sys::clock());
                    modem.wait(2_000_000);
                }
                Err(why) => {
                    println!("modemd: no handoff: {why}; the modem goes with this run");
                    return 1;
                }
            }
        };
        let Some(up) = modem.take_up() else { return 1 };
        let memory = match state_memory(&state) {
            Ok(m) => m,
            Err(why) => {
                println!("modemd: no handoff: {why}; the modem goes with this run");
                return 1;
            }
        };
        let b = &up.running;
        // Before lease-handles a lease handle can't be transferred (and the kernel keeps the lease for the boot).
        let lease = transferable(b.lease);
        let mut handles = alloc::vec![
            b.session,
            b.smem.memories[0],
            b.smem.memories[1],
            b.smem.memories[2],
            b.watchdog[2],
            up.link.interrupt[2],
            up.link.share.memory,
            up.link.wlan,
            memory,
        ];
        if lease {
            handles.push(b.lease);
        }
        // The interrupts are bound again by the next run; ours go as this process exits.
        match service.stopped(&bytes(state.len() as u64, lease), &handles) {
            Ok(()) => {
                println!(
                    "modemd: running modem handed over ({} bytes of state, lease {})",
                    state.len(),
                    if lease { "with it" } else { "kept by the kernel" }
                );
                0
            }
            Err(e) => {
                println!("modemd: handoff refused {e:?}; the modem goes with this run");
                1
            }
        }
    }

    /// Whether `handle` carries TRANSFER (OBJECT_INFO), as `Service::stopped` requires of every handle.
    fn transferable(handle: Handle) -> bool {
        let mut words = [0u64; 6];
        handle.0 != 0
            && sys::raw(dross_abi::sys::OBJECT_INFO, [handle.0 as u64, words.as_mut_ptr() as u64, 0, 0, 0, 0]).is_ok()
            && words[1] as u32 & dross_abi::rights::TRANSFER != 0
    }

    fn map(memory: Handle, offset: u64, bytes: u64, writable: bool) -> Result<Segment, &'static str> {
        let flags = vm::READ | if writable { vm::WRITE } else { 0 };
        let at = sys::vm_map(memory, 0, bytes, 0, flags).map_err(|_| "SMEM window not mapped")?;
        Ok(Segment { offset: offset as usize, len: bytes as usize, at: at as *mut u8, writable })
    }

    /// Take over the modem `left` describes. `ipc` is this run's IPC grant (its doorbell).
    pub fn resume(left: &Handoff, ipc: Handle) -> Result<Up, &'static str> {
        let (state_len, lease) = parse(&left.bytes, left.handles.len()).ok_or("not this version's handoff")?;
        let h = &left.handles;
        let segments = [
            map(h[1], sf::ipc::HEADER_OFFSET, 4096, false)?,
            map(h[2], sf::ipc::TABLE_OFFSET, 4096, false)?,
            map(h[3], sf::ipc::PAIR_OFFSET, sf::ipc::PAIR_BYTES, true)?,
        ];
        // SAFETY: the three mappings just made of the windows the last run was given.
        let window = unsafe { Mapped::new(&segments) }.map_err(|_| "SMEM window shape")?;
        let part = window::partition(&window, 1).map_err(|_| "SMEM table")?.ok_or("no modem partition")?;
        let size = sys::mem_size(h[8]).map_err(|_| "state size")?;
        if state_len > size {
            return Err("state length");
        }
        let at = sys::vm_map(h[8], 0, size, 0, vm::READ).map_err(|_| "state map")?;
        // SAFETY: mapped read-only just now, `size` bytes, until the unmap below.
        let state = unsafe { core::slice::from_raw_parts(at as *const u8, state_len as usize) }.to_vec();
        let _ = sys::vm_unmap(at, size);
        let _ = sys::close(h[8]);
        let r = &mut Reader::new(&state);
        let e = |_| "state malformed";
        let out = read_item(r).map_err(e)?;
        let remote = r.option(read_item).map_err(e)?;
        let saved = [r.u64().map_err(e)?, r.u64().map_err(e)?, r.u64().map_err(e)?, r.u64().map_err(e)?];
        let (handover, proxy_released) = (r.bool().map_err(e)?, r.bool().map_err(e)?);
        let resume = Resume {
            descriptor: read_item(r).map_err(e)?,
            tx: read_item(r).map_err(e)?,
            rx: r.option(read_item).map_err(e)?,
            head: r.u32().map_err(e)?,
            tail: r.u32().map_err(e)?,
        };
        // SAFETY: what the last run's qualified receiver saved, for this same modem run.
        let receiver = unsafe { Receiver::resume(saved) }.map_err(|_| "SMP2P receiver")?;
        let host = Host::resume(&window, out, INBOUND_ITEM, remote, EPOCH).map_err(|_| "SMP2P item not ours")?;
        // SAFETY: the authenticated run the last run attached to; this resumes it with the indices it published.
        let epoch = unsafe { Epoch::authenticated_glink(EPOCH) }.map_err(|_| "epoch")?;
        let edge = FifoEdge::resume(window.clone(), Bell { ipc, bit: GLINK_BIT }, part, resume, epoch, sys::clock)
            .map_err(|_| "GLINK indices moved")?;
        let share = Share::map(h[0], h[6])?;
        let wlan_size = sys::mem_size(h[7]).map_err(|_| "wlanmdsp size")?;
        let wlan_at = sys::vm_map(h[7], 0, wlan_size, 0, vm::READ).map_err(|_| "wlanmdsp map")?;
        let asset = Verified::verify(WlanSource::new(wlan_at, wlan_size)).map_err(|_| "wlanmdsp")?;
        let files = Files::load(r).map_err(|_| "files state")?;
        let protocol: FirmwareDiscovery<WlanSource, Files> =
            FirmwareDiscovery::load(r, asset, files).map_err(|_| "link state")?;
        let port = r.option(|r| r.u32()).map_err(e)?.map(|number| Port { number });
        let dms = r.option(|r| r.u32()).map_err(e)?.map(|number| Port { number });
        if !r.done() {
            return Err("state has more than this version writes");
        }
        // The endpoint's clients go with the last run: they reconnect to this one (its HELLO) and open their ports
        // again. Only location's ports, which this run serves itself, stay.
        let mut protocol = protocol;
        for number in protocol.client_ports() {
            if ![port, dms].iter().flatten().any(|p| p.number == number) {
                let _ = protocol.close_port(number);
            }
        }
        // The lease: presented, it makes this run its holder (PLATFORM_POWER_ACQUIRE takes the handle in place of
        // the grant). Without lease-handles it never travels and the kernel keeps it.
        let held = if lease {
            match sys::platform_power_acquire(h[9]) {
                Ok(adopted) => adopted,
                Err(e) => {
                    println!("modemd: MSS lease not taken over {e:?}; keeping its handle");
                    h[9]
                }
            }
        } else {
            Handle(0)
        };
        let smem = Smem { window, part, memories: [h[1], h[2], h[3]] };
        let running = Backend::resumed(h[0], held, smem, host, receiver, ipc, h[4], handover, proxy_released)?;
        let notification = sys::notify_create().map_err(|_| "notification")?;
        let binding = boot::bind_retrying(h[5], 481, notification, 1)?;
        let link = Link { edge, protocol, share, interrupt: [notification, binding, h[5]], wlan: h[7] };
        // Anything the modem queued while no run served it is read at once.
        let _ = sys::irq_ack(binding);
        Ok(Up { running, link, port, dms, up_at: sys::clock() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bytes_round_trip_and_need_every_handle() {
        let b = bytes(12345, false);
        assert_eq!(parse(&b, HANDLES.len() - 1), Some((12345, false)));
        assert_eq!(parse(&b, HANDLES.len()), None, "a lease that isn't announced is refused");
        let with = bytes(7, true);
        assert_eq!(parse(&with, HANDLES.len()), Some((7, true)));
        assert_eq!(parse(&with, HANDLES.len() - 1), None, "an announced lease must come");
        let mut other = b.clone();
        other[7] = b'1';
        assert_eq!(parse(&other, HANDLES.len() - 1), None, "the first version's handoff");
    }
}
