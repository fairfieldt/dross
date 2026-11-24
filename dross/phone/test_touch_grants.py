#!/usr/bin/env python3
"""Host tests: the phone image's qcom-touchd line asks only for what the kernel publishes for the touchscreen
(kernel/src/platform/aarch64/qcom.rs, qcom_touch_power.rs), the driver asks only for what the line gives it, the line
is an init service that passes init_conf_check, and its seat end reaches the window server (init hands out channel
ends in line order, so a seat writer that takes the receiving end would talk to another writer instead)."""
from pathlib import Path
import re
import sys
import unittest

HERE = Path(__file__).parent
DROSS = HERE.parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(DROSS / 'user/init/tools'))
import init_conf_check  # noqa: E402
import shell_image  # noqa: E402

KERNEL = (DROSS / 'kernel/src/platform/aarch64/qcom.rs').read_text()
POWER = (DROSS / 'kernel/src/platform/aarch64/qcom_touch_power.rs').read_text()
DRIVER = (DROSS / 'user/qcom-touchd/src/main.rs').read_text()


def configurations():
    for board in shell_image.PANEL:
        for probe in (None, 30000):
            yield f'{board} probe={probe}', shell_image.configuration(board, probe)


def line(text, start):
    found = [l for l in text.splitlines() if l.startswith(start)]
    assert len(found) == 1, (start, found)
    return found[0]


def published():
    """Names and values the kernel's touch block publishes."""
    block = KERNEL[KERNEL.index('register_optional_touch(fdt)'):]
    block = block[:block.index('Err(error)=>crate::println!("qcom-touch:')]
    table = re.search(r'pub\(super\) const PINS: [^=]+= \[(.*?)\];', POWER).group(1)
    pins = [int(p) for p in re.findall(r'\((\d+),\s*0x[0-9a-f]+\)', table)]
    names = {'resource/' + re.search(r'power_authority\([^"]*"([^"]+)"', block).group(1)}
    se = re.search(r'physical\([^"]*"([^"]+)"', block).group(1)
    names.add('resource/' + se)
    values = {f'{se}-base', f'{se}-size'}
    names.update(f'resource/{n}' for n in re.findall(r'@resource/([a-z0-9-]+)\\n', block))
    values.update(re.findall(r'\\n([a-z0-9-]+) \{[A-Z_]+\}', block))
    if '@hardware/qcom-tlmm-gpio{pin}' in block:
        names.update(f'hardware/qcom-tlmm-gpio{p}' for p in pins)
    return names, values, pins


