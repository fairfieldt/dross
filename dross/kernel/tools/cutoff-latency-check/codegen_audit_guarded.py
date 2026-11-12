#!/usr/bin/env python3
"""Extract review receipts for the exact qualified cutoff-latency ELF.

This is a source-specific audit aid, not a general sound callgraph or stack
analyzer. The report records manually reviewed branch/invariant exclusions.
Input disassembly is llvm-objdump -d --demangle --no-show-raw-insn; stack sizes
come from llvm-readobj --stack-sizes --demangle on a PT_LOAD-identical build.
"""
import collections
import hashlib
import json
import pathlib
import re
import sys

evidence = pathlib.Path(sys.argv[1]).resolve()
binding = json.loads((evidence / 'final-pt-load-comparison.json').read_text())
assert binding['normal']['sha256'] == sys.argv[2]
assert binding['all_PT_LOAD_equal']
text = (evidence / 'final-disassembly.txt').read_text()
functions = {}
for block in re.split(r'\n(?=[0-9a-f]{16} <)', text)[1:]:
    lines = block.splitlines()
    match = re.fullmatch(r'([0-9a-f]{16}) <(.*)>:', lines[0])
    if not match:
        continue
    instructions = []
    for line in lines[1:]:
        inst = re.match(r'([0-9a-f]{16}):\s+(\S+)(?:\s+(.*))?$', line)
        if inst:
            instructions.append((int(inst[1], 16), inst[2], inst[3] or ''))
    functions[match[2]] = {'address': int(match[1], 16), 'instructions': instructions, 'text': block}
sizes = dict((name, int(size, 16)) for name, size in re.findall(
    r'Functions: \[(.*?)\]\n    Size: (0x[0-9A-Fa-f]+)',
    (evidence / 'stack-sizes.txt').read_text()))
sizes = {re.sub(r'\.llvm\.\d+', '.llvm.ID', name): size for name, size in sizes.items()}
selectors = {
    'trap': lambda n: n == 'a64_trap',
    'dispatch': lambda n: 'aic::dispatch_fiq_inner ' in n,
    'time_now': lambda n: n == 'dross::time::now_ns',
    'gate': lambda n: 'audio_cutoff::gate::Gate<' in n and '>>::try_timer::' in n,
    'low_timer': lambda n: 'audio_cutoff::low::Low>::timer::' in n,
    'force_low': lambda n: 'audio_cutoff::native::Native as dross::board::audio_cutoff::low::LowActuator>::force_low' in n,
    'timer_fired': lambda n: n == 'dross::generic_timer::fired',
    'timer_arm_by': lambda n: n == 'dross::generic_timer::arm_by',
    'barrier_ack': lambda n: n == 'dross::barrier::acknowledge',
    'udiv': lambda n: n == '__udivti3',
    'u128_div_rem': lambda n: n == 'compiler_builtins::int::specialized_div_rem::u128_div_rem',
    'compiled_protected_timer': lambda n: 'audio_cutoff::core::Core>::timer_irq::' in n,
    'compiled_protected_enter': lambda n: 'audio_cutoff::core::Core>::enter::' in n,
    'compiled_protected_cut': lambda n: 'audio_cutoff::core::Core>::cut::' in n,
}
selected = {}
for role, select in selectors.items():
    names = [n for n in functions if select(n)]
    assert len(names) == 1, (role, names)
    selected[role] = names[0]
roles = {functions[n]['address']: role for role, n in selected.items()}
address_names = {f['address']: n for n, f in functions.items()}
fp_register = re.compile(r'(?<![A-Za-z0-9_])(?:[bhsdqvz][0-9]+|p[0-9]+)(?:\.[0-9]*[bhsd])?(?![A-Za-z0-9_])', re.I)


