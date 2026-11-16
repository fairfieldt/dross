#!/usr/bin/env python3
"""Every block-channel server (user/fsd/README.md, "Block channel") answers through the restart handshake.

A provider that serves without it lets a client write from a dead run's window, and the disk gets zeros: apple-usbd did
on hallow (2026-11-14) and nvmed on five (2026-11-15), which had no handshake at all. The handshake is implemented once,
dross_rt::protocol::block::Handshake, which Server wraps with a window of its own. Two checks:

- every source in dross/ and driver/ that answers GENERATION, the request only a block server answers, is the shared
  one: a copy of the rules fails here;
- every program the platform graphs wire as a disk's provider (a `@disk=`, `@sysdisk=` or `@block=` handle on a line
  other than fsd's), and every program that registers the block protocol with the broker, serves through
  Server or Handshake, in its own crate or a path dependency's: a provider without the handshake fails here."""
from pathlib import Path
import re
import sys
import tomllib
import unittest

REPO = Path(__file__).resolve().parents[4]
SHARED = 'dross/user/rt/src/protocol/block.rs'
# A source that serves through the shared handshake.
USES_SHARED = re.compile(r'block::(Server|Handshake)\b|protocol::block::\{[^}]*\b(Server|Handshake)\b')
PROVIDER_HANDLE = re.compile(r'@(disk|sysdisk|block)=')
# A match arm, or a test, answering GENERATION (op 4) of a one-byte request.
ANSWERS = re.compile(r'\(1, ?(Some\()?(4|GENERATION|block::GENERATION|protocol::GENERATION)\)?\)( if [^=]*)? *=>'
                     r'|\[(block::|protocol::)?GENERATION\]( if [^=]*)? *=>|== \(1, ?GENERATION\)'
                     r'|\b(request|req|bytes)\[0\] ?== ?(4|GENERATION|block::GENERATION|protocol::GENERATION)\b')


def sources():
    for top in ['dross', 'driver']:
        for path in (REPO / top).rglob('*.rs'):
            parts = path.relative_to(REPO).parts
            if 'target' in parts or 'vendor' in parts or 'tests' in parts:
                continue
            yield path


def servers():
    """{repo path: [lines that answer GENERATION]}."""
    found = {}
    for path in sources():
        text = path.read_text(errors='replace')
        if 'GENERATION' not in text and '(1, 4)' not in text and 'Some(4)' not in text:
            continue
        lines = [line.strip() for line in text.splitlines() if ANSWERS.search(line)]
        if lines:
            found[str(path.relative_to(REPO))] = lines
    return found


def strings(value):
    if isinstance(value, str):
        yield value
    elif isinstance(value, dict):
        for item in value.values():
            yield from strings(item)
    elif isinstance(value, list):
        for item in value:
            yield from strings(item)


def crate(program):
    """The crate directory a program's line names, or None."""
    for top in ['dross/user', 'driver', 'dross/desktop']:
        if (REPO / top / program / 'Cargo.toml').is_file():
            return REPO / top / program
    return None


def path_dependencies(directory):
    text = (directory / 'Cargo.toml').read_text()
    for match in re.finditer(r'path = "([^"]+)"', text):
        dependency = (directory / match.group(1)).resolve()
        if (dependency / 'Cargo.toml').is_file() and dependency.name not in ('rt', 'abi'):
            yield dependency


def serves_shared(directory):
    for place in [directory, *path_dependencies(directory)]:
        for path in (place / 'src').rglob('*.rs'):
            if USES_SHARED.search(path.read_text(errors='replace')):
                return True
    return False


def providers():
    """{program: [where it is wired as a block provider]}."""
    found = {}
    for path in sorted((REPO / 'dross/desktop/oscar/platforms').glob('*.toml')):
        for line in strings(tomllib.loads(path.read_text())):
            words = line.split()
            if len(words) > 1 and words[0] in ('service', 'native', 'start') and words[1] != 'fsd' \
                    and PROVIDER_HANDLE.search(line):
                found.setdefault(words[1], []).append(path.name)
    for path in sources():
        text = path.read_text(errors='replace')
        if 'PROTOCOL_BLOCK' in text and re.search(r'register\([^)]*PROTOCOL_BLOCK', text):
            parts = path.relative_to(REPO).parts
            found.setdefault(parts[parts.index('src') - 1], []).append(str(path.relative_to(REPO)))
    return found


class BlockServers(unittest.TestCase):
    def test_every_server_is_the_shared_one(self):
        found = servers()
        self.assertIn(SHARED, found, 'the shared server should answer GENERATION')
        others = sorted(set(found) - {SHARED})
        self.assertFalse(others, f'block servers outside dross_rt::protocol::block: {others}; answer through '
                                 'block::Server or block::Handshake')

    def test_every_wired_provider_serves_through_the_handshake(self):
        found = providers()
        self.assertTrue({'nvmed', 'usbd', 'apple-ans', 'ufsd'} <= set(found), sorted(found))
        for program, where in sorted(found.items()):
            directory = crate(program)
            self.assertIsNotNone(directory, f'{program} ({where}): no crate of that name')
            self.assertTrue(serves_shared(directory), f'{program} ({where}) serves a disk without '
                            'dross_rt::protocol::block::Server or Handshake')

    def test_the_shared_server_refuses_generation_before_info(self):
        text = (REPO / SHARED).read_text()
        stale, generation = text.find('_ if !self.informed => Answer::status(ESTALE)'), text.find('[GENERATION] => Answer::words')
        self.assertTrue(0 <= stale < generation, 'GENERATION must come after the uninformed ESTALE arm')
        self.assertNotIn('handed_over: bool', text, 'a provider must not assert that its client holds a window')

    def test_the_pattern_finds_each_kind_of_arm(self):
        for line in ['(1, 4) => {', '(1, GENERATION) if self.shared => x', '[GENERATION] => y', '(1, Some(4)) if informed => {',
                     'if (length, request[0]) == (1, GENERATION) {', 'if length == 1 && request[0] == 4 {']:
            self.assertTrue(ANSWERS.search(line), line)
        for line in ['use_.record(1, 4);', 'TextArea::lines(1, 4)', 'sys::channel_write(self.ch, &[4], &[])']:
            self.assertFalse(ANSWERS.search(line), line)


if __name__ == '__main__':
    sys.exit(unittest.main())
