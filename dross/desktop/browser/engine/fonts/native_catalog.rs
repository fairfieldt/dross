//! Parse the identity, family names and collection indices of one owned font
//! asset. This portable part is also checked against the repository's real font.
use std::collections::BTreeSet;
use std::fmt::Write;

use read_fonts::types::NameId;
use read_fonts::{FileRef, FontRef, TableProvider};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegistrationError {
    HashMismatch,
    InvalidFont,
    MissingFamily,
    InvalidFaceIndex,
    Sealed,
}

#[derive(Debug, PartialEq, Eq)]
pub struct FaceMetadata {
    pub family: String,
    pub index: u16,
}

#[derive(Debug, PartialEq, Eq)]
pub struct FontMetadata {
    pub sha256: String,
    pub faces: Vec<FaceMetadata>,
}

pub fn inspect(bytes: &[u8], expected_sha256: &str) -> Result<FontMetadata, RegistrationError> {
    let mut identity = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        write!(&mut identity, "{byte:02x}").unwrap();
    }
    if expected_sha256.len() != 64 || !identity.eq_ignore_ascii_case(expected_sha256) {
        return Err(RegistrationError::HashMismatch);
    }
    let mut faces = Vec::new();
    let mut add_face = |font: FontRef<'_>, index: u32| -> Result<(), RegistrationError> {
        let index = u16::try_from(index).map_err(|_| RegistrationError::InvalidFaceIndex)?;
        let names = font.name().map_err(|_| RegistrationError::MissingFamily)?;
        let mut families = BTreeSet::new();
        for record in names.name_record() {
            if ![
                NameId::FAMILY_NAME,
                NameId::TYPOGRAPHIC_FAMILY_NAME,
                NameId::WWS_FAMILY_NAME,
            ]
            .contains(&record.name_id())
            {
                continue;
            }
            let Ok(name) = record.string(names.string_data()) else {
                continue;
            };
            let family: String = name.chars().collect();
            if !family.trim().is_empty() && !family.chars().any(char::is_control) {
                families.insert(family);
            }
        }
        if families.is_empty() {
            return Err(RegistrationError::MissingFamily);
        }
        faces.extend(
            families
                .into_iter()
                .map(|family| FaceMetadata { family, index }),
        );
        Ok(())
    };
    match FileRef::new(bytes).map_err(|_| RegistrationError::InvalidFont)? {
        FileRef::Font(font) => add_face(font, 0)?,
        FileRef::Collection(collection) => {
            for index in 0..collection.len() {
                add_face(
                    collection
                        .get(index)
                        .map_err(|_| RegistrationError::InvalidFont)?,
                    index,
                )?;
            }
        }
    }
    if faces.is_empty() {
        return Err(RegistrationError::InvalidFont);
    }
    Ok(FontMetadata {
        sha256: identity,
        faces,
    })
}
