// SPDX-License-Identifier: GPL-2.0-only
//! The modem's QRTR edge, held as an object.
//!
//! `MODEM_ATTACH` opens this and `MODEM_SERVE` steps it: one bounded pass over
//! the same GLINK channel and the same router the Wi-Fi path drives, with none
//! of the Wi-Fi setup. A locator client, a file service and a modem service can
//! hold ports on it at the same time, which is the whole reason it is a separate
//! object and not another field of a Wi-Fi session.
//!
//! What lives here is authority and state, not a borrow. The link holds the
//! process and the epoch it was attached on and re-presents them on every byte
//! of every step, because the facts that made the edge safe to touch at attach
//! time are the same facts that must hold one frame later, and a held `Glink`
//! would say otherwise.
use super::{glink_attach, qcom_watchdog_runtime, with_glink, wlfw};
use crate::process::Process;
use alloc::sync::Arc;
use dross_abi::Error;
use spin::Mutex;
use wcn3990::{
    glink::{self, Endpoint},
    pump::{Edge, Pump, Read},
    router::Router,
};

/// Our node on this link. The same node the Wi-Fi path has always used: the
/// modem's announcements come back addressed to `1:…`, and a router that called
/// itself anything else would not recognise its own traffic.
const LOCAL_NODE: u32 = 1;

/// The byte-level owner of the modem's GLINK channel, reached by authority.
///
/// Every method re-presents the process and the epoch and goes through the same
/// checks `with_glink` makes - the retained session is the one this epoch
/// authenticated, the actual process owns the modem power, the modem's own
/// watchdog is quiet. That is per-call rather than cached on purpose: the pump
/// must not be able to keep writing through a window that has closed, and the
/// alternative - holding the session lock across a step - would put a modem
/// health check behind a queue.
/// A kernel-side refusal, in the language the pump understands.
///
/// `Busy` stays `Busy`: it means the edge is fine and the moment is not - the
/// file service holds a transaction, or another operation owns the window - and
/// the pump's correct answer is to do less and come back. Everything else says
/// the facts that made this edge safe to reach through have stopped holding, and
/// `Uncertain` is the only honest thing to tell a protocol that is mid-run. It
/// is printed, because a link that stops should say which fact went; a run that
/// ends in `Uncertain` with no line beside it is a week of guessing.
fn edge_error(e: Error) -> wcn3990::Error {
    match e {
        Error::Busy => wcn3990::Error::Busy,
        e => {
            crate::println!("qcom-modem: edge {e:?}");
            wcn3990::Error::Uncertain
        }
    }
}

struct EdgeRef {
    process: Arc<Process>,
    epoch: u64,
}

impl Edge for EdgeRef {
    fn write(&mut self, frame: &[u8]) -> wcn3990::Result<()> {
        with_glink(&self.process, self.epoch, |glink| glink.write(frame))
            .map_err(edge_error)
    }
    fn read_notification(&mut self) -> wcn3990::Result<()> {
        with_glink(&self.process, self.epoch, |glink| glink.read_notification())
            .map_err(edge_error)
    }
    fn available(&mut self) -> wcn3990::Result<usize> {
        with_glink(&self.process, self.epoch, |glink| glink.rx_available())
            .map_err(edge_error)
    }
    fn peek(&mut self, offset: usize, bytes: usize) -> wcn3990::Result<alloc::vec::Vec<u8>> {
        with_glink(&self.process, self.epoch, |glink| glink.peek(offset, bytes))
            .map_err(edge_error)
    }
    fn consume(&mut self, bytes: usize) -> wcn3990::Result<()> {
        with_glink(&self.process, self.epoch, |glink| glink.consume(bytes))
            .map_err(edge_error)
    }
    fn kick(&mut self) -> wcn3990::Result<()> {
        with_glink(&self.process, self.epoch, |glink| glink.kick())
            .map_err(edge_error)
    }
}

