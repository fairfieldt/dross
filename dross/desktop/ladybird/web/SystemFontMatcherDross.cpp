// SPDX-License-Identifier: BSD-2-Clause
#include <AK/Mutex.h>
#include <AK/NeverDestroyed.h>
#include <AK/Vector.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/FontCatalog.h>
#include <LibGfx/Font/PathFontProvider.h>
#include <LibGfx/Font/SystemFontMatcher.h>

namespace Gfx::SystemFontMatcher {
namespace {

struct Face {
    SystemFontFile file;
    NonnullRefPtr<Typeface> typeface;
    bool emoji;
};

struct BundledFonts {
    Mutex mutex;
    Vector<Face> faces;
    ByteBuffer catalog_data;
    OwnPtr<FontCatalog> catalog;

    bool ensure_loaded()
    {
        if (catalog)
            return true;
        faces.clear();
        HashTable<String> paths;
        PathFontProvider::for_each_typeface_in_uri("resource://fonts"sv, paths,
            [&](String const& path, u32 index, FontFileFormat format, NonnullRefPtr<Typeface> face) {
                if (!face->family().is_empty()) {
                    auto emoji = face->font(12)->is_emoji_font();
                    faces.append({ { path, index, format }, move(face), emoji });
                }
            });
        if (faces.is_empty())
            return false;
        auto builder = FontCatalogBuilder::create(1);
        if (builder.is_error())
            return false;
        // Reuse the upstream catalog's CSS width/slope/weight matcher, including
        // its family case folding. Text faces precede symbol faces as in FontService.
        for (bool symbols : { false, true }) {
            for (size_t index = 0; index < faces.size(); ++index) {
                if (faces[index].typeface->description().is_symbol_font() == symbols
                    && builder.value()->add_face(describe(index)).is_error())
                    return false;
            }
        }
        auto serialized = builder.value()->serialize();
        if (serialized.is_error())
            return false;
        catalog_data = serialized.release_value();
        auto parsed = FontCatalog::parse(catalog_data.bytes(), 1);
        if (parsed.is_error())
            return false;
        catalog = parsed.release_value();
        return true;
    }

    FontCatalogFace describe(size_t index) const
    {
        auto const& face = faces[index];
        return { .family = face.typeface->family().bytes_as_string_view(), .face_id = index + 1,
            .ttc_index = face.file.ttc_index, .weight = face.typeface->weight(),
            .width = face.typeface->width(), .slope = face.typeface->slope(), .format = face.file.format };
    }

    Optional<SystemFontMatch> match(FontCatalog const& catalog, StringView family, u16 weight, u16 width, u8 slope) const
    {
        auto found = catalog.match_style(family, weight, width, slope);
        if (!found.has_value() || found->face_id == 0 || found->face_id > faces.size())
            return {};
        return SystemFontMatch { faces[found->face_id - 1].file };
    }
};

BundledFonts& bundled_fonts()
{
    static NeverDestroyed<BundledFonts> fonts;
    return *fonts;
}
}

Optional<SystemFontMatch> match_family_style(StringView family, u16 weight, u16 width, u8 slope)
{
    auto& fonts = bundled_fonts();
    MutexLocker lock(fonts.mutex);
    if (!fonts.ensure_loaded())
        return {};
    return fonts.match(*fonts.catalog, family, weight, width, slope);
}

Optional<SystemFontMatch> match_code_point(u32 code_point, u16 weight, u16 width, u8 slope, bool prefer_color_emoji)
{
    if (code_point > 0x10ffff || (code_point >= 0xd800 && code_point <= 0xdfff))
        return {};
    auto& fonts = bundled_fonts();
    MutexLocker lock(fonts.mutex);
    if (!fonts.ensure_loaded())
        return {};
    auto builder = FontCatalogBuilder::create(1);
    if (builder.is_error())
        return {};
    Vector<size_t> candidates;
    // A family's closest style may lack a glyph another face has. Only faces
    // with a real cmap glyph participate in the upstream style selection.
    for (bool preferred : { true, false }) {
        for (size_t index = 0; index < fonts.faces.size(); ++index) {
            auto const& face = fonts.faces[index];
            bool first = prefer_color_emoji ? face.emoji : !face.emoji && !face.typeface->description().is_symbol_font();
            if (first != preferred || face.typeface->glyph_id_for_code_point(code_point) == 0)
                continue;
            if (builder.value()->add_face(fonts.describe(index)).is_error())
                return {};
            candidates.append(index);
        }
    }
    if (candidates.is_empty())
        return {};
    auto data = builder.value()->serialize();
    if (data.is_error())
        return {};
    auto catalog = FontCatalog::parse(data.value().bytes(), 1);
    if (catalog.is_error())
        return {};
    for (auto index : candidates) {
        auto family = fonts.faces[index].typeface->family().bytes_as_string_view();
        if (auto match = fonts.match(*catalog.value(), family, weight, width, slope); match.has_value())
            return match;
    }
    return {};
}

Optional<FlyString> resolve_generic_family(StringView family, u16 weight, u8 slope)
{
    StringView installed;
    if (family == "monospace"sv || family == "ui-monospace"sv)
        installed = "Noto Sans Mono"sv;
    else if (family == "serif"sv || family == "ui-serif"sv)
        installed = "TeX Gyre Termes"sv;
    else if (family == "sans-serif"sv || family == "ui-sans-serif"sv || family == "system-ui"sv || family == "ui-rounded"sv)
        installed = "Noto Sans"sv;
    else
        return {};
    auto& fonts = bundled_fonts();
    MutexLocker lock(fonts.mutex);
    if (!fonts.ensure_loaded())
        return {};
    auto face = fonts.catalog->match_style(installed, weight, FontWidth::Normal, slope);
    if (!face.has_value())
        return {};
    return fonts.faces[face->face_id - 1].typeface->family();
}
}
