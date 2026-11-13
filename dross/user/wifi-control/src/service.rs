//! Policy shared by soft-MAC and FullMAC backends. Channel admission supplies
//! Authority; untrusted packet fields never select their own authority.
use crate::{
    Description, Error, MAX_PROFILES, Readiness, Result, ScanPage, ScanRequest, Security, Status,
    capability,
    profile::{Profile, ProfileId},
    wire::{Reply, Request},
};
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Authority {
    ObserveAndScan,
    ManageProfilesAndRadio,
}

/// Every operation requires a real implementation; no successful default stubs.
/// Accepted firmware commands are not authorization: Status.link must remain
/// Authenticating until that backend has actual controlled-port proof.
pub trait Backend {
    fn describe(&self) -> Description;
    fn status(&mut self, now_ns: u64) -> Result<Status>;
    /// At most MAX_SCAN_ENTRIES per snapshot and MAX_SCAN_PAGE per reply. A
    /// nonzero stale generation fails; it never silently starts another scan.
    fn scan(&mut self, request: ScanRequest, now_ns: u64) -> Result<ScanPage>;
    fn join(&mut self, id: ProfileId, profile: &Profile, now_ns: u64) -> Result<Status>;
    fn disconnect(&mut self, now_ns: u64) -> Result<Status>;
    fn set_radio(&mut self, enabled: bool, now_ns: u64) -> Result<Status>;
}

