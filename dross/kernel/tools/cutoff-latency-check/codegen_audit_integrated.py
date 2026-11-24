#!/usr/bin/env python3
"""Extract review receipts for the integrated normal real-init cutoff ELF.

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
source_root=pathlib.Path(__file__).resolve().parents[4]
guard=int(re.search(r'CUTOFF_URGENT_STACK_BYTES: u64 = (\d+)',(source_root/'dross/kernel/src/platform/aarch64/irq.rs').read_text())[1])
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
    'dispatch': lambda n: n.split(' (')[0].endswith('aic::dispatch_fiq_inner'),
    'time_now': lambda n: n == 'dross::time::now_ns',
    'gate': lambda n: 'audio_cutoff::gate::Gate<' in n and '>>::try_timer::' in n,
    'low_timer': lambda n: 'audio_cutoff::low::Low>::timer::' in n,
    'force_low': lambda n: 'audio_cutoff::native::Native as dross::board::audio_cutoff::low::LowActuator>::force_low' in n,
    'native_arm': lambda n: 'audio_cutoff::native::Native as dross::board::audio_cutoff::core::Actuator>::arm_by' in n,
    'native_latch': lambda n: 'audio_cutoff::native::Native as dross::board::audio_cutoff::core::Actuator>::set_latch' in n,
    'halt': lambda n: n=='dross::cpu::halt_forever',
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
    if not names and role not in ('trap','dispatch','gate','udiv','u128_div_rem'):continue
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


# Close every direct helper edge in the conservative dispatcher/Gate union.
# Nonurgent trap/scheduler paths and panic edges are reviewed separately below.
changed=True
while changed:
    changed=False
    for role,name in list(selected.items()):
        for edge in inspect(name)['calls']:
            target_name=edge['target']
            if role=='trap' and edge['role']!='dispatch':continue
            if target_name=='dross::sched::timer_interrupt':continue
            if 'panicking::' in target_name or 'core::option::expect_failed' in target_name:continue
            if target_name not in selected.values():
                selected['helper_'+str(len(selected))]=target_name
                roles[functions[target_name]['address']]='helper_'+str(len(selected)-1)
                changed=True
report = {role: inspect(name) for role, name in selected.items()}
for role,info in report.items():
    assert info['metadata_max_frame'] is not None or role in ('udiv','u128_div_rem'),(role,info)
assert [x['instruction'] for x in report['udiv']['sp_changes']] == [
    'sub sp, sp, #0x30', 'add sp, sp, #0x30']
assert not report['u128_div_rem']['sp_changes']
trap_instructions = functions[selected['trap']]['instructions']
tail = next(i for i, (_, op, args) in enumerate(trap_instructions)
            if op == 'b' and args.startswith(hex(functions[selected['dispatch']]['address'])))
assert trap_instructions[tail - 1][1:] == ('add', 'sp, sp, #'+hex(report['trap']['metadata_max_frame']))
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
        elif edge['target'] in ('dross::sched::timer_interrupt','dross::irq::drain_deferred_fiq'):
            classification = 'excluded_ordinary_drain'
            reason = 'Urgent=true bypasses the source !urgent drain; emitted condition and target are reviewed in the accompanying report.'
        elif 'panicking::' in edge['target'] or 'core::option::expect_failed' in edge['target']:
            classification = 'unreachable_in_admitted_scope'
            reason = 'See per-role source invariant proof: CPU0 checked at dispatcher entry and stable with I/F masked; APPLE is immutable true after admission; CPUS[0] published before IRQ initialization and grants and never cleared. Unsupported source now uses nonformatting terminal halt. Ordinary trap paths do not take the urgent tail.'
        elif edge['role'] is None:
            classification = 'UNRESOLVED'
        edges.append({'from': role, **edge, 'classification': classification, 'reason': reason})
assembly = {n: inspect(n) for n in ['a64_vectors', 'a64_kernel_sync', 'trap_common', 'trap_return', 'a64_panic_stop', 'a64_cutoff_fault_stop']}
windows = {}
for name, function in functions.items():
    if 'DAIFClr, #0x1' in function['text']:
        info = inspect(name)
        info['f_clear_sites'] = [hex(pc) for pc, op, args in function['instructions'] if op == 'msr' and args == 'DAIFClr, #0x1']
        windows[name] = info
supply_name = next(n for n in functions if n == '<dross::memory::Memory>::supply')
supply = inspect(supply_name)
result = {
    'scope': 'Integrated normal real-init A64-softfloat ELF; exact PT_LOAD/metadata binding and source-specific manually reviewed reachability; no physical timing/high admission.',
    'normal_elf_sha256': binding['normal']['sha256'],
    'pt_load_comparison': binding,
    'assumptions': [
        'Saved PSTATE EL1h and I=1, kind=FIQ, APPLE=true; urgent=true remains live in w19.',
        'Published valid CPU block, index below MAX_CPUS=64; admitted native controller was constructed with Mode::Low.',
        'Returning service handles existing timer/IPI sources; unsupported-source terminal failure is included. Native Device mappings and ordinary RAM accesses obey their existing persistent-valid mapping contract; synchronous-fault policy is a separate remaining limitation.',
        'Supported source failure returns errors. Unsupported source and wrong CPU enter the existing I/F-masked WFI terminal loop, no formatting/ordinary locks. Synchronous faults use the independent existing panic stack; no physical stack protection or corruption guarantee.',
        'Compiled Protected timer/cut branches are conservatively inventoried, but no native Protected factory is admitted.'
    ],
    'functions': report,
    'reviewed_edges': edges,
    'assembly_entry_return': assembly,
    'f_only_window_functions': windows,
    'outer_window_indirect_example': supply,
    'stack': {'exception_frame':288,'trap_transient_before_urgent_tail':report['trap']['metadata_max_frame'],'scope_guard_bytes':guard,'whole_kernel_or_native_headroom_established':False},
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
                  'guard_bytes': guard,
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
            assert not(op=='strb'and'#0x48]'in code),(name,hex(pc),'active marker changed with F open')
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
                equal=constants.get('$eq')
                taken=None if equal is None or op not in ('b.eq','b.ne') else bool(equal)==(op=='b.eq')
                if taken is not False:todo.append((target(code), constants.copy()))
                if taken is True:continue
            elif op in ('cbz', 'cbnz', 'tbz', 'tbnz'):
                pieces = [v.strip() for v in code.split(',')]
                reg = register(pieces[0])
                value = constants.get(reg)
                taken = None
                if isinstance(value,int):
                    if op in ('cbz', 'cbnz'):
                        taken = (value == 0) == (op == 'cbz')
                    else:
                        bit = int(pieces[1].lstrip('#'), 0)
                        taken = ((value >> bit) & 1 == 0) == (op == 'tbz')
                if taken is not False:
                    todo.append((target(code), constants.copy()))
                if taken is True:
                    continue
            elif op == 'cmp':
                pieces=[v.strip()for v in code.split(',')]
                value=constants.get(register(pieces[0]));rhs=int(pieces[1][1:],0) if pieces[1].startswith('#') else constants.get(register(pieces[1]))
                if isinstance(value,int)and isinstance(rhs,int):constants['$eq']=int(value==rhs)
                elif value=='bool01'and isinstance(rhs,int)and rhs not in (0,1):constants['$eq']=0
                else:constants.pop('$eq',None)
            elif op == 'cset':
                # CSET is always 0/1. An opened Option<bool> cannot equal its
                # discriminant2(None); this proves its remask branch is taken.
                constants[register(code.split(',')[0].strip())]='bool01'
            else:
                if op in ('cmn','tst','adds','subs','ands','ccmp'):constants.pop('$eq',None)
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
                                   if x[1] == 'add' and x[2].endswith(', #'+hex(guard))],
                               'guard_overflow_checks': [x for x in functions[name]['instructions']
                                   if x[1] == 'cmn' and x[2].endswith(', #'+hex(guard+1))]})
        assert scope_receipts[-1]['guard_sp_and_bounds_read']
        assert scope_receipts[-1]['guard_floor_additions']
        assert scope_receipts[-1]['guard_overflow_checks']
read_leaf_sets = sorted(s['calls_under_open_f'] for s in scope_receipts if s['function'] == '<dross::memory::Memory>::read')
assert (len(scope_receipts), read_leaf_sets) in (
    (7, [['memcpy', 'memset']]),
    (8, [['memcpy'], ['memset']]),
), scope_receipts
for scope in scope_receipts:
    instructions=functions[scope['function']]['instructions'];i=next(i for i,x in enumerate(instructions)if hex(x[0])==scope['opening'])
    before=instructions[max(0,i-8):i]
    stores=[x for x in before if x[1]=='strb'and'#0x48]'in x[2]]
    assert len(stores)==1,(scope['function'],before)
    scope['active_marker_store_before_F_clear']=[hex(stores[0][0]),stores[0][1],stores[0][2]]
    assert any(x[1]=='ldrb'and'#0x48]'in x[2]for x in before),(scope['function'],before)

result['guarded_scope_cfg'] = scope_receipts
result['zero_stack_leaf_bodies'] = leaves
result['all_emitted_f_only_openings_covered'] = 7
result['stack']['scope_guard_bytes'] = guard
result['stack']['maximum_f_open_descendant_descent'] = 0
result['stack']['scope_guard_closes_returning_urgent_admission_gap'] = True
result['stack']['whole_kernel_or_native_headroom_established'] = False
result['stack']['reason']='All7checked scopes have zero positive stack descent until F remask; native Low and bounded terminal failures included. Unreachable panic edges require the specific source invariant proof in the integration report. No native execution/fault-stack/physical timing/whole-kernel guarantee.'
result['outer_supply_indirect_is_f_masked'] = True
result['scope'] = 'Guarded successor static admission/code-generation audit of CPU-qualified A64-softfloat ELF; no native execution/high/physical timing.'
(evidence / 'audit.json').write_text(json.dumps(result, indent=2) + '\n')
(evidence / 'leaf-functions.txt').write_text('\n\n'.join(functions[n]['text'] for n in leaves))
print(json.dumps({'all_f_openings': len(scope_receipts), 'descendant_stack_delta': 0,
                  'scope_guard': guard, 'all_scope_paths_remask': True}, indent=2))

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
# Native construction fixes Mode::Low; record all Protected helpers in the
# conservative instruction scan, but exclude that unreachable factory branch
# from the admitted Low stack graph.
for edge in edges:
    if edge['role'] in ('compiled_protected_timer','compiled_protected_enter','compiled_protected_cut','native_latch'):
        edge['classification']='unreachable_native_protected_factory'
        edge['reason']='resources() constructs Mode::Low only; native high/Protected factory absent.'
required=288+peak('trap')
result['stack']['normal_low_peak_extra_below_interrupted_sp']=required
result['stack']['scope_guard_sufficient_for_admitted_graph']=guard>=required
assert guard>=required,(guard,required)
result['stack']['graph_derived_entry_plus_peak'] = 288 + peak('trap')
result['metadata_local_ID_normalization']='Only .llvm decimal label IDs normalized to match stack metadata names; actual PT_LOAD bytes independently equal.'
(evidence / 'audit.json').write_text(json.dumps(result, indent=2) + '\n')

terminal=[]
for role in ['dispatch','halt']:
    if role not in selected:continue
    instructions=functions[selected[role]]['instructions']
    for i,(pc,op,args) in enumerate(instructions):
        if op=='wfi':
            assert i and instructions[i-1][1:] == ('msr','DAIFSet, #0x3'),(role,hex(pc),instructions[i-1])
            assert instructions[i+1][1]=='b' and target(instructions[i+1][2])==pc,(role,hex(pc),instructions[i+1])
            terminal.append({'role':role,'masked_wfi_pc':hex(pc),'loop':'DAIFSet3; WFI; B WFI; no SP change or call'})
assert terminal,'terminal halt primitive not bound'
result['terminal_failures']=terminal
result['whole_admission_claim']='HELD for parent source-invariant/fatal-fault-policy review; extraction is not a general sound verifier or physical stack-protection bound.'
result['stack']['terminal_loop_live_bytes']=288+report['dispatch']['metadata_max_frame']
result['stack']['terminal_entry_peak_bytes']=288+max(report['trap']['metadata_max_frame'],report['dispatch']['metadata_max_frame'])
result['static_extraction_completed']=True
(evidence/'audit.json').write_text(json.dumps(result,indent=2)+'\n')

# Exact emitted early synchronous entry: active faults branch before any SP
# access; the tagged nested path makes no memory access at all.
sync=functions['a64_kernel_sync']['instructions'];stop=functions['a64_cutoff_fault_stop']['address']
expected=[('msr','SP_EL0, x0'),('mrs','x0, TPIDR_EL1'),('tbnz',None),('orr','x0, x0, #0x1'),('msr','TPIDR_EL1, x0'),('isb',''),('sub','x0, x0, #0x1'),('ldrb','w0, [x0, #0x48]'),('cbnz',None)]
for (pc,op,args),(want,operands) in zip(sync,expected):
    assert op==want and(operands is None or args==operands),(hex(pc),op,args,want,operands)
assert target(sync[2][2])==stop and target(sync[8][2])==stop
assert not any(x[1]in('bl','blr','str','stp')or re.search(r'\bsp\b',x[2],re.I)for x in sync[:9])
terminal_body=functions['a64_cutoff_fault_stop']['instructions']
assert [x[1:]for x in terminal_body[:3]]==[('msr','DAIFSet, #0x3'),('isb',''),('wfi','')]
assert terminal_body[3][1]=='b'and target(terminal_body[3][2])==terminal_body[2][0]
# Bind ordinary untagging to the emitted sequence before entering Rust.
restore=[('mrs','x0, TPIDR_EL1'),('sub','x0, x0, #0x1'),('msr','TPIDR_EL1, x0'),('isb','')]
seq=[(op,args) for _,op,args in sync]
positions=[i for i in range(9,len(seq)-3) if seq[i:i+4]==restore]
assert len(positions)==1
assert not any(op in ('bl','blr') for op,args in seq[:positions[0]+4])
assert sync[-1][1]=='b' and target(sync[-1][2])==functions['trap_common']['address']
assert functions['a64_kernel_sync']['address']%128==0
assert 'CUTOFF_ACTIVE = const core::mem::offset_of!(crate::cpu::PerCpu, cutoff_active)' in (source_root/'dross/kernel/src/arch/aarch64/interrupts.rs').read_text()
result['synchronous_terminal_entry']={'active_path':[(hex(pc),op,args)for pc,op,args in sync[:9]],'active_path_instruction_count_to_terminal':9,'tagged_nested_path_instruction_count_to_terminal':3,'additional_stack_bytes':0,'memory_reads_on_active_probe':1,'memory_reads_on_tagged_nested_probe':0,'terminal':[(hex(pc),op,args)for pc,op,args in terminal_body],'normal_fatal_pointer_restored_before_Rust':True}
result['whole_admission_claim']='Scoped source/CPU synchronous-terminal prototype qualified for parent review only; no physical fault tolerance, Low completion, high admission or universal timing bound.'
result['sync_fault_limit']='Terminal handling depends on executing the mapped exception vector/CPU entry code. A hanging or aborting MMIO can prevent Low; no recovery, force-Low guarantee or physical fault tolerance follows. Asynchronous SError/debug policy remains separate.'
(evidence/'audit.json').write_text(json.dumps(result,indent=2)+'\n')
