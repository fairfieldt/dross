#!/usr/bin/env python3
"""Root-only offline technical filter for the saved DCP handoff; no device I/O."""
import argparse
import hashlib
import json
from pathlib import Path
import struct

import dcp_handoff as handoff
from dcp_resources import PIN

MAX_OUTPUT = 65536
AIC_FIELDS = ('compatible', '#interrupt-cells', 'aic-iack-offset',
              'extint-baseaddress', 'cap0-offset', 'maxnumirq-offset')


def property_record(props, key):
    value = props.get(key)
    if value is None:
        return {'present': False}
    handoff.require(type(value) is bytes and len(value) <= 4096, 'sidecar-property-bound')
    return {'present': True, 'byte_offset': 0, 'hex': value.hex()}


def filtered(nodes, description, snapshot_sha256, session_reference=None, bootargs_raw=None):
    handoff.require(nodes.get('/', {}).get('model') == b'Mac14,2\0' and
                    nodes['/'].get('target-type') == b'J413\0', 'sidecar-board')
    handoff.require(type(snapshot_sha256) is str and len(snapshot_sha256) == 64 and
                    all(c in '0123456789abcdef' for c in snapshot_sha256), 'sidecar-identity')
    selected = [p for p in ('/arm-io/dcp', '/arm-io/dcp0') if p in nodes]
    handoff.require(len(selected) == 1, 'sidecar-dcp-selection')
    dcp = selected[0]
    darts = [p for p in ('/arm-io/dart-dcp', '/arm-io/dart-dcp0', '/arm-io/dart-disp0')
             if p in nodes]
    ordinals = {p: i for i, p in enumerate(nodes)}

    def children(path):
        return [p for p in nodes if p != '/' and p.rsplit('/', 1)[0] == path]

    references = []
    for path in [dcp, *darts]:
        props = nodes[path]
        raw = props.get('interrupt-parent')
        if raw is None:
            continue
        handoff.require(len(raw) == 4, 'sidecar-parent-layout')
        matches = [{'path': p, 'global_node_ordinal': ordinals[p]}
                   for p, values in nodes.items() if values.get('AAPL,phandle') == raw]
        references.append({'node': path, 'property': 'interrupt-parent', 'byte_offset': 0,
                           'raw_hex': raw.hex(), 'global_match_count': len(matches),
                           'matches': matches, 'raw_interrupts': property_record(props, 'interrupts')})
    controllers = [{'path': p, 'global_node_ordinal': ordinals[p],
                    'properties': {k: property_record(nodes[p], k) for k in AIC_FIELDS}}
                   for p in ('/arm-io/aic', '/arm-io/interrupt-controller') if p in nodes]
    mappers = []
    for path in darts:
        ordered = children(path)
        child = ordered[0] if ordered else None
        mappers.append({'path': path, 'properties': {k: property_record(nodes[path], k)
                        for k in ('compatible', 'vm-base')}, 'ordered_child_count': len(ordered),
                        'first_child': None if child is None else {
                            'path': child, 'child_ordinal': 0,
                            'global_node_ordinal': ordinals[child],
                            'raw_reg_or_sid': property_record(nodes[child], 'reg')}})
    ordered = children(dcp)
    nub = ordered[0] if ordered else None
    asc_child = None if nub is None else {'path': nub, 'child_ordinal': 0,
                  'global_node_ordinal': ordinals[nub],
                  'segment_ranges': property_record(nodes[nub], 'segment-ranges')}

    # Pinned pmgr.c's packed48-byte device layout and first-two-id1 selection.
    # Keep row bytes/ordinals; these are not live state or permission to write.
    pmgr = nodes.get('/arm-io/pmgr', {})
    raw_devices = pmgr.get('devices', b'')
    handoff.require(len(raw_devices) % 48 == 0, 'sidecar-pmgr-record-layout')
    records = [raw_devices[i:i+48] for i in range(0, len(raw_devices), 48)]
    u8_ids = len(records) >= 2 and records[0][3] != records[1][3]
    by_id = {}
    for i, row in enumerate(records if len(records) >= 2 else []):
        device = row[3] if u8_ids else struct.unpack_from('<H', row, 26)[0]
        by_id.setdefault(device, []).append(i)
    gates = []
    for path in [dcp, *darts]:
        raw = nodes[path].get('clock-gates')
        if raw is None:
            continue
        handoff.require(raw and len(raw) % 4 == 0, 'sidecar-clock-gate-layout')
        for offset in range(0, len(raw), 4):
            value = struct.unpack_from('<I', raw, offset)[0]
            gates.append({'node': path, 'byte_offset': offset, 'raw_id': value,
                          'device_id': value & 0xffff, 'die_id': value >> 28,
                          'uninterpreted_bits': value & 0x0fff0000})
    use_groups = not pmgr.get('ps-regs')
    ps_key = 'ps-groups' if use_groups else 'ps-regs'
    ps = pmgr.get(ps_key, b'')
    handoff.require(len(ps) % 12 == 0, 'sidecar-pmgr-ps-layout')
    pending = [g['device_id'] for g in gates]
    visited, retained, ps_indices, unresolved = set(), {}, set(), []
    while pending:
        device = pending.pop()
        if device in visited:
            continue
        visited.add(device)
        matches = by_id.get(device, [])
        if len(matches) != 1:
            unresolved.append({'device_id': device, 'matching_record_ordinals': matches})
        for index in matches:
            row = records[index]
            parents = list(row[4:6]) if u8_ids else list(struct.unpack_from('<HH', row, 4))
            ps_index = row[19] if use_groups else row[11]
            ps_indices.add(ps_index)
            retained[index] = {'record_ordinal': index, 'byte_offset': index * 48,
                               'raw48_hex': row.hex(), 'device_id': device,
                               'parent_ids': parents, 'ps_index': ps_index}
            pending.extend(parent for parent in parents if parent)
    power = {'node': '/arm-io/pmgr', 'device_record_count': len(records),
             'source_profile': 'cf37927d-pmgr.c-packed48',
             'id_selection_evidence_complete': len(records) >= 2,
             'selected_id_width': (8 if u8_ids else 16) if len(records) >= 2 else None,
             'first_two_id1_evidence': [{'record_ordinal': i, 'byte_offset': i*48+3,
                                       'raw_hex': row[3:4].hex()}
                                      for i, row in enumerate(records[:2])],
             'clock_gate_requests': gates, 'records': [retained[i] for i in sorted(retained)],
             'ps_regs_present_and_nonempty': bool(pmgr.get('ps-regs')),
             'ps_groups_present_and_nonempty': bool(pmgr.get('ps-groups')),
             'selected_ps_property': ps_key, 'ps_rows': [
                 {'row_ordinal': i, 'byte_offset': i*12, 'raw12_hex': ps[i*12:i*12+12].hex(),
                  'present': i*12+12 <= len(ps)} for i in sorted(ps_indices)],
             'unresolved_device_matches': unresolved,
             'cycles_and_live_power_qualified': False, 'power_operation_allowed': False}
    boot = description['boot']
    boot_source = None
    if bootargs_raw is not None:
        handoff.require(type(bootargs_raw) is bytes and len(bootargs_raw) in handoff.BOOT_SIZES.values(),
                        'sidecar-bootargs-size')
        revision = struct.unpack_from('<H', bootargs_raw)[0]
        checked = handoff.boot_metadata(bootargs_raw, revision, [(0x800000000, 0xe00000000)])
        handoff.require(checked == boot, 'sidecar-bootargs-description')
        boot_source = {'revision': revision, 'file_bytes': len(bootargs_raw),
                       'file_sha256': hashlib.sha256(bootargs_raw).hexdigest(),
                       'fields': {name: {'byte_offset': offset, 'hex': bootargs_raw[offset:offset+8].hex()}
                                  for name, offset in [('physical_base', 16), ('memory_size', 24),
                                                       ('actual_memory_size', len(bootargs_raw)-8)]},
                       'derivation': 'base=physical_base&~0xffffffff; bytes=actual_memory_size or memory_size+physical_base-base',
                       'collector_allowlist': [[0x800000000, 0xe00000000]]}
    raw_carveouts = []
    for region in description['carveouts']:
        key = 'region-id-'+str(region['region_id'])
        value = nodes.get('/chosen/carveout-memory-map', {}).get(key)
        handoff.require(type(value) is bytes and len(value) == 16 and
                        struct.unpack('<QQ', value) == (region['physical'], region['bytes']),
                        'sidecar-carveout-description')
        raw_carveouts.append({'region_id': region['region_id'], 'node': '/chosen/carveout-memory-map',
                             'property': key, 'byte_offset': 0, 'raw16_hex': value.hex()})
    backing = {'carveouts': description['carveouts'], 'segments': description['segments'],
               'bootargs_ram_envelope': boot.get('ram'), 'bootargs_ram_source': boot_source,
               'raw_carveout_properties': raw_carveouts,
               'bootargs_framebuffer': description['boot']['framebuffer'],
               'vram_reg': property_record(nodes.get('/vram', {}), 'reg'),
               'vram_external_property_present': 'external' in nodes.get('/vram', {}),
               'carveout_property_locations': [
                   {'region_id': v['region_id'], 'node': '/chosen/carveout-memory-map',
                    'property': 'region-id-'+str(v['region_id']), 'byte_offset': 0}
                   for v in description['carveouts']],
               'active_firmware_callback_actor': None, 'live_custody_qualified': False,
               'DCP_DISP_piodma_live_mappings_qualified': False}
    result = {'schema': 2, 'kind': 'dcp-offline-technical-sidecar', 'm1n1_revision': PIN,
              'claimed_historical_snapshot_sha256': snapshot_sha256,
              'session_reference': session_reference, 'authority': [], 'ownership_open': False,
              'runtime_usable': False, 'current_live_state': False,
              'interrupt_parent_global_lookup': references, 'controllers': controllers,
              'interrupt_index_roles_qualified': False, 'live_AIC_capacity_or_routing_qualified': False,
              'mappers': mappers, 'asc_ordered_first_child': asc_child, 'pmgr': power,
              'backing': backing, 'release_policy': 'retain-uncertain-backing-no-implicit-reclaim'}
    handoff.require(len((json.dumps(result, indent=2)+'\n').encode()) <= MAX_OUTPUT, 'sidecar-output-bound')
    return result


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ('adt', 'bootargs', 'session-receipt', 'private-out'):
        p.add_argument('--'+name, type=Path, required=True)
    a = p.parse_args()
    try:
        from dcp_native_capture import bounded_file, private_json
        adt = bounded_file(a.adt, handoff.MAX_TREE)
        boot = bounded_file(a.bootargs, max(handoff.BOOT_SIZES.values()))
        session = bounded_file(a.session_receipt, 65536)
        metadata = handoff.boot_metadata(boot, struct.unpack_from('<H', boot)[0],
                                         [(0x800000000, 0xe00000000)])
        description = handoff.describe(metadata, adt)
        result = filtered(handoff.parse_adt(adt), description, hashlib.sha256(adt).hexdigest(),
                          {'path': str(a.session_receipt.resolve()),
                           'sha256': hashlib.sha256(session).hexdigest(),
                           'claim': 'historical-session-reference-not-live-custody'}, boot)
        a.private_out.mkdir(mode=0o700)
        private_json(a.private_out/'sidecar.json', result)
        print(json.dumps({'sidecar': 'written', 'ownership_open': False, 'runtime_usable': False}))
        return 0
    except Exception:
        print(json.dumps({'sidecar': 'rejected', 'ownership_open': False, 'runtime_usable': False}))
        return 1


if __name__ == '__main__':
    raise SystemExit(main())
