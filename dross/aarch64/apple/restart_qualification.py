"""Pure admission for the compile-time J413 restart qualification cohort."""
import hashlib
import json
from pathlib import Path
import re
import struct

NORMAL_MARKER = b'DROSS_AARCH64_NORMAL_KERNEL_RESET_FALLBACK_V1'
MARKER = b'DROSS_APPLE_RESTART_QUALIFICATION_V1_KERNEL_RESET_INHIBITED'
PURPOSE = 'apple-j413-restart-qualification-v1'
CONF = '''channel state
channel reset
channel ctl
channel gpio
channel smc-ready
channel power-ready
native apple-smc @resource/apple-smc-mailbox=mailbox %mailbox-base=$apple-smc-mailbox-base %mailbox-size=$apple-smc-mailbox-size @resource/apple-smc-sram=sram %sram-base=$apple-smc-sram-base %sram-size=$apple-smc-sram-size @gpio=gpio @state=power @reset=restart @smc-ready=ready %chip=$apple-smc-chip %board=$apple-smc-board
wait smc-ready 5000
native powerd @state=smc @reset=smc-restart @ctl=transition @power-ready=ready
wait power-ready 5000
native power-restartcheck @ctl=control
'''
CONTROL_CONF = CONF.replace('native power-restartcheck @ctl=control\n', 'native power-restartcheck @ctl=control %qualification-mode=no-request-control\n')
# These are independent exact configurations, not additions to the RAM graph.
AGX_CONF = CONF.replace('channel reset\n','').replace('@reset=restart ','').replace('channel power-ready\n','channel power-ready\nchannel agx\n').replace('native powerd @state=smc @reset=smc-restart @ctl=transition','native powerd @state=smc @ctl=terminal-control').replace('native power-restartcheck @ctl=control\n','native apple-agxd @hardware/apple-agx=hardware @agx=factory %mode=serve\nnative power-terminalcheck @ctl=control %qualification-profile=agx-five-elf-v1\n')
AGX_CONTROL_CONF = AGX_CONF.replace('%qualification-profile=agx-five-elf-v1\n','%qualification-profile=agx-five-elf-v1 %qualification-mode=no-request-control\n')
AGX_RESET_CONF = AGX_CONF.replace('channel state\n','channel state\nchannel sealed-reset\n').replace('@state=power ','@state=power @sealed-reset=restart ').replace('@ctl=terminal-control ','@ctl=terminal-control @sealed-reset=sealed-smc-restart ')
AGX_RESET_CONTROL_CONF = AGX_RESET_CONF.replace('%qualification-profile=agx-five-elf-v1\n','%qualification-profile=agx-five-elf-v1 %qualification-mode=no-request-control\n')
AGX_COHORTS = {'agx-retained': AGX_CONF, 'agx-retained-no-request-control': AGX_CONTROL_CONF,
               'agx-reset-after-seal': AGX_RESET_CONF, 'agx-reset-after-seal-no-request-control': AGX_RESET_CONTROL_CONF}
COHORTS = {'fixed-request': CONF, 'no-request-control': CONTROL_CONF, **AGX_COHORTS}
MODULES = {'init', 'apple-smc', 'powerd', 'power-restartcheck', 'init.conf', 'boot-epoch'}
AGX_MODULES = {'init', 'apple-smc', 'powerd', 'apple-agxd', 'power-terminalcheck', 'init.conf', 'boot-epoch'}
ARCHITECTURAL_PREMISE = 'mbse-phra-platform-restart-retain-old-epoch-v1'
def cohort_contract(cohort):
    if cohort not in AGX_COHORTS: return {}
    return {'terminal_contract':'admission-custody-only-v1', 'architectural_premise':ARCHITECTURAL_PREMISE,
            'startup_allowance_seconds':5, 'request_deadline_ns':2_000_000_000,
            'actuator': 'sole-smc-after-matching-seal' if cohort.startswith('agx-reset-after-seal') else 'absent'}
LOADERS = ('probe.py', 'run.py', 'restart_qualification.py')

