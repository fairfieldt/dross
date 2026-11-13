"""Pure admission/state helpers for the RAM-only native driver; no device imports."""
import hashlib
import json
from pathlib import Path
from m1n1_guard import GUARD
BASE=0x23d2b0000
ALARM=24_000_000*60
CASES=(('before',1),('prepare-fail',3),('after',2),('boot',None))
CHAINLOAD_SHA='2211f1466bc1f1f48a23a4360f170e59becf7ecfec6d84ab953ca72479703521'


def sha(data):return hashlib.sha256(data).hexdigest()


def arm(proxy):
    if proxy.get_chipid()!=0x8112 or proxy.read32(BASE+0x1c)!=0:
        raise ValueError('require T8112 installed proxy with disabled primary watchdog')
    proxy.write32(BASE+0x14,ALARM);proxy.write32(BASE+0x10,0);proxy.write32(BASE+0x1c,4)
    sample=timer(proxy)
    if sample['control']!=4 or sample['alarm']!=ALARM or not 0<=sample['counter']<ALARM:
        raise ValueError('60-second watchdog readback failed; do not retry or rearm')
    return sample


def reset_panic_counter(pmu):
    """Clear the primary PMU's boot-failure count, as stock m1n1 setup does for every proxy session.

    iBoot counts watchdog resets and panics there; enough in a row without a clear send the Mac to Recovery
    Assistant instead of the selected boot volume. Every chainload must clear it before dispatch.
    """
    if not pmu.primary or pmu.bus_type != 'spmi':
        raise ValueError('J413 primary SPMI PMU required')
    at = pmu.node.info_leg__scrpad[0] + 2
    before = pmu.spmi.read8(pmu.reg, at)
    pmu.reset_panic_counter()
    after = pmu.spmi.read8(pmu.reg, at)
    if after != 0:
        raise ValueError(f'PMU panic counter still {after} after reset')
    return {'before': before, 'after': after}


def timer(proxy):
    return {'alarm':proxy.read32(BASE+0x14),'control':proxy.read32(BASE+0x1c),'counter':proxy.read32(BASE+0x10)}


def preserved(previous,current):
    return (previous['control']==current['control']==4 and previous['alarm']==current['alarm']==ALARM
            and 0<=previous['counter']<=current['counter']<ALARM)


def admit(packet,tools):
    packet,tools=Path(packet),Path(tools)
    manifest=json.loads((packet/'ram-qualification.json').read_text())
    host=json.loads((tools/'host-tools.json').read_text())
    if sha((tools/'host-tools.json').read_bytes())!=manifest['host_tools_sha256']:raise ValueError('exact guarded host-tools receipt required')
    if manifest['guard']!=GUARD or host.get('dross_ram_guard')!=GUARD:
        raise ValueError('guarded native package/tools required; b775 is not admitted')
    if host['m1n1_revision']!='cf37927d6bf47c502136e7d2c9e61f946b0b8745':raise ValueError('loader pin mismatch')
    loader=(tools/'vendor/m1n1/build/m1n1.bin').read_bytes()
    if sha(loader)!=host['m1n1_sha256'] or sha(loader)!=manifest['loader_sha256']:raise ValueError('loader hash mismatch')
    for name,item in manifest['files'].items():
        if name not in ('boot.bin','before.bin','after.bin','prepare-fail.bin'):raise ValueError('unknown packet member')
        data=(packet/name).read_bytes()
        if sha(data)!=item['sha256'] or len(data)!=item['bytes'] or not data.startswith(loader):raise ValueError('packet hash/prefix mismatch')
    if set(manifest['files'])!={'boot.bin','before.bin','after.bin','prepare-fail.bin'}:raise ValueError('incomplete qualification controls')
    chain=tools/'vendor/m1n1/proxyclient/tools/chainload.py'
    if sha(chain.read_bytes())!=CHAINLOAD_SHA:raise ValueError('chainloader source mismatch')
    offset,size=host['dross_guard_code_offset'],host['dross_guard_code_size']
    if not 0<size<=4096 or not 0<=offset<len(loader)-size:raise ValueError('guard code extent')
    if not 0<=host['dross_ram_phase_offset']<len(loader)-8:raise ValueError('phase extent')
    return manifest,host,sha(loader[offset:offset+size])


def installed_matches(before,after):
    return (before['code_sha256']==after['code_sha256']
            and before['guard_probe_sha256']==after['guard_probe_sha256'] and after['nop'] is True)
