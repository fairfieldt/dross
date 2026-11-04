#!/usr/bin/env python3
"""Reads a kernel log of CPython's tests: how many passed, and each failure with its last line.

  usage: linux/python/summarize.py target/python/regr.py.log"""
import re, sys

lines = []
for line in open(sys.argv[1], errors='replace'):
    match = re.search(r'python3: (.*)$', line.rstrip('\n'))
    if match:
        lines.append(match.group(1))
counts = {'ok': 0, 'skipped': 0, 'ERROR': 0, 'FAIL': 0}
for line in lines:
    match = re.search(r'\.\.\. (ok|ERROR|FAIL|skipped)\b', line)
    if match:
        counts[match.group(1)] += 1
print(counts)
failures = {}
i = 0
while i < len(lines):
    match = re.match(r'(ERROR|FAIL): (\S+) \(([^)]*)\)', lines[i])
    if not match:
        i += 1
        continue
    last = ''
    i += 1
    while i < len(lines) and not re.match(r'(=====|-----)', lines[i]) or i < len(lines) and lines[i].startswith('---') and not last:
        if lines[i].strip() and not lines[i].startswith('---'):
            last = lines[i].strip()
        i += 1
    failures.setdefault(last[:110], []).append(match.group(2))
for reason, names in sorted(failures.items(), key=lambda item: -len(item[1])):
    print(f'{len(names):4} {reason}')
    print('       ' + ' '.join(names)[:150])
