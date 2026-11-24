`fonts.json` lists every additional font and license shipped in the Ladybird
resource bundle. `fonts.py` resolves that same list for the browser bundle and
Oscar VM launcher font pack. It ignores optional files in `desktop/fonts/cjk`
and verifies downloaded fonts against the existing `desktop/fonts/fetch.sh`
SHA256 pins. Downloads stay under Ladybird's `target/fonts`.

`desktop/fonts/OFL-NotoCJK.txt` contains the Noto CJK Sans license from
https://github.com/notofonts/noto-cjk/blob/main/Sans/LICENSE, with the copyright
notice embedded in both pinned fonts' OpenType name table (name ID 0).
The other license files are the existing desktop font licenses.

Run `python3 dross/desktop/ladybird/resources/test-fonts.py` to check identical
bundle bytes with and without optional source-directory font files, the exact
inventory and license entries, and rejection of corrupt downloads or missing
licenses. Evidence is in `results/ladybird/full-native/font-bundle-determinism-v2.json`.

The native matcher in `web/SystemFontMatcherDross.cpp` reads only this resource
bundle, uses each typeface's real glyph map, and delegates style matching to the
upstream font catalog. The compositor probe exercises Japanese and Han fallback
through FontService and SharedFontProvider, both CJK family names, case-insensitive
bold italic matching, direct resource-backed font loading, generic monospace,
and missing or invalid codepoints. No ambient font directories are needed.
