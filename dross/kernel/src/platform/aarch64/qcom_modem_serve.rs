// SPDX-License-Identifier: GPL-2.0-only
//! MODEM_SERVE and QRTR_OPEN/SEND/RECV (abi 132-135) on the session WLFW
//! discovery returned. Child of qcom_wlfw.
//!
//! The session already owns the modem's IPCRTR channel and serves the modem's
//! RMTFS, RFSA, TFTP and locator requests; the modem needs those answered for as
//! long as it runs. So a GPS client does not get a link of its own: it holds
//! ports on the session's router, and a serve step is the discovery loop's body
//! (live check, refresh, one poll after another) under its own watchdog window.
use super::super::wait_before_poll;
use super::{RETAINED, Scoped, Session, at, convert, live, mss_error, qcom_watchdog_runtime, rfsa};
use crate::{memory::Memory, process::Process};
use alloc::{sync::Arc, vec};
use dross_abi::Error;
use wcn3990 as wlan;

/// The longest step a caller may ask for. A step holds the session for its
/// whole length, and the modem's file requests are answered only inside steps.
const STEP_MAX_NS: u64 = 50_000_000;
/// Kept between the last poll a step starts and the end of its watchdog window,
/// so a file request begun at the end of a step still has room to finish.
const STEP_TAIL_NS: u64 = 300_000_000;
/// Spacing between polls inside a step, as the discovery loop spaces them.
const POLL_SPACING_US: u64 = 200;

/// One bounded serve step. Returns the datagrams it delivered to held ports.
pub(crate) fn serve(session: &Arc<Session>, process: &Arc<Process>, bound_ns: u64) -> Result<u64, Error> {
    if bound_ns == 0 {
        return Err(Error::InvalidArgs);
    }
    session.verify(process)?;
    let mut guard = qcom_watchdog_runtime::borrow_modem_service()?;
    // Polls stop at `until`; a poll already running may use the window up to
    // `edge_end`, which is what its file operations are bounded by.
    let edge_end = guard.deadline().saturating_sub(STEP_TAIL_NS);
    let until = crate::time::now_ns().saturating_add(bound_ns.min(STEP_MAX_NS)).min(edge_end);
    // A failure leaves the guard uncompleted, which faults the boot watchdog:
    // the session's state is unknown and the boot ends under the watchdog.
    let delivered = step(session, process, &guard, until, edge_end)?;
    guard.complete_after_healthy_operation()?;
    Ok(delivered)
}

fn step(
    session: &Arc<Session>,
    process: &Arc<Process>,
    guard: &qcom_watchdog_runtime::FiniteGuard,
    until: u64,
    edge_end: u64,
) -> Result<u64, Error> {
    let mut runtime = session.runtime.lock();
    if rfsa::transaction_busy() {
        return Err(Error::Busy);
    }
    let mut retained = RETAINED.lock();
    if rfsa::transaction_busy() {
        return Err(Error::Busy);
    }
    let mss = retained.as_mut().ok_or(Error::AccessDenied)?;
    if mss.epoch != session.epoch {
        return Err(Error::AccessDenied);
    }
    let backend = mss.startup.running_backend().map_err(mss_error)?;
    let before = runtime.protocol.firmware_observed().client_received;
    loop {
        let now = crate::time::now_ns();
        if now >= until {
            break;
        }
        at("serve: window", guard.verify_deadline(now, edge_end))?;
        at("serve: modem live", live(&mut backend.owned, process))?;
        {
            let inner = &mut *backend.owned;
            let glink = at("serve: edge held", inner.glink.as_mut().ok_or(Error::Busy))?;
            at("serve: refresh rx", glink.refresh_rx(&inner.smem).map_err(convert))?;
        }
        runtime.doorbell.rearm();
        let inner = &mut **runtime;
        let mut edge = Scoped {
            owned: &mut backend.owned,
            guard,
            deadline: edge_end,
            process,
            rfsa: &inner.rfsa,
            file_deadline: None,
            timing: Default::default(),
            checked: Default::default(),
        };
        let polled = inner.protocol.poll(&mut edge);
        drop(edge);
        if let Err(e) = polled {
            let f = inner.protocol.firmware_observed();
            crate::println!("qcom-modem: FAIL serve stage={:?} raw={:?}", f.failure_stage, f.raw);
            return Err(convert(e));
        }
        if crate::time::now_ns() / 1000 + POLL_SPACING_US >= until / 1000 {
            break;
        }
        at(
            "serve: poll wait",
            wait_before_poll(crate::time::now_ns() / 1000 + POLL_SPACING_US, until, crate::time::now_ns)
                .map_err(mss_error),
        )?;
    }
    let after = runtime.protocol.firmware_observed().client_received;
    Ok(u64::from(after.saturating_sub(before)))
}

fn wire(e: wlan::Error) -> Error {
    match e {
        wlan::Error::Missing => Error::NotFound,
        wlan::Error::Busy => Error::Busy,
        wlan::Error::Length => Error::InvalidArgs,
        wlan::Error::Correlation => Error::BadHandle,
        e => convert(e),
    }
}

/// QRTR_OPEN: a port on the session's router, bound to an announced service.
pub(crate) fn open(session: &Arc<Session>, process: &Arc<Process>, service: u64) -> Result<u64, Error> {
    let service = u32::try_from(service).map_err(|_| Error::InvalidArgs)?;
    session.verify(process)?;
    let mut runtime = session.runtime.lock();
    let port = runtime.protocol.open_port(service).map_err(wire)?;
    crate::println!("qcom-modem: port {port} -> service {service}");
    Ok(u64::from(port))
}

/// QRTR_SEND: copy one datagram out of the caller's Memory and queue it.
pub(crate) fn send(
    session: &Arc<Session>,
    process: &Arc<Process>,
    port: u64,
    request: &Memory,
    length: u64,
) -> Result<u64, Error> {
    let port = u32::try_from(port).map_err(|_| Error::InvalidArgs)?;
    if length == 0 || length > wlan::router::DATAGRAM_MAX as u64 || length > request.size() {
        return Err(Error::InvalidArgs);
    }
    let mut body = vec![0u8; length as usize];
    request.read(0, &mut body)?;
    session.verify(process)?;
    let mut runtime = session.runtime.lock();
    runtime.protocol.send_port(port, &body).map_err(wire)?;
    Ok(length)
}

/// QRTR_RECV: the oldest datagram for a held port, at offset 0 of the caller's Memory.
pub(crate) fn receive(session: &Arc<Session>, process: &Arc<Process>, port: u64, out: &Memory) -> Result<u64, Error> {
    let port = u32::try_from(port).map_err(|_| Error::InvalidArgs)?;
    if out.size() < wlan::router::DATAGRAM_MAX as u64 {
        return Err(Error::BufferTooSmall);
    }
    session.verify(process)?;
    let body = {
        let mut runtime = session.runtime.lock();
        runtime.protocol.receive_port(port).map_err(wire)?
    };
    let Some(body) = body else {
        return Ok(0);
    };
    out.write(0, &body)?;
    Ok(body.len() as u64)
}
