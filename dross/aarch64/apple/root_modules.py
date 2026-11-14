"""Reuse init's root-file loader without spending additional boot module slots."""
import io
import re
import tarfile
from native_elf import inspect

PREFIX = 'usr/lib/dross/modules/'
# These have no init-side special-name dispatch. init and unixd must remain boot modules.
APPLE_SERVICES = ('apple-usbd', 'apple-smc', 'apple-mtp', 'apple-watchdog')
# Wi-Fi's owners, relocated as well when a desktop includes them.
WIFI_SERVICES = ('apple-pmgr', 'apple-pinctrl', 'apple-pcie-link', 'apple-audio-cutoff-low-check', 'wifi-control-check',
                 'apple-bluetoothd', 'bluetooth-control-check')
# The camera's ISP driver and its service check.
CAMERA_SERVICES = ('apple-isp', 'camera-check')
# The internal SSD's boot partition (DROSSBOOT): its storage owner and the boot-slot updater.
BOOT_UPDATE_SERVICES = ('apple-ans', 'boot-update')
# The always-on processor's owner (internal microphones), when a desktop includes it.
AOP_SERVICES = ('apple-aop', 'mic-service-check')


def relocate(modules, configuration, names=APPLE_SERVICES):
    names = tuple(names)
    if (len(names) != len(set(names)) or any(name not in APPLE_SERVICES + WIFI_SERVICES + AOP_SERVICES + CAMERA_SERVICES + BOOT_UPDATE_SERVICES for name in names)
            or not {'init', 'unixd', 'rootfs.tar'} <= modules.keys()):
        raise ValueError('invalid root-module selection or missing bootstrap')
    if any(name not in modules for name in names):
        raise ValueError('missing service module')
    # The minimal private restart inventory accepts exact trusted boot modules,
    # not a Unix/root-file graph. Never transform its identity/admission contract.
    if any(word.startswith('@') and word.split('=', 1)[-1] == 'smc-restart'
           for word in configuration.split()):
        raise ValueError('private restart graph cannot be relocated')
    for name in names:
        inspect(modules[name])
    result = dict(modules)
    original = modules['rootfs.tar']
    # Keep the existing root's complete raw member stream byte-for-byte. This
    # preserves PAX records, hard links and intentional ordinary-asset overrides.
    end = 0
    while end + 512 <= len(original):
        header = original[end:end + 512]
        if not any(header):
            break
        member = tarfile.TarInfo.frombuf(header, 'utf-8', 'strict')
        if any(byte not in b'01234567 \0' for byte in header[124:136]):
            raise ValueError('non-octal root member size')
        end += 512 + (member.size + 511) // 512 * 512
        if end > len(original):
            raise ValueError('truncated root member')
    if len(original) % 512 or end + 1024 > len(original) or any(original[end:]):
        raise ValueError('missing root archive terminator or trailing data')
    with tarfile.open(fileobj=io.BytesIO(original), mode='r:') as old:
        members = old.getmembers()
        # Appended USTAR services must not inherit global path/size state,
        # including global records appearing after the first ordinary member.
        if old.pax_headers:
            raise ValueError('global PAX state cannot precede root modules')
        for member in members:
            name = member.name.removeprefix('./').rstrip('/')
            if name in ('', '.') and member.isdir():
                continue
            if name.startswith('/') or any(part in ('', '.', '..') for part in name.split('/')) or member.issparse():
                raise ValueError('ambiguous root archive member')
            if name == PREFIX.rstrip('/') or name.startswith(PREFIX):
                raise ValueError('root module namespace already populated')
            if name in ('usr', 'usr/lib', 'usr/lib/dross') and not member.isdir():
                raise ValueError('root module ancestor is not a directory')
            target = member.linkname.lstrip('/')
            if (member.issym() or member.islnk()) and (target == PREFIX.rstrip('/') or target.startswith(PREFIX)):
                raise ValueError('root link aliases module namespace')
    output = io.BytesIO()
    with tarfile.open(fileobj=output, mode='w', format=tarfile.USTAR_FORMAT) as new:
        for name in names:
            payload = result.pop(name)
            entry = tarfile.TarInfo(PREFIX + name)
            entry.size, entry.mode = len(payload), 0o555
            new.addfile(entry, io.BytesIO(payload))
    lines = []
    for line in configuration.splitlines():
        words = line.split()
        if len(words) >= 2 and words[0] in ('native', 'native-check', 'service') and words[1] in names:
            name = words[1]
            words[1] = '/' + PREFIX + name
            # Preserve the executable identity passed to the service.
            programs = [word for word in words[2:] if word.startswith('%program=')]
            if programs and programs != ['%program=' + name]:
                raise ValueError('service program identity override')
            if not programs:
                words.append('%program=' + name)
        for i, word in enumerate(words):
            match = re.fullmatch(r'@module/([^=]+)=(.+)', word)
            if match and match[1] in names:
                words[i] = '@/' + PREFIX + match[1] + '=' + match[2]
            if word.startswith('@!module/') and word.split('=', 1)[0][9:] in names:
                raise ValueError('cannot relocate a consumed bootstrap capability')
        lines.append(' '.join(words))
    result['rootfs.tar'] = original[:end] + output.getvalue()
    return result, '\n'.join(lines) + '\n'


def manifest(modules, names=APPLE_SERVICES):
    return {name: {'root_path': '/' + PREFIX + name, 'elf': inspect(modules[name])}
            for name in names}


def has_service(entries, name):
    """Whether an unpacked bundle starts NAME: as a boot module, or relocated into its root by relocate()."""
    if name in entries:
        return True
    if name not in APPLE_SERVICES or 'rootfs.tar' not in entries or 'init.conf' not in entries:
        return False
    with tarfile.open(fileobj=io.BytesIO(entries['rootfs.tar']), mode='r:') as root:
        member = next((m for m in root.getmembers() if m.name.removeprefix('./') == PREFIX + name), None)
        if member is None or not member.isfile() or member.size == 0:
            return False
    return any(words[:2] in (['native', '/' + PREFIX + name], ['native-check', '/' + PREFIX + name], ['service', '/' + PREFIX + name])
               for words in (line.split() for line in entries['init.conf'].decode(errors='replace').splitlines()))
