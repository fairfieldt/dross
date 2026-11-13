// SPDX-License-Identifier: GPL-2.0-or-later
//! Native Directory provider for the exact `power` service. Registration
//! authority is supplied privately by the supervisor and never reaches apps.
use crate::service::{Id, Service};
use dross_rt::{
    Error,
    deadline::Deadline,
    owned::{Channel, Message, OwnedHandle},
    protocol::{directory, schema::*},
};

pub const NAME: &str = "power";
const ACK_WAIT_NS: u64 = 500_000_000;
struct Pending {
    message: Message,
    staged: Option<Id>,
    deadline: u64,
}
pub struct Provider {
    endpoint: Option<Channel>,
    pending: Option<Pending>,
    instance: Option<u64>,
}
impl Provider {
    /// `resumed`: a later run of powerd under init's `service` supervision, on the admin view an earlier run used.
    pub fn register(
        admin: OwnedHandle,
        deadline: Deadline,
        resumed: bool,
    ) -> Result<Self, directory::ClientError> {
        let mut admin = if resumed { directory::Client::resumed(admin) } else { directory::Client::new(admin) };
        let (ours, theirs) = Channel::pair().map_err(directory::ClientError::NotSent)?;
        admin.register(
            NAME,
            PROTOCOL_POWER,
            directory::ENDPOINT_RIGHTS,
            theirs.into_untyped(),
            deadline,
        )?;
        Ok(Self {
            endpoint: Some(ours),
            pending: None,
            instance: None,
        })
    }
    pub fn lost(&self) -> bool {
        self.endpoint.is_none()
    }
    /// No broker acknowledgement is outstanding.
    pub fn idle(&self) -> bool {
        self.pending.is_none()
    }
    /// The broker endpoint signals `wake` bit 1 when readable.
    pub fn bind(&self, wake: dross_rt::Handle) -> Result<(), dross_rt::Error> {
        match &self.endpoint {
            Some(endpoint) => dross_rt::sys::channel_bind(endpoint.as_handle().as_raw(), wake, 1),
            None => Ok(()),
        }
    }
    fn retire(&mut self, service: &mut Service) {
        if let Some(pending) = self.pending.take() {
            if let Some(id) = pending.staged {
                service.remove(id);
            }
        }
        self.endpoint = None;
        // Already admitted client channels remain independent and usable.
    }
    pub fn step(&mut self, service: &mut Service, now: u64) {
        let Some(endpoint) = &self.endpoint else {
            return;
        };
        if let Some(pending) = self.pending.take() {
            if now >= pending.deadline {
                if let Some(id) = pending.staged {
                    service.remove(id);
                }
                self.retire(service);
                return;
            }
            match endpoint.try_send(pending.message) {
                Ok(()) => {
                    if let Some(id) = pending.staged {
                        if service.activate(id).is_err() {
                            self.retire(service);
                        }
                    }
                }
                Err(failure) if failure.error == Error::ShouldWait => {
                    self.pending = Some(Pending {
                        message: failure.message,
                        staged: pending.staged,
                        deadline: pending.deadline,
                    });
                }
                Err(_) => {
                    if let Some(id) = pending.staged {
                        service.remove(id);
                    }
                    self.retire(service);
                }
            }
            return;
        }
        let message = match endpoint.receive(Deadline::IMMEDIATE) {
            Ok(message) => message,
            Err(Error::TimedOut | Error::ShouldWait) => return,
            Err(_) => {
                self.retire(service);
                return;
            }
        };
        let offer = match directory::decode_offer(message) {
            Ok(offer) => offer,
            Err(_) => {
                self.retire(service);
                return;
            }
        };
        let status = if offer.protocol != PROTOCOL_POWER
            || !usable_rights(offer.rights)
            || self.instance.is_some_and(|id| id != offer.instance)
        {
            STATUS_MALFORMED
        } else {
            STATUS_OK
        };
        let mut staged = None;
        let status = if status == STATUS_OK {
            match service.stage_status(offer.endpoint) {
                Ok(id) => {
                    staged = Some(id);
                    self.instance = Some(offer.instance);
                    STATUS_OK
                }
                Err(Error::NoResources | Error::NoMemory) => STATUS_LIMIT,
                Err(_) => STATUS_MALFORMED,
            }
        } else {
            status
        };
        let message = match directory::offer_reply(offer.id, status) {
            Ok(message) => message,
            Err(_) => {
                if let Some(id) = staged {
                    service.remove(id);
                }
                self.retire(service);
                return;
            }
        };
        self.pending = Some(Pending {
            message,
            staged,
            deadline: now.saturating_add(ACK_WAIT_NS),
        });
    }
}
fn usable_rights(rights: u32) -> bool {
    let required = dross_abi::rights::READ
        | dross_abi::rights::WRITE
        | dross_abi::rights::WAIT
        | dross_abi::rights::TRANSFER;
    rights & required == required && rights & !directory::ENDPOINT_RIGHTS == 0
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offered_rights_only_describe_transport_and_must_make_a_working_bounded_client() {
        assert!(usable_rights(directory::ENDPOINT_RIGHTS));
        assert!(!usable_rights(
            directory::ENDPOINT_RIGHTS | dross_abi::rights::EXECUTE
        ));
        assert!(!usable_rights(
            directory::ENDPOINT_RIGHTS & !dross_abi::rights::WRITE
        ));
        assert!(!usable_rights(
            directory::ENDPOINT_RIGHTS & !dross_abi::rights::WAIT
        ));
    }
}
