# Cburnett chess pieces

Copyright © 2006 Colin M. L. Burnett (Wikimedia user Cburnett).

These drawings and the derived `.rgba` sprites are distributed under Creative
Commons Attribution-ShareAlike 3.0 Unported (CC BY-SA 3.0):
https://creativecommons.org/licenses/by-sa/3.0/
Full terms are included in LICENSE.txt. The application’s MIT code license
does not replace the artwork license. No endorsement is implied.

Source: the author’s original Wikimedia Commons SVG files. Each source page
records authorship and the CC BY-SA 3.0 license option; this distribution uses
that option. These are the classic designs also used by Lichess’s Cburnett set.
We use the Wikimedia license grant, independently of Lichess’s GPL listing.

- https://commons.wikimedia.org/wiki/File:Chess_plt45.svg
- https://commons.wikimedia.org/wiki/File:Chess_nlt45.svg
- https://commons.wikimedia.org/wiki/File:Chess_blt45.svg
- https://commons.wikimedia.org/wiki/File:Chess_rlt45.svg
- https://commons.wikimedia.org/wiki/File:Chess_qlt45.svg
- https://commons.wikimedia.org/wiki/File:Chess_klt45.svg
- https://commons.wikimedia.org/wiki/File:Chess_pdt45.svg
- https://commons.wikimedia.org/wiki/File:Chess_ndt45.svg
- https://commons.wikimedia.org/wiki/File:Chess_bdt45.svg
- https://commons.wikimedia.org/wiki/File:Chess_rdt45.svg
- https://commons.wikimedia.org/wiki/File:Chess_qdt45.svg
- https://commons.wikimedia.org/wiki/File:Chess_kdt45.svg

Changes: no drawing edits. SVGs converted to transparent, straight RGBA at
128×128 pixels, with antialiasing; rendered smaller as needed by the native
UI. Sprite derivatives remain CC BY-SA 3.0. Regenerate with `python3 render.py`
(requires CairoSVG 2.8.2, Pillow 12.2.0 and system Cairo); native builds use the checked-in pixels
and do not invoke these tools or contact a server. SHA256SUMS pins both the
original SVG bytes and generated sprite bytes.

When redistributing binaries, include this attribution and LICENSE.txt with
the executable. Normal desktop packaging includes them as
`lichess-pieces-attribution.md` and `lichess-pieces-license.txt`.
