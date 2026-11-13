//! One QMI LOC session on a QRTR port of the modem session (MODEM_SERVE and
//! QRTR_OPEN/SEND/RECV), with qcom-loc's client. The owner serves the modem in
//! its own loop; this only moves datagrams and keeps the counts. Each session
//! also reads the modem's operating mode once (crate::opmode), on the DMS port.
use crate::{
    opmode,
    stats::Stats,
    utc::{self, BootUtc},
};
use alloc::vec::Vec;
use dross_rt::{Error, Handle, abi::vm, println, sys};
use oscar_location_control::Status;
use qcom_loc::{
    ids,
    messages::Event,
    session::{Client, Config, Output, Report, Step},
};
use wcn3990::qrtr::{Address, Packet, Server};

const PAGE: u64 = 4096;
/// Stand-in for the service's address: the kernel router binds the port to the
/// real one and delivers only what that service sends.
const SERVER: Address = Address { node: 0, port: 1 };

/// A port to the location service, kept for the life of the modem session.
pub struct Port {
    session: Handle,
    number: u32,
    tx: Handle,
    tx_at: *mut u8,
    rx: Handle,
    rx_at: *const u8,
}

fn page() -> Result<(Handle, u64), Error> {
    let memory = sys::mem_create(PAGE, 0)?;
    let at = sys::vm_map(memory, 0, PAGE, 0, vm::READ | vm::WRITE)?;
    Ok((memory, at))
}

impl Port {
    /// NotFound until the modem has announced the location service.
    pub fn open(session: Handle) -> Result<Self, Error> {
        let port = Self::service(session, ids::SERVICE)?;
        println!("modemd: location port {}", port.number);
        Ok(port)
    }
    /// The DMS port, used only for the operating-mode read.
    pub fn dms(session: Handle) -> Result<Self, Error> {
        Self::service(session, opmode::SERVICE)
    }
    fn service(session: Handle, service: u32) -> Result<Self, Error> {
        let number = sys::qrtr_open(session, service)?;
        let (tx, tx_at) = page()?;
        let (rx, rx_at) = page()?;
        Ok(Self { session, number, tx, tx_at: tx_at as *mut u8, rx, rx_at: rx_at as *const u8 })
    }
    fn send(&self, body: &[u8]) -> Result<(), Error> {
        if body.len() > PAGE as usize {
            return Err(Error::InvalidArgs);
        }
        // SAFETY: tx_at maps PAGE bytes of this process's own Memory.
        unsafe { core::ptr::copy_nonoverlapping(body.as_ptr(), self.tx_at, body.len()) };
        sys::qrtr_send(self.session, self.number, self.tx, body.len()).map(|_| ())
    }
    fn receive(&self) -> Result<Option<Vec<u8>>, Error> {
        let n = sys::qrtr_recv(self.session, self.number, self.rx)?;
        if n == 0 {
            return Ok(None);
        }
        // SAFETY: rx_at maps PAGE bytes of this process's own Memory.
        Ok(Some(unsafe { core::slice::from_raw_parts(self.rx_at, n.min(PAGE as usize)) }.to_vec()))
    }
}

fn ms(ns: u64) -> u64 {
    ns / 1_000_000
}

/// The session's one operating-mode read, until it is answered or its second is up.
struct ModeRead {
    transaction: u16,
    until: u64,
}

pub struct Loc {
    client: Client,
    stats: Stats,
    started: u64,
    failed: bool,
    mode: Option<ModeRead>,
    /// The boot's UTC, if the loader gave one, and whether it is still to be injected.
    utc: Option<BootUtc>,
    inject_due: bool,
}

impl Loc {
    /// Begin a session: the operating-mode request on `dms` (numbered
    /// `transaction`; its answer is taken by `step` and never holds the session
    /// up), then revision, engine lock, NMEA types, events, start. Once it runs,
    /// `step` injects `utc`.
    pub fn begin(
        port: &Port,
        dms: Option<&Port>,
        transaction: u16,
        utc: Option<BootUtc>,
        now: u64,
    ) -> Result<Self, Error> {
        let server = Server { service: ids::SERVICE, instance: u32::from(ids::VERSION), address: SERVER };
        let client =
            Client::new(Address { node: 1, port: port.number }, server, Config::default()).map_err(|_| Error::InvalidArgs)?;
        let mode = match dms.map(|dms| dms.send(&opmode::request(transaction))) {
            Some(Ok(())) => Some(ModeRead { transaction, until: now + opmode::LIMIT_NS }),
            Some(Err(e)) => {
                println!("modemd: operating mode not asked: {e:?}");
                None
            }
            None => None,
        };
        let mut loc =
            Self { client, stats: Stats::default(), started: now, failed: false, mode, utc, inject_due: utc.is_some() };
        let out = loc.client.begin(ms(now)).map_err(|_| Error::InvalidArgs)?;
        loc.handle(port, out, now)?;
        Ok(loc)
    }

