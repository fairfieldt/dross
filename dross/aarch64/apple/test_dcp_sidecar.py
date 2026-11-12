"""Synthetic metadata only; no private snapshots, device imports or MMIO."""
import copy
import json
import struct
import unittest

import dcp_handoff
import dcp_sidecar as m


def row(device, parents=(0, 0), ps=0, id1=0):
    data = bytearray(48)
    data[3] = id1
    struct.pack_into('<HH', data, 4, *parents)
    data[11] = ps
    struct.pack_into('<H', data, 26, device)
    data[32:42] = b'DISP0_CPU0'
    return bytes(data)


def fixture():
    nodes = {
        '/': {'model': b'Mac14,2\0', 'target-type': b'J413\0',
              'serial-number': b'PRIVATE_IDENTIFIER'},
        '/arm-io': {},
        '/arm-io/aic': {'AAPL,phandle': struct.pack('<I', 17), 'compatible': b'aic,2\0',
                        '#interrupt-cells': struct.pack('<I', 1), 'aic-iack-offset': struct.pack('<I', 0xc000)},
        '/arm-io/dcp': {'interrupt-parent': struct.pack('<I', 17),
                        'interrupts': struct.pack('<II', 12, 13), 'clock-gates': struct.pack('<I', 303)},
        '/arm-io/dcp/iop-dcp-nub': {'segment-ranges': bytes(32), 'calibration': b'PRIVATE_CALIBRATION'},
        '/arm-io/dart-dcp': {'compatible': b'dart,t8110\0', 'vm-base': bytes(8)},
        '/arm-io/dart-dcp/mapper': {'reg': struct.pack('<I', 5)},
        '/arm-io/dart-disp0': {},
        '/arm-io/pmgr': {'devices': row(301, ps=0)+row(302, ps=1)+row(303, (301, 302), ps=2),
                         'ps-regs': bytes(36)},
        '/vram': {'reg': bytes(16), 'secret': b'PRIVATE_VRAM'},
    }
    description = {'carveouts': [], 'segments': [], 'boot': {'framebuffer': {'bounded_in_ram': True}}}
    return nodes, description


