"""CPU-only admission/fault/stop tests; no actual DART samples are fabricated."""
import unittest

from host_backend import Guard, Observer, PROFILE, Rejected, WINDOWS, geometry, read_plan


def group():
    raw = [0] * 113
    raw[0], raw[16], raw[32] = 0x100c106b, 0x443314e4, 0x5f7114e4
    raw[1], raw[17] = 2, 2
    # Raw invalid RID entries can have low bits set; do not normalize them.
    raw[50], raw[51] = 1, 2
    return tuple(raw)


class Model:
    def __init__(self, sids=256, version=0x0200):
        self.params = [14 << 24, (2 << 16) | (4 << 20), (42 << 24) | (32 << 16) | version,
                       (8 << 16) | sids]
        self.tick = 10
        self.reads, self.guard_count, self.events = [], 0, []
        self.fail_read = self.fail_guard = self.after_read_clock = None
        self.change_guard = self.change_param = None
        self.registers = {}

    def now(self):
        self.tick += 1
        return self.tick

    def guard(self, deadline):
        self.guard_count += 1
        self.events.append('guard')
        if self.guard_count == self.fail_guard:
            raise OSError('guard transport failure')
        guard = Guard(255, self.tick, False, (1, 1, 1, 1), group())
        return self.change_guard(guard) if self.change_guard else guard

    def read32(self, area, offset):
        self.reads.append((area, offset))
        self.events.append('read')
        if len(self.reads) == self.fail_read:
            raise OSError('MMIO read failure')
        if len(self.reads) == self.after_read_clock:
            self.tick = 1_000_000_000
        if area == 'dart' and offset < 16:
            value = self.params[offset // 4]
            if self.change_param and len(self.reads) > 4:
                value ^= 1
            return value
        return self.registers.get((area, offset), 0)


def observer():
    return Observer(PROFILE, 5, WINDOWS, 1, 9, 1_000_000_000, group())


class Tests(unittest.TestCase):
    def test_exact_profile_and_small_read_only_new_apertures(self):
        self.assertEqual(WINDOWS[-2:], (('dart0', 0x681008000, False), ('dart1', 0x681009000, False)))
        for profile, version, windows in [(PROFILE, 4, WINDOWS), ('old', 5, WINDOWS),
                                          (PROFILE, 5, WINDOWS[::-1]), (PROFILE, 5, WINDOWS[:-1])]:
            with self.assertRaises(Rejected):
                Observer(profile, version, windows, 1, 9, 100, group())
        widened = list(WINDOWS)
        widened[-1] = ('dart1', 0x681009000, True)
        with self.assertRaises(Rejected):
            Observer(PROFILE, 5, widened, 1, 9, 100, group())

    def test_every_sid_boundary_stays_in_two_pages(self):
        for count in (1, 31, 32, 33, 63, 64, 255, 256):
            hw = Model(count)
            result = observer().collect(hw)
            self.assertTrue(result.complete, result.error)
            tcr = [offset for area, offset in hw.reads if area == 'dart' and 0x1000 <= offset < 0x1400]
            ttbr = [offset for area, offset in hw.reads if area == 'dart' and 0x1400 <= offset < 0x1800]
            self.assertEqual(tcr, list(range(0x1000, 0x1000 + 4 * count, 4)))
            self.assertEqual(ttbr, list(range(0x1400, 0x1400 + 4 * count, 4)))
            self.assertTrue(all(offset < 0x2000 for area, offset in hw.reads if area == 'dart'))
            self.assertEqual(hw.guard_count, 2 * len(hw.reads) + 1)
            self.assertNotIn('write', hw.events)

    def test_new_error_bank_version_and_invalid_geometry_keep_parameters_only(self):
        for version in (0x0202, 0x0203, 0x0204, 0xffff):
            hw = Model(version=version)
            result = observer().collect(hw)
            self.assertFalse(result.complete)
            self.assertEqual(hw.reads, [('dart', offset) for offset in (0, 4, 8, 12)])
            self.assertEqual(len(result.values), 4)
        for which, value in ((0, 0xffffffff), (0, 12 << 24), (3, 0), (3, 257)):
            hw = Model()
            hw.params[which] = value
            result = observer().collect(hw)
            self.assertFalse(result.complete)
            self.assertEqual(len(hw.reads), 4)

    def test_all_mid_read_failures_and_post_load_timeouts_retain_without_late_access(self):
        baseline = Model()
        self.assertTrue(observer().collect(baseline).complete)
        for fail_at in range(1, len(baseline.reads) + 1):
            hw = Model()
            hw.fail_read = fail_at
            instance = observer()
            result = instance.collect(hw)
            self.assertFalse(result.complete)
            self.assertEqual(len(hw.reads), fail_at)
            self.assertEqual(len(result.values), fail_at - 1)
            self.assertEqual(result.custody, 'retained')
            self.assertFalse(instance.collect(hw).complete)
            self.assertEqual(len(hw.reads), fail_at)
        for fail_at in (1, 4, len(baseline.reads)):
            hw = Model()
            hw.after_read_clock = fail_at
            result = observer().collect(hw)
            self.assertFalse(result.complete)
            self.assertEqual(len(result.values), fail_at)
            self.assertEqual(len(hw.reads), fail_at)
            self.assertNotIn('write', hw.events)

    def test_regressing_clock_and_power_link_group_uncertainty_are_sticky(self):
        for change in (
            lambda g: Guard(0, g.pmgr_measured_ns, False, g.port, g.group),
            lambda g: Guard(255, g.pmgr_measured_ns, True, g.port, g.group),
            lambda g: Guard(255, 0, False, g.port, g.group),
            lambda g: Guard(255, g.pmgr_measured_ns, False, (1, 1, 1, 5), g.group),
            lambda g: Guard(255, g.pmgr_measured_ns, False, g.port, tuple([*g.group[:33], 4, *g.group[34:]])),
        ):
            hw = Model()
            hw.change_guard = change
            result = observer().collect(hw)
            self.assertFalse(result.complete)
            self.assertEqual(hw.reads, [])
        hw = Model()
        instance = observer()
        instance.last = 100
        self.assertFalse(instance.collect(hw).complete)
        self.assertEqual(hw.reads, [])

    def test_pre_post_and_final_guard_transport_loss_preserves_only_loaded_values(self):
        baseline = Model()
        self.assertTrue(observer().collect(baseline).complete)
        for guard_number in (1, 2, baseline.guard_count):
            hw = Model()
            hw.fail_guard = guard_number
            result = observer().collect(hw)
            self.assertFalse(result.complete)
            self.assertEqual(result.custody, 'retained')
            self.assertEqual(len(result.values), len(hw.reads))
            self.assertEqual(hw.guard_count, guard_number)
            self.assertNotIn('write', hw.events)

    def test_busy_fault_and_changed_geometry_do_not_ack_flush_or_retry(self):
        for offset in (0x80, 0x100):
            hw = Model()
            hw.registers['dart', offset] = 0x80000000
            result = observer().collect(hw)
            self.assertFalse(result.complete)
            self.assertEqual(hw.reads[-1], ('dart', offset))
            self.assertIn(('dart', offset, 0x80000000), result.values)
            self.assertNotIn('write', hw.events)
        hw = Model()
        hw.change_param = True
        result = observer().collect(hw)
        self.assertFalse(result.complete)
        self.assertIn('geometry changed', result.error)

    def test_inherited_nonzero_context_is_preserved_without_reprogramming(self):
        hw = Model()
        hw.registers['dart', 0xc00] = 3
        hw.registers['dart', 0x1000] = 7
        hw.registers['dart', 0x1400] = 0x12340001
        result = observer().collect(hw)
        self.assertTrue(result.complete)
        for offset, value in ((0xc00, 3), (0x1000, 7), (0x1400, 0x12340001)):
            self.assertIn(('dart', offset, value), result.values)
        self.assertNotIn('write', hw.events)
        self.assertEqual(result.custody, 'retained')

    def test_zero_or_large_port_count_never_invents_idle_or_reads_arbitrary_counters(self):
        for ports in (0, 5, 7):
            hw = Model()
            hw.params[1] = ports << 16
            result = observer().collect(hw)
            self.assertTrue(result.complete)
            self.assertFalse(any(area == 'dart' and 0x230 <= offset < 0x240 for area, offset in hw.reads))

    def test_owner_loss_never_claims_stop_or_reclaim_or_performs_hardware_cleanup(self):
        for after_collection in (False, True):
            hw = Model()
            instance = observer()
            if after_collection:
                self.assertTrue(instance.collect(hw).complete)
            reads = list(hw.reads)
            self.assertEqual(instance.owner_lost(), 'retained; no stop/reclaim proof')
            self.assertEqual(instance.collect(hw).custody, 'retained')
            self.assertEqual(hw.reads, reads)
            self.assertNotIn('write', hw.events)


if __name__ == '__main__':
    unittest.main(verbosity=2)
