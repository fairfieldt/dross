//! Keeps an IPv4 address from DHCP for as long as the service runs, and tells the stack when it changes. The client
//! speaks in frames, as it has to before there's an address, so what's for it is taken out on the way to the stack.
use crate::ethernet::Ethernet;
use alloc::{format, vec::Vec};
use dross_rt::sys;
use oscar_dhcp::{Client, Event, Lease};
use oscar_netstack3_engine::{Engine, Ipv4Settings};

pub struct Manager {
    client: Client,
    /// Replaces what the lease says, for a network whose router isn't the way out.
    gateway: Option<[u8; 4]>,
    /// False: the link keeps its subnet but no router, so traffic for elsewhere leaves by the other link (`%router=0`).
    router: bool,
    applied: Option<Ipv4Settings>,
    link: bool,
    /// Which of the engine's links it keeps an address for.
    index: usize,
}
fn entropy() -> u64 {
    let mut bytes = [0; 8];
    // Keeps transactions apart, and the stack needs the same entropy to start at all.
    sys::random(&mut bytes).expect("DHCP needs entropy");
    u64::from_le_bytes(bytes)
}
impl Manager {
    /// `hostname`: the machine's name, which its DHCP requests carry so the network can name it.
    pub fn new(mac: [u8; 6], gateway: Option<[u8; 4]>, renew_after_seconds: Option<u32>, index: usize, hostname: Option<&str>) -> Self {
        let client = Client::new(mac, renew_after_seconds);
        let client = match hostname {
            Some(name) => client.with_hostname(name),
            None => client,
        };
        Self { client, gateway, router: true, applied: None, link: false, index }
    }
    /// The lease's router, and `gateway`, go unused: the link is for its own subnet only.
    pub fn without_router(mut self) -> Self {
        self.router = false;
        self
    }
    /// The DNS servers the lease names, while there is one.
    pub fn dns(&self) -> [Option<[u8; 4]>; 2] {
        self.client.lease().filter(|_| self.applied.is_some()).map_or([None; 2], |l| l.dns)
    }
    pub fn is_bound(&self) -> bool {
        self.client.is_bound()
    }
    /// True if the stack has no business seeing it.
    pub fn takes(frame: &[u8]) -> bool {
        oscar_dhcp::is_client_frame(frame)
    }
    pub fn deadline(&self) -> u64 {
        self.client.deadline()
    }
    fn apply(&mut self, event: Option<Event>, engine: &mut Engine) {
        match event {
            Some(Event::Bound(lease)) => self.bound(lease, engine),
            Some(Event::Lost) => {
                sys::log(&format!("netd: DHCP lost the address{}", self.on()));
                self.applied = None;
                // Nothing to give up it can refuse: `None` has no parameters to reject.
                let _ = engine.set_ipv4_on(self.index, None);
            }
            None => {}
        }
    }
    fn bound(&mut self, lease: Lease, engine: &mut Engine) {
        let settings = Ipv4Settings {
            address: lease.address,
            prefix: lease.prefix,
            gateway: self.gateway.or(lease.gateway).filter(|_| self.router),
        };
        let a = lease.address;
        let s = lease.server;
        if self.applied == Some(settings) {
            sys::log(&format!(
                "netd: DHCP renewed {}.{}.{}.{} from {}.{}.{}.{} for {} s{}",
                a[0], a[1], a[2], a[3], s[0], s[1], s[2], s[3], lease.seconds, self.on()
            ));
            return;
        }
        if engine.set_ipv4_on(self.index, Some(settings)).is_err() {
            sys::log("netd: DHCP lease has settings the stack refuses");
            return;
        }
        self.applied = Some(settings);
        sys::log(&format!(
            "netd: DHCP bound {}.{}.{}.{}/{} from {}.{}.{}.{} for {} s{}{}",
            a[0], a[1], a[2], a[3], lease.prefix, s[0], s[1], s[2], s[3], lease.seconds, self.on(),
            if self.router { "" } else { ", no router" }
        ));
    }
    /// The first link's messages read as they always have.
    fn on(&self) -> &'static str {
        if self.index == 1 { " on link 2" } else { "" }
    }
    /// A frame for the client. May have one to send back.
    pub fn receive(&mut self, frame: &[u8], engine: &mut Engine) -> Option<Vec<u8>> {
        let (event, reply) = self.client.receive(frame, sys::clock(), entropy());
        self.apply(event, engine);
        reply
    }
    /// Timers and link changes.
    pub fn poll(&mut self, engine: &mut Engine, nic: &mut Ethernet) -> Result<(), dross_rt::Error> {
        let now = sys::clock();
        // This runs on every pass of the service: no system call unless there's something to do.
        if nic.info.link.up != self.link {
            self.link = nic.info.link.up;
            self.client.set_link(self.link, now, entropy());
        }
        while self.client.deadline() <= now {
            let (event, frame) = self.client.poll(now, entropy());
            self.apply(event, engine);
            match frame {
                Some(frame) => nic.send(frame)?,
                None if self.client.deadline() <= now => break,
                None => {}
            }
        }
        Ok(())
    }
}
