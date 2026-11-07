#!/usr/bin/env python3
"""Compares failures in kernel logs of CPython's tests, by each test's name and its last error line. Addresses, numbers
and paths are masked, so only what differs in kind shows.

  usage: linux/python/compare.py BASELINE.log[,BASELINE.log...] OTHER.log[,OTHER.log...]"""
import re, sys


def failures(paths):
    found, totals = {}, {'ok': 0, 'skipped': 0, 'ERROR': 0, 'FAIL': 0}
    for path in paths.split(','):
        lines = [m.group(1) for line in open(path, errors='replace') if (m := re.search(r'python3: (.*)$', line.rstrip('\n')))]
        for line in lines:
            if m := re.search(r'\.\.\. (ok|ERROR|FAIL|skipped)\b', line):
                totals[m.group(1)] += 1
        for i, line in enumerate(lines):
            m = re.match(r'(ERROR|FAIL): (\S+) \(([^)]*)\)', line)
            if not m:
                continue
            last, j = '', i + 1
            while j < len(lines) and not re.match(r'(=====|Ran \d)', lines[j]):
                if lines[j].strip() and not lines[j].startswith('---'):
                    last = lines[j].strip()
                j += 1
            found[m.group(3).rsplit('.', 1)[0] + '.' + m.group(2)] = (m.group(1), re.sub(r'0x[0-9a-f]+|\d+|@?test_python_\S+|pymp-\S+|@test_\S+', '#', last)[:110])
    return found, totals


base, base_totals = failures(sys.argv[1])
other, other_totals = failures(sys.argv[2])
print('baseline', base_totals)
print('other   ', other_totals)
fixed = sorted(set(base) - set(other))
new = sorted(set(other) - set(base))
changed = sorted(name for name in set(base) & set(other) if base[name] != other[name])
print(f'same signature {len(set(base) & set(other)) - len(changed)}, changed {len(changed)}, only in other {len(new)}, only in baseline {len(fixed)}')
for title, names, table in [('ONLY IN OTHER', new, other), ('CHANGED', changed, other), ('ONLY IN BASELINE', fixed, base)]:
    if names:
        print(title)
    for name in names:
        print(f'  {table[name][0]:5} {name}: {table[name][1]}')
