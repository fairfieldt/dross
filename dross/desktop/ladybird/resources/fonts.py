#!/usr/bin/env python3
"""Resolve Ladybird's explicit desktop font set and existing pinned CJK assets."""
import hashlib
import importlib.util
import json
from pathlib import Path
import re

HERE = Path(__file__).resolve().parent
LADYBIRD = HERE.parent
DESKTOP_FONTS = LADYBIRD.parent / 'fonts'
CACHE = LADYBIRD / 'target/fonts'
FONT_SUFFIXES = {'.ttf', '.otf'}
_spec = importlib.util.spec_from_file_location('ladybird_dependencies', LADYBIRD / 'dependencies.py')
_dependencies = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_dependencies)


def inventory():
    value = json.loads((HERE / 'fonts.json').read_text())
    names = [*value['local'], *value['download']]
    if len(names) != len(set(names)) or any(Path(name).name != name for name in names):
        raise ValueError('font inventory must contain unique basenames')
    return value


def pins():
    # This is the same asset list/digest already used by full Oscar images.
    return {name: (language, digest) for language, name, digest in re.findall(
        r'^fetch (\w+) (\S+) ([a-f0-9]{64})$',
        (DESKTOP_FONTS / 'fetch.sh').read_text(), re.M)}


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def resolve(local_directory=DESKTOP_FONTS, cache=CACHE):
    local_directory = Path(local_directory)
    cache = Path(cache).resolve()
    if not cache.is_relative_to((LADYBIRD / 'target').resolve()):
        raise ValueError('downloaded fonts belong under Ladybird target/')
    selected = inventory()
    result = {}
    for name in selected['local']:
        path = local_directory / name
        if path.is_symlink() or not path.is_file():
            raise ValueError(f'missing regular font/license file: {path}')
        result[name] = path
    downloads = pins()
    for name in selected['download']:
        language, expected = downloads[name]
        path = cache / name
        if path.is_symlink():
            raise ValueError(f'font cache entry is a symlink: {path}')
        if path.exists() and (not path.is_file() or digest(path) != expected):
            raise ValueError(f'font digest mismatch: {name}')
        _dependencies.fetch(f'https://cdn.jsdelivr.net/gh/notofonts/noto-cjk/Sans/OTF/{language}/{name}', path, expected)
        result[name] = path
    return dict(sorted(result.items()))


def font_files():
    return [path for path in resolve().values() if path.suffix in FONT_SUFFIXES]
