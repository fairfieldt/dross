//! System fonts explicitly delegated to the native embedder as owned bytes.
//! No filesystem namespace or Fontconfig discovery is consulted. The catalog is
//! sealed when the font service first enumerates it; downloaded web fonts keep
//! using the ordinary FontData pipeline and do not mutate this system catalog.
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

use style::Atom;

use crate::{FontData, LocalFontIdentifier};

#[derive(Clone)]
pub struct NativeFontRecord {
    pub family: String,
    pub identifier: LocalFontIdentifier,
}

#[path = "native_catalog.rs"]
mod catalog_metadata;
pub use catalog_metadata::RegistrationError;

#[derive(Default)]
struct Catalog {
    assets: BTreeMap<String, FontData>,
    records: Vec<NativeFontRecord>,
}

#[derive(Default)]
struct PendingCatalog {
    assets: BTreeMap<String, Vec<u8>>,
    records: Vec<NativeFontRecord>,
}

struct Pending {
    catalog: Option<PendingCatalog>,
    sealed: bool,
}

static PENDING: Mutex<Pending> = Mutex::new(Pending {
    catalog: None,
    sealed: false,
});
static CATALOG: OnceLock<Catalog> = OnceLock::new();

/// Register one immutable snapshot, checking its packaging identity before
/// parsing it. Call before creating Servo. TTF/OTF collections retain every
/// face index; family aliases come from the actual font name table.
pub fn register_font(bytes: Vec<u8>, expected_sha256: &str) -> Result<String, RegistrationError> {
    let metadata = catalog_metadata::inspect(&bytes, expected_sha256)?;
    let identity = metadata.sha256;
    let asset = Atom::from(identity.as_str());
    let records = metadata.faces.into_iter().map(|face| NativeFontRecord {
        family: face.family,
        identifier: LocalFontIdentifier {
            asset: asset.clone(),
            face_index: face.index,
            named_instance_index: 0,
        },
    });
    let mut pending = PENDING.lock().unwrap();
    if pending.sealed {
        return Err(RegistrationError::Sealed);
    }
    let catalog = pending.catalog.get_or_insert_with(PendingCatalog::default);
    if !catalog.assets.contains_key(&identity) {
        // FontData selects IPC from Servo's global options. Registration runs
        // before Servo initializes those options, so retain owned bytes here.
        catalog.assets.insert(identity.clone(), bytes);
        catalog.records.extend(records);
    }
    Ok(identity)
}

fn catalog() -> &'static Catalog {
    CATALOG.get_or_init(|| {
        let mut pending = PENDING.lock().unwrap();
        pending.sealed = true;
        let pending = pending.catalog.take().unwrap_or_default();
        Catalog {
            assets: pending
                .assets
                .into_iter()
                .map(|(identity, bytes)| (identity, FontData::from_vec(bytes)))
                .collect(),
            records: pending.records,
        }
    })
}

/// Enumerate only registered fonts, sealing the catalog for the font service.
pub fn records() -> &'static [NativeFontRecord] {
    &catalog().records
}

/// Resolve an opaque content identity without interpreting it as a pathname.
pub fn font_data(identity: &str) -> Option<FontData> {
    catalog().assets.get(identity).cloned()
}