def inspect(name):
    function = functions[name]
    calls = []
    fp = []
    indirect = []
    unknown = []
    sp = []
    for pc, mnemonic, operands in function['instructions']:
        code = operands.split('//')[0]
        if fp_register.search(code) or re.search(r'\b(?:FPCR|FPSR)\b', code) or mnemonic.startswith('f'):
            fp.append({'pc': hex(pc), 'instruction': mnemonic + ' ' + operands})
        if mnemonic in ('br', 'blr', 'braa', 'brab', 'blraa', 'blrab'):
            indirect.append({'pc': hex(pc), 'instruction': mnemonic + ' ' + operands})
        if mnemonic.startswith('.') or '<unknown>' in operands or mnemonic == '<unknown>':
            unknown.append({'pc': hex(pc), 'instruction': mnemonic + ' ' + operands})
        if (re.match(r'sp,', operands) and mnemonic in ('add', 'sub', 'mov', 'and')) or re.search(r'\[sp[^\]]*\]!|\[sp\],', operands):
            sp.append({'pc': hex(pc), 'instruction': mnemonic + ' ' + operands})
        if mnemonic not in ('bl', 'b'):
            continue
        target = re.match(r'0x([0-9a-f]+)', operands)
        if not target:
            continue
        address = int(target[1], 16)
        if address == function['address'] or address not in address_names:
            continue
        target_name = address_names[address]
        calls.append({'pc': hex(pc), 'kind': 'call' if mnemonic == 'bl' else 'tail',
                      'target': target_name, 'role': roles.get(address)})
    return {'name': name, 'address': hex(function['address']),
            'instruction_count_full_function': len(function['instructions']),
            'mnemonics': dict(sorted(collections.Counter(i[1] for i in function['instructions']).items())),
            'metadata_max_frame': sizes.get(re.sub(r'\.llvm\.\d+', '.llvm.ID', name)), 'sp_changes': sp,
            'calls': calls, 'indirect': indirect, 'fp_simd_sve_or_state': fp,
            'undecoded': unknown}


report = {role: inspect(name) for role, name in selected.items()}
for role, expected in {'trap': 208, 'dispatch': 96, 'time_now': 16,
                       'gate': 160, 'low_timer': 96,
                       'force_low': 80, 'timer_fired': 16, 'timer_arm_by': 16,
                       'barrier_ack': 16, 'compiled_protected_timer': 64,
                       'compiled_protected_enter': 80, 'compiled_protected_cut': 64}.items():
    assert report[role]['metadata_max_frame'] == expected, (role, report[role])
assert [x['instruction'] for x in report['udiv']['sp_changes']] == [
    'sub sp, sp, #0x30', 'add sp, sp, #0x30']
assert not report['u128_div_rem']['sp_changes']
trap_instructions = functions[selected['trap']]['instructions']
tail = next(i for i, (_, op, args) in enumerate(trap_instructions)
            if op == 'b' and args.startswith(hex(functions[selected['dispatch']]['address'])))
assert trap_instructions[tail - 1][1:] == ('add', 'sp, sp, #0xd0')
edges = []
for role, function in report.items():
    for edge in function['calls']:
        classification = 'included'
        reason = ''
        if role == 'trap' and edge['role'] != 'dispatch':
            classification = 'excluded_nonurgent_or_fatal'
            reason = 'Saved EL1h/I=1 and kind=FIQ take the early urgent tail branch; other trap cases are outside this path.'
        elif role == 'trap' and edge['kind'] != 'tail':
            classification = 'excluded_ordinary_fiq'
            reason = 'Only the urgent=true tail branch is followed; ordinary=false BL is a different path.'
        elif role == 'dispatch' and edge['target'] == 'dross::sched::timer_interrupt':
            classification = 'excluded_ordinary_drain'
            reason = 'w19 holds urgent=true; TBNZ at +0x16c jumps over ordinary drain to +0x1cc.'
        elif 'panicking::' in edge['target'] or 'core::option::expect_failed' in edge['target']:
            classification = 'excluded_cold_fatal'
            reason = 'CPU index out of range, missing published CPU0, unexpected board or unsupported FIQ source; fatal path has no returning protection/stack guarantee.'
        elif edge['role'] is None:
            classification = 'UNRESOLVED'
        edges.append({'from': role, **edge, 'classification': classification, 'reason': reason})
