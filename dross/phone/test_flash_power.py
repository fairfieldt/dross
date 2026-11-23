import unittest
from flash_power import allowed


class FlashPower(unittest.TestCase):
    def test_requires_fresh_voltage_and_flag(self):
        for mv, ok in [('3546', False), ('3599', False), ('3600', True), ('4110', True), ('0000', False),
                       ('4401', False), ('4.2V', False), ('+3700', False), ('0x1061', False)]:
            self.assertEqual(allowed(f'(bootloader) battery-voltage: {mv}\r\n(bootloader) battery-soc-ok: yes'), ok)

    def test_no_partial_ambiguous_or_failed_approval(self):
        good = 'battery-voltage: 3800\nbattery-soc-ok: yes'
        for reply in ['', 'battery-soc-ok: yes', 'battery-voltage: 4000', good.replace('yes', 'no'),
                      good + '\nbattery-voltage: 3546', 'battery-voltage \n' + good, good + '\nbattery-soc-ok:no']:
            self.assertFalse(allowed(reply))