def sha(path): return hashlib.sha256(Path(path).read_bytes()).hexdigest()

def modules(data, cohort='fixed-request'):
    if cohort not in COHORTS: raise ValueError('Unknown restart qualification cohort')
    if data[:8] != b'DROSSRV1' or len(data) < 4096:
        raise ValueError('Invalid qualification bundle')
    count = struct.unpack_from('<Q', data, 8)[0]
    allowed = AGX_MODULES if cohort in AGX_COHORTS else MODULES
    if count != len(allowed): raise ValueError('Qualification requires the exact minimal module set')
    result = {}
    end = 4096
    for i in range(count):
        at = 16 + i*80
        name = data[at:at+64].split(b'\0', 1)[0].decode('ascii')
        offset, size = struct.unpack_from('<QQ', data, at+64)
        if name in result or offset != end or not size or offset+size > len(data):
            raise ValueError('Invalid qualification module layout')
        result[name] = data[offset:offset+size]
        end = (offset+size+4095)//4096*4096
    if set(result) != allowed or end != len(data) or result['init.conf'] != COHORTS[cohort].encode():
        raise ValueError('Qualification bundle/configuration differs from the exact minimal graph')
    if not re.fullmatch(rb'[0-9]{1,16}', result['boot-epoch']):
        raise ValueError('Invalid bundle epoch')
    for name in allowed - {'init.conf', 'boot-epoch'}:
        value = result[name]
        if value[:6] != b'\x7fELF\x02\x01' or len(value) < 64 or struct.unpack_from('<H',value,18)[0] != 183:
            raise ValueError('Qualification requires native A64 ELF modules')
    return result

def admit(image, bundle, receipt=None, runtime=0):
    """Called before any port, proxy, queue, chainload or watchdog operation."""
    image_bytes = Path(image).read_bytes()
    marked = MARKER in image_bytes
    if not marked:
        if receipt is not None: raise ValueError('Qualification manifest requires a marked qualification Image')
        return None
    if NORMAL_MARKER in image_bytes: raise ValueError('Qualification Image contains normal fallback identity')
    if len(image_bytes)<64 or image_bytes[56:60]!=b'ARM\x64' or struct.unpack_from('<Q',image_bytes,24)[0]>>1&3!=1:
        raise ValueError('Qualification requires a 4 KiB AArch64 Image')
    if receipt is None: raise ValueError('Qualification Image requires --restart-qualification MANIFEST')
    if runtime != 0 or bundle is None:
        raise ValueError('Qualification requires runtime0 and its exact RAM bundle')
    value = json.loads(Path(receipt).read_text())
    if (value.get('purpose') != PURPOSE or value.get('features') != ['apple-restart-qualification']
        or value.get('cpu_fixture') is not False or value.get('external_watchdog_seconds') != 60
        or value.get('runtime_seconds') != 0 or not re.fullmatch(r'[0-9a-f]{40}', value.get('source_commit',''))
        or value.get('source_projection_verified') is not True):
        raise ValueError('Not a physical restart qualification build manifest')
    if sha(image) != value['image_sha256'] or sha(bundle) != value['bundle_sha256']:
        raise ValueError('Qualification Image/bundle hash mismatch')
    cohort = value.get('cohort')
    if cohort not in COHORTS: raise ValueError('Manifest requires an exact qualification cohort')
    if any(value.get(key) != expected for key, expected in cohort_contract(cohort).items()):
        raise ValueError('Five-ELF qualification contract/premise differs')
    parts = modules(Path(bundle).read_bytes(), cohort)
    if value.get('configuration_sha256') != hashlib.sha256(parts['init.conf']).hexdigest():
        raise ValueError('Qualification configuration hash mismatch')
    if {n:hashlib.sha256(b).hexdigest() for n,b in parts.items()} != value['modules']:
        raise ValueError('Qualification module hash mismatch')
    here = Path(__file__).resolve().parent
    if {n:sha(here/n) for n in LOADERS} != value['loader_sources']:
        raise ValueError('Qualification loader source mismatch')
    return value
