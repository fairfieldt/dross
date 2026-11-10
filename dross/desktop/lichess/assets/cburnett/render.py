#!/usr/bin/env python3
"""Regenerate sprites from the checked-in CC BY-SA 3.0 SVG originals.
Requires CairoSVG 2.8.2, Pillow 12.2.0 and system Cairo; not needed to build the app.
No network access. Straight RGBA, 128x128, row-major, eight bits per channel.
"""
from pathlib import Path
from io import BytesIO
import cairosvg
from PIL import Image

HERE = Path(__file__).resolve().parent
for svg in sorted(HERE.glob('Chess_*45.svg')):
    # Render at 4x first, then reduce for smooth contours at native board sizes.
    png = cairosvg.svg2png(bytestring=svg.read_bytes(), output_width=512, output_height=512)
    image = Image.open(BytesIO(png)).convert('RGBA').resize((128,128), Image.Resampling.LANCZOS)
    svg.with_suffix('.rgba').write_bytes(image.tobytes())