assembly = {n: inspect(n) for n in ['a64_vectors', 'a64_kernel_sync', 'trap_common', 'trap_return', 'a64_panic_stop']}
windows = {}
for name, function in functions.items():
    if 'DAIFClr, #0x1' in function['text']:
        info = inspect(name)
        info['f_clear_sites'] = [hex(pc) for pc, op, args in function['instructions'] if op == 'msr' and args == 'DAIFClr, #0x1']
        windows[name] = info
supply_name = next(n for n in functions if n == '<dross::memory::Memory>::supply')
supply = inspect(supply_name)
result = {
    'scope': 'Static code-generation audit of the exact CPU-qualified, audit-test A64-softfloat ELF; no native execution or high admission.',
    'normal_elf_sha256': binding['normal']['sha256'],
    'pt_load_comparison': binding,
    'assumptions': [
        'Saved PSTATE EL1h and I=1, kind=FIQ, APPLE=true; urgent=true remains live in w19.',
        'Published valid CPU block, index below MAX_CPUS=64; admitted native controller was constructed with Mode::Low.',
        'Only existing supported timer/IPI sources; valid persistent native Device mappings and ordinary RAM memory accesses.',
        'No synchronous fault/panic or exception returning to a corrupted state; fatal paths are explicitly excluded from returning stack total.',
        'Compiled Protected timer/cut branches are conservatively inventoried, but no native Protected factory is admitted.'
    ],
    'functions': report,
    'reviewed_edges': edges,
    'assembly_entry_return': assembly,
    'f_only_window_functions': windows,
    'outer_window_indirect_example': supply,
    'stack': {
        'exception_frame': 288,
        'trap_transient_before_urgent_tail': 208,
        'dispatch': 96, 'gate': 160, 'low_timer': 96, 'force_low': 80,
        'time_now': 16, 'udiv': 48, 'u128_div_rem_leaf': 0,
        'normal_low_peak_extra_below_interrupted_sp': 288 + 96 + 160 + 96 + 80 + 16 + 48,
        'compiled_protected_peak_extra_below_interrupted_sp': 288 + 96 + 160 + 64 + 80 + 16 + 48,
        'existing_guard': 288,
        'additional_margin_not_established_by_existing_guard': 496,
        'release_thread_boot_idle_and_panic_stack_bytes': 65536,
        'outer_stack_residual_required': 'R = interrupted_SP - stack.limit must be >=784 on every admitted interrupted instruction; normal-return Low margin is R-784.',
        'nested_syscall_formula': 'At least outer exception288 + outer a64_trap208 + actual live syscall/copy/callback frames + urgent784; no extra ordinary exception is invented.',
        'nested_syscall_fixed_frames_before_live_callees': 288 + 208 + 784,
        'whole_kernel_or_native_headroom_established': False,
        'reason': 'No SP-at-window guard/high-water native evidence; pager-supply wake uses an actual indirect Waiter call. Async further IRQ/FIQ nesting is masked inside urgent, but preexisting outer work and cold synchronous faults are separate.'
    },
    'timing_limitations': [
        'Generated atomic RMWs use LL/SC retry loops; nonblocking source try_lock does not imply a fixed instruction-count latency.',
        'Integer division has data-dependent branches/loops; Device loads/stores and DSB completion lack a demonstrated physical bound.',
        'Remote Gate owner hold and actual Apple timer/IPI delivery remain unqualified.'
    ]
}
assert not [x for x in edges if x['classification'] == 'UNRESOLVED'], edges
for info in [*report.values(), *assembly.values()]:
    assert not info['fp_simd_sve_or_state'], info
    assert not info['undecoded'], info
    assert not info['indirect'], info
result['full_function_union_no_fp_simd_sve_or_state'] = True
result['urgent_helper_union_no_indirect_or_unresolved_calls'] = True
result['full_function_instruction_count'] = sum(i['instruction_count_full_function'] for i in report.values())
result['helper_union_includes_nonurgent_instructions_conservatively_for_fp_scan'] = True
(evidence / 'audit.json').write_text(json.dumps(result, indent=2) + '\n')
(evidence / 'urgent-functions.txt').write_text('\n\n'.join(functions[n]['text'] for n in [*selected.values(), *assembly]))
print(json.dumps({'functions': len(report), 'instructions': result['full_function_instruction_count'],
                  'fp_simd': 0, 'indirect_urgent': 0,
                  'stack_peak_extra': result['stack']['normal_low_peak_extra_below_interrupted_sp'],
                  'outer_supply_indirect': supply['indirect']}, indent=2))

