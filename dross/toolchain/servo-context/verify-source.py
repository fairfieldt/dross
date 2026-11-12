#!/usr/bin/env python3
"""Verify the complete pinned archive and the two verbatim trait excerpts."""
import argparse
import hashlib
import json
from pathlib import Path
import tarfile

HERE = Path(__file__).resolve().parent
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('archive', type=Path)
args = parser.parse_args()
pin = json.loads((HERE/'imports.json').read_text())
assert hashlib.file_digest(args.archive.open('rb'), 'sha256').hexdigest() == pin['archive_sha256']
root = 'servo-694501d2eb9ca40e1ae854619f39bbd77492482f/'
with tarfile.open(args.archive) as source:
    for member, key, output, trait in [
        ('components/shared/paint/rendering_context.rs', 'rendering_context.rs', 'rendering-trait.rs', 'RenderingContext'),
        ('components/shared/embedder/lib.rs', 'embedder/lib.rs', 'refresh-trait.rs', 'RefreshDriver')]:
        data = source.extractfile(root+member).read()
        assert hashlib.sha256(data).hexdigest() == pin['source_sha256'][key]
        text = data.decode()
        start = text.index('pub trait '+trait)
        end = text.index('\n}\n', start)+3
        excerpt = (HERE/output).read_bytes()
        assert hashlib.sha256(excerpt).hexdigest() == pin['extract_sha256'][output]
        assert excerpt.decode().split('*/\n', 1)[1] == text[start:end]
print('Servo archive and verbatim trait excerpts verified')