    /// Prints the operating-mode answer once it comes, or that it did not come
    /// within a second. An earlier session's late answer has another transaction
    /// and is dropped.
    fn read_mode(&mut self, dms: &Port, now: u64) {
        let Some(read) = &self.mode else { return };
        let t = ms(now.saturating_sub(self.started));
        loop {
            match dms.receive() {
                Ok(Some(body)) => {
                    if let Some(reading) = opmode::parse(&body, read.transaction) {
                        println!("modemd: operating mode {reading} t={t}ms");
                        self.mode = None;
                        return;
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    println!("modemd: operating mode not read: {e:?}");
                    self.mode = None;
                    return;
                }
            }
        }
        if now >= read.until {
            println!("modemd: operating mode not answered in 1 s");
            self.mode = None;
        }
    }

    fn handle(&mut self, port: &Port, out: Output<'_>, now: u64) -> Result<(), Error> {
        for packet in &out.transmit {
            // DEL_CLIENT and other control records: the port carries datagrams only.
            if let Ok(p) = Packet::parse(packet)
                && p.kind == 1
            {
                port.send(p.body)?;
            }
        }
        let t = ms(now.saturating_sub(self.started));
        for report in out.reports {
            match report {
                Report::Entered(step) => println!("modemd: location {step:?} t={t}ms"),
                Report::Failed { step, cause } => {
                    println!("modemd: location FAIL {step:?} {cause:?} t={t}ms");
                    self.failed = true;
                }
                Report::Restarted => {
                    println!("modemd: location service restarted t={t}ms");
                    self.failed = true;
                }
                Report::Injected { id: ids::msg::INJECT_UTC_TIME, result } => match result {
                    Ok(()) => println!("modemd: time injected t={t}ms"),
                    Err(cause) => println!("modemd: time refused {cause:?} t={t}ms"),
                },
                Report::Event(d) => match d.event {
                    Event::Nmea(text) => self.stats.nmea(text, t),
                    Event::Position(p) => {
                        let first = self.stats.first_fix_ms().is_none();
                        self.stats.position(p.status, p.latitude.is_some(), t);
                        if first && self.stats.first_fix_ms().is_some() {
                            // Times only: the coordinates are never read here.
                            match (self.utc, p.utc_ms) {
                                (Some(utc), Some(fix)) => println!(
                                    "modemd: first fix t={t}ms; boot UTC {} ms behind the fix's",
                                    utc.behind_ms(fix, now)
                                ),
                                _ => println!("modemd: first fix t={t}ms; no boot UTC"),
                            }
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        Ok(())
    }

    /// Take what arrived on the port and let requests time out. The caller has
    /// just served the modem.
    pub fn step(&mut self, port: &Port, dms: Option<&Port>, now: u64) -> Result<(), Error> {
        if let Some(dms) = dms {
            self.read_mode(dms, now);
        }
        let local = Address { node: 1, port: port.number };
        while let Some(body) = port.receive()? {
            let packet = Packet { kind: 1, source: SERVER, destination: local, confirm_rx: false, body: &body }
                .encode()
                .map_err(|_| Error::InvalidArgs)?;
            match self.client.receive(&packet, ms(now)) {
                Ok(out) => self.handle(port, out, now)?,
                Err(e) => println!("modemd: location datagram refused {e:?}"),
            }
        }
        let out = self.client.tick(ms(now)).map_err(|_| Error::InvalidArgs)?;
        self.handle(port, out, now)?;
        // The time goes in once the session runs (the client takes assistance only then), once per session.
        if let Some(utc) = self.utc
            && self.inject_due
            && self.client.step() == Step::Running
            && !self.client.busy()
        {
            self.inject_due = false;
            match self.client.inject_time(utc.at(now), utc::UNCERTAINTY_MS, ms(now)) {
                Ok(out) => self.handle(port, out, now)?,
                Err(e) => println!("modemd: time not injected {e:?}"),
            }
        }
        Ok(())
    }

    /// Ask the modem to stop the session. It closes on a later `step`.
    pub fn stop(&mut self, port: &Port, now: u64) -> Result<(), Error> {
        match self.client.stop(ms(now)) {
            Ok(out) => self.handle(port, out, now),
            Err(_) => Ok(()),
        }
    }

    pub fn done(&self) -> bool {
        matches!(self.client.step(), Step::Closed | Step::Failed | Step::Restarted)
    }

    pub fn status(&self, now: u64) -> Status {
        self.stats.status(ms(now.saturating_sub(self.started)), self.failed)
    }
}