# Source-specific conservative CFG walk from every emitted F-only clear to its
# remask. Constants only refine the RAII boolean in Memory::read; all other
# conditional branches fork. Calls must be one of three verified zero-frame
# leaves, and caller-saved constants are invalidated across each such call.
leaves = {}
remaining = ['memcpy', 'memmove', 'memset']
while remaining:
    name = remaining.pop()
    if name in leaves:
        continue
    info = inspect(name)
    leaves[name] = info
    assert not info['sp_changes'] and not info['indirect'], info
    assert not info['fp_simd_sve_or_state'] and not info['undecoded'], info
    assert not re.search(r'\b[wx](?:19|2[0-9])\b', functions[name]['text']), info
    for edge in info['calls']:
        assert edge['kind'] == 'tail', edge
        assert edge['target'].startswith('compiler_builtins::mem::') or edge['target'] in ('memcpy', 'memmove', 'memset'), edge
        remaining.append(edge['target'])
leaf_addresses = {functions[n]['address']: n for n in leaves}

def register(name):
    return ('x' + name[1:]) if re.fullmatch(r'w[0-9]+', name) else name

def target(operands):
    return int(re.search(r'0x([a-f0-9]{16})\b', operands)[1], 16)

scope_receipts = []
for name, info in windows.items():
    assert name in ('<dross::memory::Memory>::read', '<dross::memory::Memory>::write',
                    '<dross::memory::Memory>::copy_from') or (
                        'audio_cutoff::gate::Gate<' in name and '>>::with_lock::' in name), name
    insts = {pc: (op, args) for pc, op, args in functions[name]['instructions']}
    for site in info['f_clear_sites']:
        opening = int(site, 16)
        todo = [(opening + 4, {})]
        seen = set()
        closes = set()
        calls = set()
        visited = set()
        while todo:
            pc, constants = todo.pop()
            key = (pc, tuple(sorted(constants.items())))
            if key in seen:
                continue
            seen.add(key)
            assert len(seen) < 10000, (name, 'open-F walk did not close')
            assert pc in insts, (name, hex(pc), 'escaped containing function with F open')
            op, operands = insts[pc]
            code = operands.split('//')[0].strip()
            visited.add(pc)
            assert not (re.match(r'sp,', code) and op in ('sub', 'add', 'mov', 'and')), (name, hex(pc), op, code)
            assert not re.search(r'\[sp[^\]]*\]!|\[sp\],', code), (name, hex(pc), op, code)
            assert not fp_register.search(code) and not op.startswith('f'), (name, hex(pc), op, code)
            if op == 'msr':
                assert code == 'DAIFSet, #0x1', (name, hex(pc), code)
                closes.add(pc)
                continue
            assert op not in ('ret', 'eret', 'br', 'blr', 'braa', 'brab', 'blraa', 'blrab'), (name, hex(pc), op)
            if op == 'bl':
                at = target(code)
                assert at in leaf_addresses, (name, hex(pc), code)
                calls.add(leaf_addresses[at])
                constants = {r: v for r, v in constants.items() if re.fullmatch(r'x(?:19|2[0-9])', r)}
            elif op == 'b':
                todo.append((target(code), constants.copy()))
                continue
            elif op.startswith('b.'):
                todo.append((target(code), constants.copy()))
            elif op in ('cbz', 'cbnz', 'tbz', 'tbnz'):
                pieces = [v.strip() for v in code.split(',')]
                reg = register(pieces[0])
                value = constants.get(reg)
                taken = None
                if value is not None:
                    if op in ('cbz', 'cbnz'):
                        taken = (value == 0) == (op == 'cbz')
                    else:
                        bit = int(pieces[1].lstrip('#'), 0)
                        taken = ((value >> bit) & 1 == 0) == (op == 'tbz')
                if taken is not False:
                    todo.append((target(code), constants.copy()))
                if taken is True:
                    continue
            else:
                # Only known scalar MOV immediates create constants. Any other
                # destination write invalidates a possible boolean fact.
                pieces = [v.strip() for v in code.split(',')]
                dest = register(pieces[0])
                if op == 'mov' and re.fullmatch(r'x[0-9]+', dest) and len(pieces) == 2:
                    if pieces[1].startswith('#'):
                        constants[dest] = int(pieces[1][1:].split()[0], 0)
                    elif pieces[1] in ('wzr', 'xzr'):
                        constants[dest] = 0
                    else:
                        constants.pop(dest, None)
                elif re.fullmatch(r'x[0-9]+', dest) and op not in ('cmp', 'cmn', 'tst', 'str', 'stp'):
                    constants.pop(dest, None)
            todo.append((pc + 4, constants.copy()))
        assert closes, (name, 'no remask')
        scope_receipts.append({'function': name, 'opening': site,
                               'remask_sites': [hex(v) for v in sorted(closes)],
                               'calls_under_open_f': sorted(calls),
                               'visited_pcs': [hex(v) for v in sorted(visited)],
                               'positive_stack_descent_bytes': 0,
                               'guard_sp_and_bounds_read': [x for x in functions[name]['instructions']
                                   if x[1] == 'mov' and x[2].endswith(', sp') or x[1] == 'ldp' and '#0x20]' in x[2]],
                               'guard_floor_additions': [x for x in functions[name]['instructions']
                                   if x[1] == 'add' and x[2].endswith(', #0x310')],
                               'guard_overflow_checks': [x for x in functions[name]['instructions']
                                   if x[1] == 'cmn' and x[2].endswith(', #0x311')]})
        assert scope_receipts[-1]['guard_sp_and_bounds_read']
        assert scope_receipts[-1]['guard_floor_additions']
        assert scope_receipts[-1]['guard_overflow_checks']
