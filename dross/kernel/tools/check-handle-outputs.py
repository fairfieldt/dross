#!/usr/bin/env python3
"""Every syscall arm in kernel/src/syscall.rs that publishes a new handle must be
listed in dispatch's `outputs` table, which reserves the handle slot before the
call runs. An arm missing from the table finds no slot only after its work is
done (IncomingHandles::one returns NoResources): MEM_SEAL_FIRMWARE did exactly
that on both phones (results/oneplus-6/gps-20261112/modem-partition-boot-1).

Usage: check-handle-outputs.py [syscall.rs]; --self-test also checks that the
check finds an arm removed from the table. Exit 0 when consistent."""
import re
import sys
from pathlib import Path

PUBLISH = re.compile(r'incoming\.one\(|\.one_guarded\(|one_guarded_consuming\(|insert\(&mut incoming|publish_dma_allocation\(&mut incoming')
ARM = re.compile(r'^\s*((?:sys::[A-Z0-9_]+\s*\|?\s*)+)(?:if [^=]*)?=>')


def outputs_table(text):
    start = text.index('let outputs = match n {')
    end = text.index('};', start)
    listed = set()
    for line in text[start:end].splitlines():
        if '=> 0' in line:
            continue
        listed.update(re.findall(r'sys::([A-Z0-9_]+)', line))
    # Arms listed over several lines end with `=> 1`; names before it count.
    return listed


def publishing_arms(text):
    """Names of the arms whose body publishes a handle, by the nearest arm head above each publication."""
    lines = text.splitlines()
    dispatch = next(i for i, l in enumerate(lines) if 'let outputs = match n {' in l)
    found = {}
    for i, line in enumerate(lines):
        if i <= dispatch or not PUBLISH.search(line) or line.lstrip().startswith(('fn ', '//')):
            continue
        for j in range(i, dispatch, -1):
            m = ARM.match(lines[j])
            if m and lines[j].startswith(' ' * 8) and not lines[j].startswith(' ' * 13):
                for name in re.findall(r'sys::([A-Z0-9_]+)', m.group(1)):
                    found.setdefault(name, i + 1)
                break
    return found


def check(text):
    listed = outputs_table(text)
    return {name: line for name, line in publishing_arms(text).items() if name not in listed}


def main():
    args = [a for a in sys.argv[1:] if a != '--self-test']
    path = Path(args[0]) if args else Path(__file__).resolve().parents[1] / 'src/syscall.rs'
    text = path.read_text()
    missing = check(text)
    for name, line in sorted(missing.items()):
        print(f'{path}:{line}: sys::{name} publishes a handle but has no output slot in dispatch')
    if '--self-test' in sys.argv:
        assert 'MEM_SEAL_FIRMWARE' in publishing_arms(text), 'the check does not see MEM_SEAL_FIRMWARE publishing'
        broken = text.replace('| sys::MEM_SEAL_FIRMWARE => 1,', '=> 1,', 1)
        assert broken != text and 'MEM_SEAL_FIRMWARE' in check(broken), 'the check missed a removed table entry'
        print('self-test: a table without MEM_SEAL_FIRMWARE is caught')
    print('handle outputs: ' + ('FAIL' if missing else f'ok, {len(publishing_arms(text))} publishing arms listed'))
    return 1 if missing else 0


if __name__ == '__main__':
    sys.exit(main())
