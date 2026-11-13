//! Native system font enumeration over the embedder's delegated asset catalog.
use std::collections::BTreeSet;

use fonts_traits::{FontIdentifier, FontTemplate};
use read_fonts::{FontRef, TableProvider};
use style::values::computed::font::GenericFontFamily;

use crate::font::PlatformFontMethods;
use crate::platform::add_noto_fallback_families;
use crate::platform::freetype::font::PlatformFont;
use crate::{EmojiPresentationPreference, FallbackFontSelectionOptions, LowercaseFontFamilyName};

pub(crate) fn for_each_available_family<F: FnMut(&str)>(mut callback: F) {
    let families: BTreeSet<_> = fonts_traits::native::records()
        .iter()
        .map(|record| record.family.as_str())
        .collect();
    for family in families {
        callback(family);
    }
}

pub(crate) fn for_each_variation<F: FnMut(FontTemplate)>(family: &str, mut callback: F) {
    let family: LowercaseFontFamilyName = family.into();
    for record in fonts_traits::native::records() {
        let candidate: LowercaseFontFamilyName = record.family.as_str().into();
        if candidate != family {
            continue;
        }
        let Some(data) = record.identifier.font_data_and_index() else {
            continue;
        };
        let Ok(font) = FontRef::from_index(data.data.as_ref(), data.index) else {
            continue;
        };
        let descriptor = font
            .os2()
            .map(|os2| PlatformFont::descriptor_from_os2_table(&os2))
            .unwrap_or_default();
        callback(FontTemplate::new(
            FontIdentifier::Local(record.identifier.clone()),
            descriptor,
            None,
        ));
    }
}

pub fn fallback_font_families(options: FallbackFontSelectionOptions) -> Vec<&'static str> {
    let mut families = Vec::new();
    if options.presentation_preference == EmojiPresentationPreference::Emoji {
        families.push("Noto Color Emoji");
    }
    add_noto_fallback_families(options, &mut families);
    // Keep all approved families available for glyph fallback, including scripts
    // beyond the compiled Noto-name table. These strings belong to the sealed
    // process-lifetime catalog, without leaking per-query allocations.
    for record in fonts_traits::native::records() {
        if !families.contains(&record.family.as_str()) {
            families.push(record.family.as_str());
        }
    }
    families
}

pub(crate) fn default_system_generic_font_family(
    generic: GenericFontFamily,
) -> LowercaseFontFamilyName {
    let candidates: &[&str] = match generic {
        GenericFontFamily::None | GenericFontFamily::Serif => &["Noto Serif", "DejaVu Serif"],
        GenericFontFamily::Monospace => &["Noto Sans Mono", "DejaVu Sans Mono"],
        GenericFontFamily::Cursive => &["Noto Sans", "DejaVu Sans"],
        GenericFontFamily::Fantasy => &["Noto Sans", "DejaVu Sans"],
        GenericFontFamily::SansSerif | GenericFontFamily::SystemUi => &["Noto Sans", "DejaVu Sans"],
    };
    let records = fonts_traits::native::records();
    for candidate in candidates {
        if let Some(record) = records
            .iter()
            .find(|record| record.family.eq_ignore_ascii_case(candidate))
        {
            return record.family.as_str().into();
        }
    }
    records
        .first()
        .map_or("Noto Sans", |record| record.family.as_str())
        .into()
}