assert len(scope_receipts) == 7, scope_receipts
result['guarded_scope_cfg'] = scope_receipts
result['zero_stack_leaf_bodies'] = leaves
result['all_emitted_f_only_openings_covered'] = 7
result['stack']['scope_guard_bytes'] = 784
result['stack']['maximum_f_open_descendant_descent'] = 0
result['stack']['scope_guard_closes_returning_urgent_admission_gap'] = True
result['stack']['whole_kernel_or_native_headroom_established'] = False
result['stack']['reason'] = 'All seven checked scopes have zero positive stack descent until F remask; callbacks and page lookup stay masked. This is a source/ELF-specific returning-path admission result, not native execution, fault-stack or whole-kernel protection proof.'
result['outer_supply_indirect_is_f_masked'] = True
result['scope'] = 'Guarded successor static admission/code-generation audit of CPU-qualified A64-softfloat ELF; no native execution/high/physical timing.'
(evidence / 'audit.json').write_text(json.dumps(result, indent=2) + '\n')
(evidence / 'leaf-functions.txt').write_text('\n\n'.join(functions[n]['text'] for n in leaves))
print(json.dumps({'all_f_openings': len(scope_receipts), 'descendant_stack_delta': 0,
                  'scope_guard': 784, 'urgent_peak': 784, 'all_scope_paths_remask': True}, indent=2))

# Derive the peak from all included edges and validated per-function frames.
def peak(role, ancestors=()):
    assert role not in ancestors, (role, ancestors)
    frame = report[role]['metadata_max_frame']
    if role == 'udiv':
        frame = 48
    elif role == 'u128_div_rem':
        frame = 0
    assert frame is not None, role
    maximum = frame
    for edge in edges:
        if edge['from'] != role or edge['classification'] != 'included':
            continue
        child = peak(edge['role'], ancestors + (role,))
        live = 0 if edge['kind'] == 'tail' else frame
        maximum = max(maximum, live + child)
    return maximum
assert 288 + peak('trap') == 784
result['stack']['graph_derived_entry_plus_peak'] = 288 + peak('trap')
result['metadata_local_ID_normalization'] = 'Only .llvm decimal label IDs differ between metadata-source and final-source symbols; all PT_LOAD bytes and normalized disassembly are identical.'
(evidence / 'audit.json').write_text(json.dumps(result, indent=2) + '\n')