pub struct Controller<B> {
    backend: B,
    profiles: Vec<(ProfileId, Profile)>,
    next_id: u64,
}
impl<B: Backend> Controller<B> {
    pub fn new(backend: B) -> Self {
        Self {
            backend,
            profiles: Vec::new(),
            next_id: 1,
        }
    }
    /// Trusted provisioning path, never exposed as a public WFCT operation.
    /// The surrounding service gives this owner only its private profile grant.
    pub fn provision(&mut self, profile: Profile) -> Result<ProfileId> {
        if self.profiles.len() >= MAX_PROFILES {
            return Err(Error::Limit);
        }
        let id = ProfileId::new(self.next_id).map_err(|_| Error::Limit)?;
        self.next_id = self.next_id.checked_add(1).ok_or(Error::Limit)?;
        self.profiles.push((id, profile));
        Ok(id)
    }
    pub fn forget(&mut self, id: ProfileId, now_ns: u64) -> Result<()> {
        if self.backend.status(now_ns)?.profile == Some(id) {
            return Err(Error::BadState);
        }
        let index = self
            .profiles
            .iter()
            .position(|(v, _)| *v == id)
            .ok_or(Error::BadState)?;
        self.profiles.remove(index); // erases the retired profile's secret
        Ok(())
    }
    pub fn handle(&mut self, authority: Authority, request: Request, now_ns: u64) -> Result<Reply> {
        let describe = self.backend.describe();
        match request {
            Request::Describe => Ok(Reply::Describe(describe)),
            Request::Status => self.backend.status(now_ns).map(Reply::Status),
            Request::Scan(request) => {
                require(describe, capability::SCAN)?;
                self.backend
                    .scan(request.validate()?, now_ns)
                    .map(Reply::Scan)
            }
            Request::Join(id) => {
                manage(authority)?;
                require(describe, capability::JOIN)?;
                let profile = &self
                    .profiles
                    .iter()
                    .find(|(v, _)| *v == id)
                    .ok_or(Error::BadState)?
                    .1;
                let security = match profile.security() {
                    Security::Open => capability::OPEN,
                    Security::Wpa2PersonalCcmp => capability::WPA2_PERSONAL_CCMP,
                    _ => return Err(Error::Unsupported),
                };
                if describe.security & security == 0 {
                    return Err(Error::Unsupported);
                }
                self.backend.join(id, profile, now_ns).map(Reply::Status)
            }
            Request::Disconnect => {
                manage(authority)?;
                require(describe, capability::DISCONNECT)?;
                self.backend.disconnect(now_ns).map(Reply::Status)
            }
            Request::SetRadio(enabled) => {
                manage(authority)?;
                require(describe, capability::SET_RADIO)?;
                self.backend.set_radio(enabled, now_ns).map(Reply::Status)
            }
            Request::SaveNetwork(network) => {
                manage(authority)?;
                let profile = match network.security {
                    Security::Open => Profile::open(&network.ssid, None)?,
                    Security::Wpa2PersonalCcmp => {
                        Profile::wpa2_personal(&network.ssid, None, crate::profile::Secret::Passphrase(network.secret()))?
                    }
                    _ => return Err(Error::Unsupported),
                };
                // Saving again replaces the network of the same name.
                if let Some(old) = self.profiles.iter().find(|(_, p)| p.ssid() == profile.ssid()).map(|(id, _)| *id) {
                    if self.backend.status(now_ns)?.profile != Some(old) {
                        self.profiles.retain(|(id, _)| *id != old);
                    }
                }
                self.provision(profile).map(Reply::Saved)
            }
            Request::ListNetworks => Ok(Reply::Networks(self.saved())),
            Request::ForgetNetwork(id) => {
                manage(authority)?;
                self.forget(id, now_ns).map(|()| Reply::Forgotten)
            }
        }
    }
    /// Saved networks without secrets, in saving order.
    pub fn saved(&self) -> Vec<crate::wire::SavedNetwork> {
        self.profiles
            .iter()
            .map(|(id, p)| crate::wire::SavedNetwork { id: *id, security: p.security(), ssid: p.ssid() })
            .collect()
    }
    /// Every saved profile, for the owner to persist (secrets included).
    pub fn profiles(&self) -> impl Iterator<Item = (ProfileId, &Profile)> {
        self.profiles.iter().map(|(id, p)| (*id, p))
    }
    pub fn backend(&self) -> &B {
        &self.backend
    }
    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }
}
fn manage(authority: Authority) -> Result<()> {
    if authority == Authority::ManageProfilesAndRadio {
        Ok(())
    } else {
        Err(Error::Denied)
    }
}
fn require(actual: Description, bit: u32) -> Result<()> {
    if actual.readiness != Readiness::Ready {
        return Err(Error::Unavailable);
    }
    if actual.operations & bit != 0 {
        Ok(())
    } else {
        Err(Error::Unsupported)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BackendKind, Readiness};
    struct Refusing {
        calls: usize,
        readiness: Readiness,
    }
    impl Backend for Refusing {
        fn describe(&self) -> Description {
            Description {
                backend: BackendKind::AppleBrcmfmac,
                readiness: self.readiness,
                operations: capability::ALL,
                security: capability::OPEN,
            }
        }
        fn status(&mut self, _: u64) -> Result<Status> {
            Err(Error::Unavailable)
        }
        fn scan(&mut self, _: ScanRequest, _: u64) -> Result<ScanPage> {
            self.calls += 1;
            Err(Error::Unavailable)
        }
        fn join(&mut self, _: ProfileId, _: &Profile, _: u64) -> Result<Status> {
            self.calls += 1;
            Err(Error::Unavailable)
        }
        fn disconnect(&mut self, _: u64) -> Result<Status> {
            self.calls += 1;
            Err(Error::Unavailable)
        }
        fn set_radio(&mut self, _: bool, _: u64) -> Result<Status> {
            self.calls += 1;
            Err(Error::Unavailable)
        }
    }
    #[test]
    fn observer_cannot_mutate_or_discover_profile_ids_and_unavailable_backend_stays_unavailable() {
        let mut controller = Controller::new(Refusing {
            calls: 0,
            readiness: Readiness::Ready,
        });
        let id = controller
            .provision(Profile::open(b"test", None).unwrap())
            .unwrap();
        for request in [
            Request::Join(id),
            Request::Disconnect,
            Request::SetRadio(true),
        ] {
            assert_eq!(
                controller.handle(Authority::ObserveAndScan, request, 1),
                Err(Error::Denied)
            );
        }
        assert_eq!(controller.backend().calls, 0);
        assert_eq!(
            controller.handle(
                Authority::ManageProfilesAndRadio,
                Request::Join(ProfileId::new(55).unwrap()),
                1
            ),
            Err(Error::BadState)
        );
        assert_eq!(controller.backend().calls, 0);
        assert_eq!(
            controller.handle(Authority::ManageProfilesAndRadio, Request::Join(id), 1),
            Err(Error::Unavailable)
        );
        assert_eq!(controller.backend().calls, 1);
        assert_eq!(
            controller.handle(
                Authority::ObserveAndScan,
                Request::Scan(ScanRequest {
                    generation: 0,
                    cursor: 0
                }),
                1
            ),
            Err(Error::Unavailable)
        );
    }
    #[test]
    fn unqualified_or_uncertain_backend_never_receives_scan_or_private_profile() {
        for readiness in [Readiness::Unavailable, Readiness::Uncertain] {
            let mut controller = Controller::new(Refusing {
                calls: 0,
                readiness,
            });
            let id = controller
                .provision(Profile::open(b"test", None).unwrap())
                .unwrap();
            assert_eq!(
                controller.handle(Authority::ManageProfilesAndRadio, Request::Join(id), 1),
                Err(Error::Unavailable)
            );
            assert_eq!(
                controller.handle(
                    Authority::ObserveAndScan,
                    Request::Scan(ScanRequest {
                        generation: 0,
                        cursor: 0
                    }),
                    1
                ),
                Err(Error::Unavailable)
            );
            assert_eq!(controller.backend().calls, 0);
        }
        let mut controller = Controller::new(Refusing {
            calls: 0,
            readiness: Readiness::Ready,
        });
        let id = controller
            .provision(
                Profile::wpa2_personal(
                    b"test",
                    None,
                    crate::profile::Secret::Passphrase(b"password"),
                )
                .unwrap(),
            )
            .unwrap();
        assert_eq!(
            controller.handle(Authority::ManageProfilesAndRadio, Request::Join(id), 1),
            Err(Error::Unsupported)
        );
        assert_eq!(controller.backend().calls, 0);
    }
}
