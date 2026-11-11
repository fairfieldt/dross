// SPDX-License-Identifier: BSD-3-Clause
//! Import the existing hardware-qualified DWFI bootstrap into the shared
//! profile owner. The live Deck bootstrap/OETH path and US/channel48 policy
//! remain unchanged; this does not claim dynamic scan/radio implementation.
use crate::credentials::{Credentials, Secret};
use oscar_wifi_control::{
    Result,
    profile::{Profile, Secret as SharedSecret},
};

pub struct LegacyBootstrap {
    pub profile: Profile,
    pub country: [u8; 2],
    pub fixed_channel: u8,
}
/// Consumes the legacy owner: after the one explicit shared-owner copy, its
/// original secret allocation is erased by Credentials::drop.
pub fn import_bootstrap(credentials: Credentials) -> Result<LegacyBootstrap> {
    let secret = match credentials.secret() {
        Secret::Passphrase(v) => SharedSecret::Passphrase(v),
        Secret::Pmk(v) => SharedSecret::Pmk(v),
    };
    let profile = Profile::wpa2_personal(credentials.ssid(), credentials.bssid, secret)?;
    Ok(LegacyBootstrap { profile, country: credentials.country, fixed_channel: credentials.channel })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_import_preserves_restricted_deck_policy_and_secret_kind() {
        let mut bytes = alloc::vec![0;20];
        bytes[..4].copy_from_slice(b"DWFI");
        bytes[4] = 1;
        bytes[5] = 1;
        bytes[6..8].copy_from_slice(b"US");
        bytes[8] = 48;
        bytes[9] = 4;
        bytes[10] = 8;
        bytes.extend_from_slice(b"testpassword");
        let imported = import_bootstrap(Credentials::parse_padded(&bytes).unwrap()).unwrap();
        assert_eq!(imported.country, *b"US");
        assert_eq!(imported.fixed_channel, 48);
        assert_eq!(imported.profile.ssid().as_bytes(), b"test");
        assert!(matches!(imported.profile.secret(), Some(SharedSecret::Passphrase(b"password"))));
        bytes[8] = 52;
        assert!(Credentials::parse_padded(&bytes).is_err());
    }
}