class Sidecar(unittest.TestCase):
    def build(self, nodes=None, description=None):
        a, b = fixture()
        return m.filtered(nodes if nodes is not None else a,
                          description if description is not None else b, 'a'*64)

    def test_filter_is_private_bounded_and_confers_no_authority(self):
        value = self.build()
        text = json.dumps(value)
        self.assertNotIn('PRIVATE_', text)
        self.assertNotIn('serial-number', text)
        self.assertLessEqual(len(text.encode()), m.MAX_OUTPUT)
        for key in ('ownership_open', 'runtime_usable', 'current_live_state',
                    'interrupt_index_roles_qualified', 'live_AIC_capacity_or_routing_qualified'):
            self.assertFalse(value[key])
        self.assertEqual(value['authority'], [])
        self.assertIsNone(value['backing']['active_firmware_callback_actor'])

    def test_lookup_is_global_and_does_not_guess_roles(self):
        nodes, _ = fixture()
        nodes['/unrelated-target'] = {'AAPL,phandle': struct.pack('<I', 17), 'secret': b'PRIVATE_EXTRA'}
        value = self.build(nodes)
        ref = value['interrupt_parent_global_lookup'][0]
        self.assertEqual(ref['global_match_count'], 2)
        self.assertEqual([v['path'] for v in ref['matches']], ['/arm-io/aic', '/unrelated-target'])
        self.assertFalse(value['interrupt_index_roles_qualified'])

    def test_mapper_first_child_and_missing_values_remain_evidence(self):
        nodes, _ = fixture()
        nodes['/arm-io/dart-dcp/second'] = {'reg': struct.pack('<I', 99)}
        value = self.build(nodes)
        first, second = value['mappers']
        self.assertEqual(first['first_child']['path'], '/arm-io/dart-dcp/mapper')
        self.assertEqual(first['first_child']['raw_reg_or_sid']['hex'], struct.pack('<I', 5).hex())
        self.assertEqual(first['ordered_child_count'], 2)
        self.assertIsNone(second['first_child'])
        self.assertEqual(second['properties']['compatible'], {'present': False})

    def test_pmgr_closure_retains_only_matched_rows_and_exact_locations(self):
        nodes, _ = fixture()
        nodes['/arm-io/pmgr']['devices'] += row(999, ps=3)
        value = self.build(nodes)['pmgr']
        self.assertEqual(value['selected_id_width'], 16)
        self.assertEqual([v['record_ordinal'] for v in value['records']], [0, 1, 2])
        self.assertEqual([v['byte_offset'] for v in value['records']], [0, 48, 96])
        self.assertEqual([v['row_ordinal'] for v in value['ps_rows']], [0, 1, 2])
        self.assertEqual(value['unresolved_device_matches'], [])
        self.assertFalse(value['power_operation_allowed'])

    def test_unknown_ids_cycles_and_missing_ps_rows_do_not_loop_or_become_proof(self):
        nodes, _ = fixture()
        nodes['/arm-io/pmgr']['devices'] = row(301, (303, 0))+row(302)+row(303, (301, 999), ps=7)
        value = self.build(nodes)['pmgr']
        self.assertEqual(value['unresolved_device_matches'], [{'device_id': 999, 'matching_record_ordinals': []}])
        self.assertFalse(value['cycles_and_live_power_qualified'])
        self.assertTrue(any(not v['present'] for v in value['ps_rows']))

    def test_missing_pmgr_selection_stays_unresolved(self):
        nodes, _ = fixture()
        del nodes['/arm-io/pmgr']['devices']
        value = self.build(nodes)['pmgr']
        self.assertIsNone(value['selected_id_width'])
        self.assertFalse(value['id_selection_evidence_complete'])
        self.assertEqual(value['records'], [])
        self.assertEqual(value['unresolved_device_matches'][0]['device_id'], 303)

    def test_bad_layout_board_and_output_overflow_refuse(self):
        for path, key, raw in [('/arm-io/dcp', 'clock-gates', b'x'),
                               ('/arm-io/pmgr', 'devices', b'x'),
                               ('/arm-io/pmgr', 'ps-regs', b'x'),
                               ('/arm-io/aic', 'compatible', bytes(4097)),
                               ('/', 'target-type', b'J999\0')]:
            nodes, _ = fixture()
            nodes[path][key] = raw
            with self.assertRaises(dcp_handoff.Invalid):
                self.build(nodes)
        nodes, _ = fixture()
        for i in range(1000):
            nodes['/duplicate-'+str(i)] = {'AAPL,phandle': struct.pack('<I', 17)}
        with self.assertRaises(dcp_handoff.Invalid):
            self.build(nodes)

    def test_inputs_are_unchanged(self):
        nodes, description = fixture()
        saved = copy.deepcopy((nodes, description))
        self.build(nodes, description)
        self.assertEqual((nodes, description), saved)

    def test_raw_carveout_binding_and_bootargs_provenance(self):
        nodes, description = fixture()
        raw = bytearray(736)
        struct.pack_into('<H', raw, 0, 2)
        base, size = 0x800000000, 0x100000
        struct.pack_into('<4Q', raw, 8, base, base, size, base+size)
        struct.pack_into('<QI', raw, 96, base+0x1000, 8)
        struct.pack_into('<Q', raw, 728, size)
        description['boot'] = dcp_handoff.boot_metadata(bytes(raw), 2, [(base, base+size)])
        value = struct.pack('<QQ', base+0x2000, 0x1000)
        nodes['/chosen/carveout-memory-map'] = {'region-id-49': value}
        description['carveouts'] = [{'region_id': 49, 'physical': base+0x2000, 'bytes': 0x1000}]
        result = m.filtered(nodes, description, 'a'*64, bootargs_raw=bytes(raw))
        self.assertEqual(result['schema'], 2)
        self.assertEqual(result['backing']['bootargs_ram_envelope'], [base, size])
        self.assertEqual(result['backing']['raw_carveout_properties'][0]['raw16_hex'], value.hex())
        self.assertEqual(result['backing']['bootargs_ram_source']['fields']['actual_memory_size']['byte_offset'], 728)
        changed = copy.deepcopy(description)
        changed['carveouts'][0]['bytes'] += 1
        with self.assertRaises(dcp_handoff.Invalid):
            m.filtered(nodes, changed, 'a'*64, bootargs_raw=bytes(raw))
        changed = copy.deepcopy(description)
        changed['boot']['ram'][1] += 1
        with self.assertRaises(dcp_handoff.Invalid):
            m.filtered(nodes, changed, 'a'*64, bootargs_raw=bytes(raw))


if __name__ == '__main__':
    unittest.main()
