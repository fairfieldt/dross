//! One QMI LOC session on a port of the modem link's router, with qcom-loc's client. The owner serves the link
//! in its own loop; this only moves datagrams and keeps the counts. Each session also reads the modem's
//! operating mode once (crate::opmode), on the DMS port.
use crate::{opmode, stats::Stats};
use alloc::vec::Vec;
use dross_rt::{Error, println};
use oscar_location_control::Status;
use qcom_ipc::client::Ports;
use qcom_loc::{
    ids,
    messages::Event,
    session::{Client, Config, Output, Report, Step},
};
use wcn3990::qrtr::{Address, Packet, Server};

/// Stand-in for the service's address: the router binds the port to the real one and delivers only what that
/// service sends.
const SERVER: Address = Address { node: 0, port: 1 };

fn wire(e: qcom_ipc::Error) -> Error {
    match e {
        qcom_ipc::Error::Missing => Error::NotFound,
        qcom_ipc::Error::Busy => Error::Busy,
        _ => Error::InvalidArgs,
    }
}

/// A port to the location service (or DMS), kept for the life of the modem run.
#[derive(Clone, Copy)]
pub struct Port {
    pub number: u32,
}

impl Port {
    /// NotFound until the modem has announced the location service.
    pub fn open(ports: &mut impl Ports) -> Result<Self, Error> {
        let port = Self::service(ports, ids::SERVICE)?;
        println!("modemd: location port {}", port.number);
        Ok(port)
    }
    /// The DMS port, used only for the operating-mode read.
    pub fn dms(ports: &mut impl Ports) -> Result<Self, Error> {
        Self::service(ports, opmode::SERVICE)
    }
    fn service(ports: &mut impl Ports, service: u32) -> Result<Self, Error> {
        Ok(Self { number: ports.open(service).map_err(wire)? })
    }
    fn send(&self, ports: &mut impl Ports, body: &[u8]) -> Result<(), Error> {
        ports.send(self.number, body).map_err(wire)
    }
    fn receive(&self, ports: &mut impl Ports) -> Result<Option<Vec<u8>>, Error> {
        ports.receive(self.number).map_err(wire)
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
}

impl Loc {
    /// Begin a session: the operating-mode request on `dms` (numbered
    /// `transaction`; its answer is taken by `step` and never holds the session
    /// up), then revision, engine lock, NMEA types, events, start.
    pub fn begin(ports: &mut impl Ports, port: &Port, dms: Option<&Port>, transaction: u16, now: u64) -> Result<Self, Error> {
        let server = Server { service: ids::SERVICE, instance: u32::from(ids::VERSION), address: SERVER };
        let client =
            Client::new(Address { node: 1, port: port.number }, server, Config::default()).map_err(|_| Error::InvalidArgs)?;
        let mode = match dms.map(|dms| dms.send(ports, &opmode::request(transaction))) {
            Some(Ok(())) => Some(ModeRead { transaction, until: now + opmode::LIMIT_NS }),
            Some(Err(e)) => {
                println!("modemd: operating mode not asked: {e:?}");
                None
            }
            None => None,
        };
        let mut loc = Self { client, stats: Stats::default(), started: now, failed: false, mode };
        let out = loc.client.begin(ms(now)).map_err(|_| Error::InvalidArgs)?;
        loc.handle(ports, port, out, now)?;
        Ok(loc)
    }

    /// Prints the operating-mode answer once it comes, or that it did not come
    /// within a second. An earlier session's late answer has another transaction
    /// and is dropped.
    fn read_mode(&mut self, ports: &mut impl Ports, dms: &Port, now: u64) {
        let Some(read) = &self.mode else { return };
        let t = ms(now.saturating_sub(self.started));
        loop {
            match dms.receive(ports) {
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

    fn handle(&mut self, ports: &mut impl Ports, port: &Port, out: Output<'_>, now: u64) -> Result<(), Error> {
        for packet in &out.transmit {
            // DEL_CLIENT and other control records: the port carries datagrams only.
            if let Ok(p) = Packet::parse(packet)
                && p.kind == 1
            {
                port.send(ports, p.body)?;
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
                Report::Event(d) => match d.event {
                    Event::Nmea(text) => self.stats.nmea(text, t),
                    Event::Position(p) => self.stats.position(p.status, p.latitude.is_some(), t),
                    _ => {}
                },
                _ => {}
            }
        }
        Ok(())
    }

    /// Take what arrived on the port and let requests time out. The caller has
    /// just served the modem.
    pub fn step(&mut self, ports: &mut impl Ports, port: &Port, dms: Option<&Port>, now: u64) -> Result<(), Error> {
        if let Some(dms) = dms {
            self.read_mode(ports, dms, now);
        }
        let local = Address { node: 1, port: port.number };
        while let Some(body) = port.receive(ports)? {
            let packet = Packet { kind: 1, source: SERVER, destination: local, confirm_rx: false, body: &body }
                .encode()
                .map_err(|_| Error::InvalidArgs)?;
            match self.client.receive(&packet, ms(now)) {
                Ok(out) => self.handle(ports, port, out, now)?,
                Err(e) => println!("modemd: location datagram refused {e:?}"),
            }
        }
        let out = self.client.tick(ms(now)).map_err(|_| Error::InvalidArgs)?;
        self.handle(ports, port, out, now)
    }

    /// Ask the modem to stop the session. It closes on a later `step`.
    pub fn stop(&mut self, ports: &mut impl Ports, port: &Port, now: u64) -> Result<(), Error> {
        match self.client.stop(ms(now)) {
            Ok(out) => self.handle(ports, port, out, now),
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