struct State {
    pump: Pump,
    router: Router,
    /// The GLINK open has been queued. It is queued once, by the first step;
    /// attaching does not touch the edge's protocol, so a link attached and
    /// never stepped has asked for nothing.
    began: bool,
}

/// An attached modem link.
pub(crate) struct Link {
    epoch: u64,
    process: Arc<Process>,
    state: Mutex<State>,
}

/// Attach the QRTR edge to the retained modem session.
///
/// The four receipts `attach` in the session module names - actual process owns
/// modem power, modem watchdog quiet, receiver reports the qualified ready modem
/// of this epoch, a bounded window is open - are checked there, in one place, by
/// the same function the Wi-Fi path goes through. What this adds is nothing but
/// the object: no MSA ranges, no firmware, no handshake.
pub(crate) fn attach(process: &Arc<Process>) -> Result<Arc<Link>, Error> {
    let mut guard = qcom_watchdog_runtime::borrow_modem_service()?;
    let epoch = glink_attach(process, &guard)?;
    // The window is spent attaching, not held: a step borrows its own. Keeping
    // this one open across an object's lifetime would make the modem's health
    // depend on how long a program holds a handle.
    guard.complete_after_healthy_operation()?;
    let pump = Pump::new(Endpoint::new(1).map_err(wlfw::convert)?, glink::wire_size);
    let router = Router::new(LOCAL_NODE).map_err(wlfw::convert)?;
    Ok(Arc::new(Link {
        epoch,
        process: process.clone(),
        state: Mutex::new(State { pump, router, began: false }),
    }))
}

/// One bounded pass over the link: read what arrived, answer what must be
/// answered, and stop. Never waits, and reaching the bound is a normal
/// completion that says what was done, so the caller repeats it.
///
/// The bound is the smaller of what the caller asked for and the window the
/// runtime granted. Both are checked before every frame, not once at entry: the
/// runtime's window is the one the modem's watchdog is timed against, and a step
/// that ran past it would be a stall with a return value.
pub(crate) fn serve(link: &Arc<Link>, bound_ns: u64) -> Result<u64, Error> {
    if bound_ns == 0 {
        return Err(Error::InvalidArgs);
    }
    let mut guard = qcom_watchdog_runtime::borrow_modem_service()?;
    let until = crate::time::now_ns().saturating_add(bound_ns).min(guard.deadline());
    let mut edge = EdgeRef {
        process: link.process.clone(),
        epoch: link.epoch,
    };
    let mut completed = 0u64;
    let mut state = link.state.lock();
    if !state.began {
        state.pump.begin().map_err(wlfw::convert)?;
        state.began = true;
    }
    loop {
        if crate::time::now_ns() >= until {
            break;
        }
        // Outbound first, as the Wi-Fi path does: the peer's flow control is
        // answered before more is asked of it.
        state.pump.transmit().map_err(wlfw::convert)?;
        completed = completed.saturating_add(
            state
                .pump
                .flush(&mut edge)
                .map_err(wlfw::convert)?
                .len() as u64,
        );
        match state.pump.read(&mut edge).map_err(wlfw::convert)? {
            // Nothing was waiting, and a partial frame is not a completion: both
            // end the step, and the caller's next call sees the rest.
            Read::Idle | Read::Partial => break,
            Read::Opened => {
                for hello in state.router.begin().map_err(wlfw::convert)? {
                    state.pump.send(hello).map_err(wlfw::convert)?;
                }
            }
            Read::Packet(packet) => {
                let routed = state.router.route(&packet).map_err(wlfw::convert)?;
                // The router answers confirm_rx for what it drops as well as
                // what it delivers, because it is the one holding the queue.
                for out in routed.transmit {
                    state.pump.send(out).map_err(wlfw::convert)?;
                }
                completed = completed.saturating_add(1);
            }
            Read::Consumed => {}
        }
    }
    guard.complete_after_healthy_operation()?;
    Ok(completed)
}
