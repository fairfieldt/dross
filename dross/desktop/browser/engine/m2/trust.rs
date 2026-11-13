//! Install only the immutable root store explicitly delegated by the launcher.
use dross_rt::bootstrap::Bootstrap;
use rustls::pki_types::{CertificateDer, pem::PemObject};
use sha2::{Digest, Sha256};
use std::fmt::Write;

#[derive(Debug)]
pub enum TrustError {
    Asset(crate::font_assets::AssetError),
    Missing,
    Digest,
    Pem,
    Certificate(rustls::Error),
}

pub fn register(boot: &mut Bootstrap) -> Result<usize, TrustError> {
    let asset = crate::font_assets::take_named(
        boot,
        "asset/tls-roots",
        "asset-bytes/tls-roots",
        "asset-sha256/tls-roots",
    )
    .map_err(TrustError::Asset)?
    .ok_or(TrustError::Missing)?;
    let mut actual = String::with_capacity(64);
    for byte in Sha256::digest(&asset.bytes).iter() {
        write!(actual, "{byte:02x}").expect("SHA-256 formatting");
    }
    if actual != asset.sha256 {
        return Err(TrustError::Digest);
    }
    let mut input = std::io::Cursor::new(&asset.bytes);
    let mut roots = rustls::RootCertStore::empty();
    let mut count = 0;
    for certificate in CertificateDer::pem_reader_iter(&mut input) {
        roots
            .add(certificate.map_err(|_| TrustError::Pem)?)
            .map_err(TrustError::Certificate)?;
        count += 1;
    }
    // The platform adapter rejects empty stores and repeated installation.
    rustls_platform_verifier::install_root_store(roots).map_err(TrustError::Certificate)?;
    Ok(count)
}