class TouchGrants(unittest.TestCase):
    def test_the_kernel_publishes_the_engine_interrupt_power_and_the_five_pins(self):
        names, values, pins = published()
        self.assertEqual(pins, [49, 50, 88, 99, 125])
        self.assertEqual(names, {'resource/qcom-touch-power', 'resource/qcom-touch-se', 'resource/qcom-touch-irq',
                                 *[f'hardware/qcom-tlmm-gpio{p}' for p in pins]})
        self.assertEqual(values, {'qcom-touch-se-base', 'qcom-touch-se-size', 'qcom-touch-irq-source'})
        # The pins are writable and duplicable: init gives each run of the service its own.
        block = KERNEL[KERNEL.index('for (pin,page) in PINS'):]
        self.assertRegex(block[:400], r'rights::READ\|rights::WRITE\|rights::MAP\|rights::TRANSFER\|rights::DUPLICATE')
        self.assertNotIn('qcom-touch-cold-power', KERNEL)

    def test_the_line_asks_only_for_published_names_and_the_driver_only_for_the_lines(self):
        names, values, _ = published()
        for label, text in configurations():
            touchd = line(text, 'service qcom-touchd ')
            handles = dict(re.findall(r'@\+?([^=\s]+)=([^\s]+)', touchd))
            given = {dest for dest in handles.values()}
            for source, dest in handles.items():
                if source != 'seat':
                    self.assertIn(source, names, label)
                    self.assertEqual(source, dest, label)
            self.assertEqual(set(handles) - {'seat'}, names, label)
            line_values = dict(re.findall(r'%([^=\s]+)=\$([^\s]+)', touchd))
            self.assertEqual(set(line_values.values()), values, label)
            asked = set(re.findall(r'"((?:resource|hardware)/[a-z0-9-]+)"', DRIVER)) | {'seat'}
            self.assertEqual(asked, given, label)
            for value in re.findall(r'value_u64\("([a-z-]+)"\)', DRIVER):
                self.assertIn(value, line_values, label)

    def test_qcom_touchd_is_a_service_and_every_phone_image_passes_init_conf_check(self):
        for label, text in configurations():
            self.assertEqual(init_conf_check.check(text, label), [], label)
            self.assertTrue(line(text, 'service qcom-touchd '))
            self.assertNotIn('native qcom-touchd', text)
            self.assertNotIn('channel frames', text)
            self.assertNotIn('@frames=', text)
            self.assertNotIn('session-ms', line(text, 'service qcom-touchd '))

    def test_qcom_touchd_and_the_key_seat_send_to_the_window_server(self):
        """init's channel ends, as user/init/src/main.rs hands them out: `channel NAME N` makes the receiving end and N
        sending ends, `@NAME=` pops the last, `@+NAME=` duplicates the last and leaves it."""
        for label, text in configurations():
            ends, held = {}, {}
            for words in (l.split() for l in text.splitlines() if l.strip() and not l.startswith('#')):
                if words[0] == 'channel' and len(words) in (2, 3):
                    ends[words[1]] = ['receiver'] + [f'sender{i}' for i in range(int(words[2]) if len(words) == 3 else 1)]
                if words[0] not in ('native', 'service', 'start'):
                    continue
                for chan, name in re.findall(r'@(\+?[^=\s!/][^=\s]*)=([^\s]+)', ' '.join(words)):
                    retain = chan.startswith('+')
                    chan = chan.lstrip('+')
                    if chan != 'seat':
                        continue
                    end = ends[chan][-1] if retain else ends[chan].pop()
                    held.setdefault(words[1], []).append(end)
            session = held['oscar-session']
            self.assertEqual(len(session), 1, label)
            for writer in ('qcom-touchd', 'oscar-touch-seat'):
                self.assertEqual(len(held[writer]), 1, (label, writer))
                # The other end of the channel from the window server's: what they write, it reads.
                self.assertNotEqual(held[writer][0], session[0], (label, writer))
                self.assertTrue(held[writer][0] == 'receiver' or session[0] == 'receiver', (label, writer, held))


class Pmic(unittest.TestCase):
    def test_production_graph_keeps_spmi_mmio_and_irq_with_the_owner(self):
        roles = {'phone-buttonsd': 'spmi-keys', 'phone-vibrad': 'spmi-vibra', 'powerd': 'spmi-battery'}
        for label, text in configurations():
            owner = line(text, 'service spmid ')
            self.assertEqual(shell_image.spmi.boot_request(text, {'spmid'}), shell_image.spmi.OWNER_REQUEST)
            for grant in shell_image.spmi.OWNER_GRANTS:
                self.assertIn(f'@{grant}={grant}', owner, label)
                self.assertEqual(sum(f'@{grant}=' in row for row in text.splitlines()), 1, label)
            for service, channel in roles.items():
                client = line(text, f'service {service} ')
                self.assertIn(f'@{channel}={channel}', client, label)
                self.assertIn(f'@{channel}={channel}', owner, label)
                self.assertEqual(sum(f'@{channel}=' in row for row in text.splitlines()), 2, label)
            self.assertNotIn('%end-stop=1', owner)
            self.assertNotIn('resource/qcom-key-wait', text)
            self.assertNotIn('spmi-keys-irq', text)
            buttons = line(text, 'service phone-buttonsd ')
            for grant in shell_image.KEYS:
                self.assertIn(f'@{grant}={grant}', buttons, label)


if __name__ == '__main__':
    unittest.main()
