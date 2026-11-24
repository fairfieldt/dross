"""Reject a 6T flash without fresh, affirmative ABL power evidence. No phone access here.

Fajita OxygenOS 11.1.2.2 XBLCFG, [Common] SWFlashMinBattVoltageMv = 3600. This is the
floor for writing software, NOT the boot-to-OS threshold (3400). The affirmative flag
alone isn't enough: Qualcomm TargetBatterySocOk can return true when the charger
protocol is unavailable, leaving the measured voltage zero. Neither value is SOC %.
"""
import re
import sys


def allowed(reply):
    found = {}
    for line in reply.splitlines():
        line = re.sub(r'^\s*(?:\(bootloader\)\s*)?', '', line).strip()
        for key in ('battery-voltage', 'battery-soc-ok'):
            if re.match(re.escape(key) + r'(?=\s|:|$)', line):
                if key in found:
                    return False
                field = re.fullmatch(re.escape(key) + r':\s*(\S+)', line)
                if not field:
                    return False
                found[key] = field[1]
    mv = found.get('battery-voltage', '')
    return found.get('battery-soc-ok') == 'yes' and re.fullmatch(r'[0-9]{4}', mv) is not None and 3600 <= int(mv) <= 4400


if __name__ == '__main__':
    sys.exit(0 if allowed(sys.stdin.read()) else '6T flash refused: no safe and unambiguous ABL battery reading')
