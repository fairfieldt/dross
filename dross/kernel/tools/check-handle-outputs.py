#!/usr/bin/env python3
"""Every syscall arm that publishes a new handle must be listed in dispatch's
`outputs` table (kernel/src/syscall.rs), which reserves the handle slot before
the call runs. An arm missing from the table finds no slot only after its work is
done (IncomingHandles::one returns NoResources): MEM_SEAL_FIRMWARE did exactly
that on both phones (results/oneplus-6/gps-20261112/modem-partition-boot-1).

What it reads: kernel/src/syscall.rs and kernel/src/syscall/task.rs. A
publication is `incoming.one(`, `.one_guarded(`, `one_guarded_consuming(`,
`insert(incoming` / `insert(&mut incoming`, or `publish_dma_allocation(incoming`
/ `(&mut incoming`; it belongs to the nearest `sys::NAME [| sys::NAME] [if ..] =>`
arm head above it at the dispatch's own (least) indentation, so a match inside
an arm is not mistaken for the arm. Limits: a publication through any other helper, or an arm
whose head is not of that form, is not seen; arms the table lists conditionally
(`sys::X if ... => 1`) count as listed.

Usage: check-handle-outputs.py [KERNEL_SRC]; --self-test also checks that an arm
removed from the table is caught. Exit 0 when consistent. Run by
driver/wcn3990/tools/check-wlfw-window.py with the phone's other host checks."""
import re
import sys
from pathlib import Path

PUBLISH = re.compile(r'incoming\.one\(|\.one_guarded\(|one_guarded_consuming\(|insert\((?:&mut )?incoming'
                     r'|publish_dma_allocation\((?:&mut )?incoming')
ARM = re.compile(r'^\s*((?:sys::[A-Z0-9_]+\s*\|?\s*)+)(?:if [^=]*)?=>')
TABLE = 'let outputs = match n {'


def outputs_table(text):
    start = text.index(TABLE)
    end = text.index('};', start)
    listed = set()
    for line in text[start:end].splitlines():
        if '=> 0' not in line:
            listed.update(re.findall(r'sys::([A-Z0-9_]+)', line))
    return listed


def publishing_arms(text):
    """Arm names whose body publishes a handle, by the nearest arm head above each publication."""
    lines = text.splitlines()
    skip = set()
    if TABLE in text:
        first = next(i for i, l in enumerate(lines) if TABLE in l)
        last = next(i for i in range(first, len(lines)) if lines[i].strip() == '};')
        skip = set(range(first, last + 1))
    # The dispatch arms are the least indented arm heads; a deeper one is a match inside an arm.
    heads = [len(l) - len(l.lstrip()) for i, l in enumerate(lines) if i not in skip and ARM.match(l)]
    outer = min(heads) if heads else 0
    found = {}
    for i, line in enumerate(lines):
        stripped = line.lstrip()
        if i in skip or not PUBLISH.search(line) or stripped.startswith(('fn ', '//', '///')):
            continue
        for j in range(i, -1, -1):
            if j in skip:
                break
            m = ARM.match(lines[j])
            if m and len(lines[j]) - len(lines[j].lstrip()) == outer:
                for name in re.findall(r'sys::([A-Z0-9_]+)', m.group(1)):
                    found.setdefault(name, i + 1)
                break
    return found


def check(sources):
    listed = outputs_table(sources['syscall.rs'])
    missing = {}
    for name, text in sources.items():
        for arm, line in publishing_arms(text).items():
            if arm not in listed:
                missing[arm] = f'{name}:{line}'
    return missing


def main():
    args = [a for a in sys.argv[1:] if a != '--self-test']
    src = Path(args[0]) if args else Path(__file__).resolve().parents[1] / 'src'
    sources = {'syscall.rs': (src / 'syscall.rs').read_text(), 'syscall/task.rs': (src / 'syscall/task.rs').read_text()}
    missing = check(sources)
    for name, at in sorted(missing.items()):
        print(f'{at}: sys::{name} publishes a handle but has no output slot in dispatch')
    seen = sum(len(publishing_arms(t)) for t in sources.values())
    if '--self-test' in sys.argv:
        assert 'MEM_SEAL_FIRMWARE' in publishing_arms(sources['syscall.rs']), 'MEM_SEAL_FIRMWARE not seen publishing'
        broken = dict(sources, **{'syscall.rs': sources['syscall.rs'].replace('| sys::MEM_SEAL_FIRMWARE => 1,', '=> 1,', 1)})
        assert broken['syscall.rs'] != sources['syscall.rs'] and 'MEM_SEAL_FIRMWARE' in check(broken), \
            'a removed table entry was not caught'
        task = publishing_arms(sources['syscall/task.rs'])
        assert task, 'no publication seen in syscall/task.rs'
        print(f'self-test: a removed entry is caught; syscall/task.rs publishes from {len(task)} arms')
    print('handle outputs: ' + ('FAIL' if missing else f'ok, {seen} publishing arms listed'))
    return 1 if missing else 0


if __name__ == '__main__':
    sys.exit(main())
