//! What every Wi-Fi owner shares beside the radio: the saved networks on the device and the choice of the next
//! network to join. The networks live in fsd's private `wifi` store (`%wifi-root`, hidden from every other files
//! service), which the owner reaches through its broker view with the rule `wifi:files`. Hallow keeps it on its
//! system disk, the phones and other machines on their data disk; the file is the same (`store.rs`).
//!
//! Only the owner reads or writes the store, and only `SaveNetwork`/`ForgetNetwork` change it: no image carries a
//! network, and no reply carries a passphrase.
use crate::{
    profile::{Profile, ProfileId, Secret},
    service::{Backend, Controller},
    store,
};
use alloc::{format, string::String, vec::Vec};
use dross_rt::{
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    protocol::{
        directory,
        filesystem::{Directory, open_flags},
        schema::PROTOCOL_FILES,
    },
};

/// The broker service fsd registers for the private store.
pub const STORE_SERVICE: &str = "wifi";
const PENDING: &str = "networks.pending";

/// The saved networks, read and written through the owner's broker view.
pub struct Store {
    broker: Option<directory::Client>,
}
impl Store {
    /// `resumed`: a later run of a restarted owner on the same view, whose request IDs continue.
    pub fn new(view: Option<OwnedHandle>, resumed: bool) -> Self {
        Self { broker: view.map(if resumed { directory::Client::resumed } else { directory::Client::new }) }
    }
    /// The broker view, for the owner's other services on it (powerd, on hallow).
    pub fn broker(&mut self) -> Option<&mut directory::Client> {
        self.broker.as_mut()
    }
    fn directory(&mut self) -> Result<Directory, String> {
        let broker = self.broker.as_mut().ok_or("no store")?;
        let deadline = Deadline::from_now(Duration::from_secs(10));
        let c = broker
            .connect(STORE_SERVICE, PROTOCOL_FILES, directory::ENDPOINT_RIGHTS, deadline)
            .map_err(|e| format!("broker {e:?}"))?;
        Directory::new(c.endpoint).map_err(|e| format!("directory {e:?}"))
    }
    /// The saved networks. An error if the store can't be reached or has no file yet.
    pub fn load(&mut self) -> Result<Vec<store::Network>, String> {
        let deadline = Deadline::from_now(Duration::from_secs(10));
        let mut d = self.directory()?;
        let mut f = d.open(store::FILE, open_flags::READ, deadline).map_err(|e| format!("open {e:?}"))?;
        let mut bytes = f.read_to_end(store::MAX_BYTES, deadline).map_err(|e| format!("read {e:?}"))?;
        let networks = store::decode(&bytes).map_err(|e| format!("decode {e:?}"));
        bytes.fill(0);
        networks
    }
    /// Writes every saved profile with a passphrase or none (a PMK is never written): a new file, synced, then
    /// renamed over the old one, so a reset leaves one or the other.
    pub fn save<B: Backend>(&mut self, controller: &Controller<B>) -> Result<(), String> {
        let networks: Vec<store::Network> = controller.profiles().filter_map(|(_, p)| network(p)).collect();
        let mut bytes = store::encode(&networks).map_err(|e| format!("encode {e:?}"))?;
        let deadline = Deadline::from_now(Duration::from_secs(10));
        let result = self.directory().and_then(|mut d| {
            let _ = d.remove(PENDING, deadline);
            let mut f = d
                .open(PENDING, open_flags::WRITE | open_flags::CREATE | open_flags::EXCLUSIVE, deadline)
                .map_err(|e| format!("create {e:?}"))?;
            let _ = f.set_permissions(0o600, deadline);
            f.write_all(0, &bytes, deadline).map_err(|e| format!("write {e:?}"))?;
            f.sync(deadline).map_err(|e| format!("sync {e:?}"))?;
            drop(f);
            d.rename(PENDING, store::FILE, deadline).map_err(|e| format!("rename {e:?}"))?;
            d.sync(deadline).map_err(|e| format!("sync {e:?}"))
        });
        bytes.fill(0);
        result
    }
}

fn network(p: &Profile) -> Option<store::Network> {
    let ssid = p.ssid().as_bytes().to_vec();
    match p.secret() {
        None => Some(store::Network { kind: store::Kind::Open, ssid, secret: Vec::new() }),
        Some(Secret::Passphrase(s)) => Some(store::Network { kind: store::Kind::Wpa2, ssid, secret: s.to_vec() }),
        Some(Secret::Pmk(_)) => None,
    }
}

/// Loads saved networks into the controller (a backend that can't use one, WPA3 here, skips it).
pub fn provision<B: Backend>(controller: &mut Controller<B>, networks: &[store::Network]) {
    for n in networks {
        let profile = match n.kind {
            store::Kind::Open => Profile::open(&n.ssid, None),
            store::Kind::Wpa2 => Profile::wpa2_personal(&n.ssid, None, Secret::Passphrase(&n.secret)),
            store::Kind::Wpa3 => continue,
        };
        if let Ok(profile) = profile {
            let _ = controller.provision(profile);
        }
    }
}

/// The saved networks heard in a scan, strongest first: what automatic joining tries, in order. `signal` gives the
/// strongest signal heard for an SSID, or None.
pub fn candidates<B: Backend>(controller: &Controller<B>, signal: impl Fn(&[u8]) -> Option<i16>) -> Vec<ProfileId> {
    let mut heard: Vec<(i16, ProfileId)> =
        controller.profiles().filter_map(|(id, p)| signal(p.ssid().as_bytes()).map(|s| (s, id))).collect();
    heard.sort_by(|a, b| b.0.cmp(&a.0));
    heard.into_iter().map(|(_, id)| id).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    #[test]
    fn candidates_are_heard_saved_networks_strongest_first() {
        let mut c = Controller::new(Fake::default());
        let home = c.provision(Profile::open(b"home", None).unwrap()).unwrap();
        let away = c.provision(Profile::open(b"away", None).unwrap()).unwrap();
        let _unheard = c.provision(Profile::open(b"cafe", None).unwrap()).unwrap();
        let heard = |ssid: &[u8]| match ssid {
            b"home" => Some(-70),
            b"away" => Some(-40),
            _ => None,
        };
        assert_eq!(candidates(&c, heard), alloc::vec![away, home]);
    }

    #[test]
    fn provisioning_keeps_open_and_wpa2_and_skips_what_the_backend_cannot_join() {
        let mut c = Controller::new(Fake::default());
        let networks = [
            store::Network { kind: store::Kind::Wpa2, ssid: b"home".to_vec(), secret: b"correct horse".to_vec() },
            store::Network { kind: store::Kind::Open, ssid: b"cafe".to_vec(), secret: Vec::new() },
            store::Network { kind: store::Kind::Wpa3, ssid: b"new".to_vec(), secret: b"sae secret".to_vec() },
            // Too short for WPA2: refused by the profile, not stored half-way.
            store::Network { kind: store::Kind::Wpa2, ssid: b"bad".to_vec(), secret: b"short".to_vec() },
        ];
        provision(&mut c, &networks);
        let saved: Vec<Vec<u8>> = c.saved().iter().map(|n| n.ssid.as_bytes().to_vec()).collect();
        assert_eq!(saved, [b"home".to_vec(), b"cafe".to_vec()]);
        let written: Vec<store::Network> = c.profiles().filter_map(|(_, p)| network(p)).collect();
        let back = store::decode(&store::encode(&written).unwrap()).unwrap();
        assert_eq!(back[0].secret, b"correct horse");
        assert_eq!(back[1].kind, store::Kind::Open);
    }
}
