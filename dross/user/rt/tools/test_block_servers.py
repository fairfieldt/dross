#!/usr/bin/env python3
"""Every block-channel server (user/fsd/README.md, "Block channel") answers through the restart handshake.

A provider that serves without it lets a client write from a dead run's window, and the disk gets zeros: apple-usbd did
on hallow (2026-11-14) and nvmed on five (2026-11-15). The handshake is implemented once, in
dross_rt::protocol::block::Server. This finds every source in dross/ and driver/ that answers GENERATION, the request
only a block server answers, and fails for one that isn't the shared server or one of the copies listed below. Each copy
must refuse GENERATION until its client holds the run's window, as the shared server does: a copy is checked for a
guard on its GENERATION arm. To serve the block channel, use the shared server; a new copy needs a reason here, and the
same guard."""
from pathlib import Path
import re
import sys
import unittest

REPO = Path(__file__).resolve().parents[4]
SHARED = 'dross/user/rt/src/protocol/block.rs'
# Copies that predate the shared server or sit below it, each keeping its rules. The value: what proves the guard.
COPIES = {
    'dross/user/usbd/src/storage.rs': 'self.storage_stale || !*shared',
    'dross/user/ufsd/src/block.rs': 'if self.shared',
    'dross/user/ufsd/src/service.rs': '!self.server.holds_window()',
    # The VM tests' relay, which models a provider of each kind.
    'dross/user/fsd/src/bin/block-relay.rs': 'if informed',
}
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


class BlockServers(unittest.TestCase):
    def test_every_server_is_the_shared_one_or_a_guarded_copy(self):
        found = servers()
        self.assertIn(SHARED, found, 'the shared server should answer GENERATION')
        unknown = sorted(set(found) - {SHARED} - set(COPIES))
        self.assertFalse(unknown, f'block servers outside dross_rt::protocol::block::Server: {unknown}; serve through '
                                  'it (or list a reason in COPIES, with the same GENERATION guard)')
        for path, guard in COPIES.items():
            text = (REPO / path).read_text()
            self.assertIn(guard, text, f'{path}: its handshake guard ({guard}) is gone')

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
