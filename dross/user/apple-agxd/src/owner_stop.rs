// SPDX-License-Identifier: GPL-2.0-or-later
//! Private control: a request only closes admission, never proves a stop.
pub(crate) struct OwnerStop {
    epoch: u64,
    requested: bool,
}
impl OwnerStop {
    pub fn new(epoch: u64) -> Option<Self> {
        (epoch != 0).then_some(Self {
            epoch,
            requested: false,
        })
    }
    pub fn request(&mut self, request: &[u8]) -> bool {
        if request.len() != 16
            || &request[..8] != b"AGXSTOP1"
            || u64::from_le_bytes(request[8..].try_into().unwrap()) != self.epoch
        {
            return false;
        }
        self.requested = true;
        true
    }
    pub fn reply(&self, realms_empty: bool) -> [u8; 16] {
        let mut reply = [0; 16];
        reply[..8].copy_from_slice(&self.epoch.to_le_bytes());
        // No available request, packet, realm drain, or process exit is a
        // static firmware/RTKit/UAT hardware stop proof.
        let status: i64 = if self.requested && realms_empty {
            -95
        } else {
            -16
        };
        reply[8..].copy_from_slice(&status.to_le_bytes());
        reply
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_matching_epoch_closes_and_empty_graph_never_succeeds() {
        assert!(OwnerStop::new(0).is_none());
        let mut stop = OwnerStop::new(7).unwrap();
        assert_eq!(
            i64::from_le_bytes(stop.reply(true)[8..].try_into().unwrap()),
            -16
        );
        assert!(!stop.request(&[0; 16]));
        assert!(!stop.request(&[0; 17]));
        let mut req = [0u8; 16];
        req[..8].copy_from_slice(b"AGXSTOP1");
        req[8..].copy_from_slice(&8u64.to_le_bytes());
        assert!(!stop.request(&req));
        assert!(!stop.request(&req[..15]));
        req[8..].copy_from_slice(&7u64.to_le_bytes());
        assert!(stop.request(&req));
        assert!(stop.request(&req));
        assert_eq!(
            i64::from_le_bytes(stop.reply(false)[8..].try_into().unwrap()),
            -16
        );
        assert_eq!(
            i64::from_le_bytes(stop.reply(true)[8..].try_into().unwrap()),
            -95
        );
        let mut later = OwnerStop::new(8).unwrap();
        assert!(!later.request(&req));
    }
}
