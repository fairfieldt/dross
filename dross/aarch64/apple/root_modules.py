"""Reuse init's root-file loader without spending additional boot module slots."""
import io
import re
import tarfile

PREFIX = 'usr/lib/dross/modules/'
# These have no init-side special-name dispatch. init and unixd must remain boot modules.
APPLE_SERVICES = ('apple-usbd', 'apple-smc', 'apple-mtp', 'apple-watchdog')


def relocate(modules, configuration, names=APPLE_SERVICES):
    names = tuple(names)
    if (len(names) != len(set(names)) or any(name not in APPLE_SERVICES for name in names)
            or not {'init', 'unixd', 'rootfs.tar'} <= modules.keys()):
        raise ValueError('invalid root-module selection or missing bootstrap')
    if any(name not in modules for name in names):
        raise ValueError('missing service module')
    result = dict(modules)
    source = io.BytesIO(modules['rootfs.tar'])
    output = io.BytesIO()
    with tarfile.open(fileobj=source, mode='r:') as old, tarfile.open(
            fileobj=output, mode='w', format=tarfile.USTAR_FORMAT) as new:
        members = old.getmembers()
        # Refuse collisions instead of relying on differing tar readers' first/last wins rules.
        if any(member.name.lstrip('./').startswith(PREFIX) for member in members):
            raise ValueError('root module namespace already populated')
        for member in members:
            new.addfile(member, old.extractfile(member) if member.isfile() else None)
        for name in names:
            payload = result.pop(name)
            if not payload:
                raise ValueError('empty service module')
            entry = tarfile.TarInfo(PREFIX + name)
            entry.size, entry.mode = len(payload), 0o555
            new.addfile(entry, io.BytesIO(payload))
    lines = []
    for line in configuration.splitlines():
        words = line.split()
        if len(words) >= 2 and words[0] in ('native', 'native-check') and words[1] in names:
            name = words[1]
            words[1] = '/' + PREFIX + name
            # Preserve the executable identity passed to the service.
            words.append('%program=' + name)
        for i, word in enumerate(words):
            match = re.fullmatch(r'@module/([^=]+)=(.+)', word)
            if match and match[1] in names:
                words[i] = '@/' + PREFIX + match[1] + '=' + match[2]
            if word.startswith('@!module/') and word.split('=', 1)[0][9:] in names:
                raise ValueError('cannot relocate a consumed bootstrap capability')
        lines.append(' '.join(words))
    result['rootfs.tar'] = output.getvalue()
    return result, '\n'.join(lines) + '\n'
