"""The one desktop graph: the init.conf every platform's desktop image runs (desktop/APPS.md).

The desktop is the same everywhere: the broker and its views, the user's files and the programs folder on the data
disk (fsd), the network (unix-netd), SSH, the session, the launcher and the tray as `service` lines that a shipped
build replaces on the running machine, and the catalog's apps with their grants. A platform adds only what its
devices need, from desktop/oscar/platforms/NAME.toml: channels, driver and service lines, and the words its drivers
add to the graph's lines (a broker rule for a service they register, a grant for the launcher). Optional devices are
feature groups there, enabled by name.

The Linux side sees the data disk at /disk, so the user's files are /disk/home and the programs folder /disk/oscar
(with /oscar a link to it) on every platform; /etc/dross-platform says so to tools/ship.py.
"""
from pathlib import Path
import json
import tomllib

import app_catalog

PLATFORMS = app_catalog.DESKTOP / 'oscar/platforms'
# On the data disk, as fsd serves them: the user's files and the programs folder ship.py writes.
FILES_ROOT, PROGRAMS_ROOT = '/home', '/oscar'
READY = 'require fsready 60000 7265616479'
# A launcher stop waits up to 20 s for a Quake session's supervisor; init gives it this long.
LAUNCHER_STOP_MS = 25000
# Words a platform or feature group may add to the graph's lines, and its own lines by where they go.
WORDS = ('broker', 'rules', 'tray-rules', 'fsd', 'netd', 'session', 'launcher', 'tray')
LINES = ('channels', 'drivers', 'services', 'after-session', 'end')


def platform_data(name):
    path = PLATFORMS / f'{name}.toml'
    if not path.is_file():
        raise ValueError(f'{name}: no desktop/oscar/platforms/{name}.toml')
    data = tomllib.loads(path.read_text())
    unknown = set(data) - {'arch', 'base', 'features', 'files-root', 'programs-root', 'writable'}
    for group in [data.get('base', {}), *data.get('features', {}).values()]:
        unknown |= set(group) - set(WORDS) - set(LINES)
    if unknown:
        raise ValueError(f'{path}: unknown keys {sorted(unknown)}')
    return data


def groups(data, features):
    """The base group and the enabled feature groups, in the order the file lists them."""
    available = data.get('features', {})
    missing = set(features) - set(available)
    if missing:
        raise ValueError(f'no such feature: {", ".join(sorted(missing))}')
    return [data.get('base', {})] + [group for name, group in available.items() if name in features]


def words(selected, key, values):
    return ' '.join(group[key].format(**values) for group in selected if group.get(key))


def lines(selected, key, values):
    return [line.format(**values) for group in selected for line in group.get(key, [])]


def joined(*parts):
    return ' '.join(part for part in parts if part)


def paths(data):
    """Where the user's files and the programs folder are on the platform's data disk."""
    return data.get('files-root', FILES_ROOT), data.get('programs-root', PROGRAMS_ROOT)


def record(name, inputs=(), features=(), data=None):
    """/etc/dross-platform: what tools/ship.py needs to know of a machine, from the machine."""
    files, programs = paths(platform_data(data or name))
    return (json.dumps({'platform': name, 'inputs': sorted(inputs), 'features': sorted(features),
                        'files': '/disk' + files, 'programs': '/disk' + programs}, indent=2) + '\n').encode()


def init_conf(name, *, source_sha, fonts, features=(), inputs=(), values=None, start='terminal', tailscale=True,
              launcher_extra='', catalog=None):
    """The platform's init.conf. `fonts` are the launcher's and tray's font grants; `values` fill {NAME} in the
    platform's lines (an address, say); `launcher_extra` is what the image adds for build inputs (the browser's
    checked assets)."""
    data = platform_data(name)
    selected = groups(data, features)
    values = dict(values or {})
    shipped = app_catalog.platform(catalog or name, inputs)
    files, programs = paths(data)
    version = app_catalog.protocol_version()
    unlisted = {e.program for e in shipped.entries if not e.listed}
    apps = joined('@module/apps.conf=apps', ' '.join(f'@module/{n}=module/{n}' for n in sorted(shipped.programs) if n not in unlisted))
    rules = joined(words(selected, 'rules', values), 'programs:files,files:files,source:files,net/connect:network').replace(' ', ',')
    tray_rules = joined(words(selected, 'tray-rules', values), 'files:files,net/connect:network').replace(' ', ',')
    writable = ' %writable=1' if data.get('writable', True) else ''
    conf = ['channel launch', 'channel fsadmin', 'channel services', 'channel fsready', 'channel netready',
            'channel netadmin', 'channel tray', 'channel trayview', *lines(selected, 'channels', values),
            'mount root /disk', 'netservice netservice',
            joined('broker @fsadmin=admin/files @netadmin=admin/net @services=view/desktop', f'%rules/desktop={rules}',
                   f'@trayview=view/tray %rules/tray={tray_rules}', words(selected, 'broker', values)),
            *lines(selected, 'drivers', values),
            joined('native fsd @disk=block @root=service @fsadmin=services @fsready=ready',
                   f'%files-root={files} %source-root={files} %programs-root={programs} %epoch=$boot-epoch',
                   words(selected, 'fsd', values)) + writable,
            joined('native unix-netd @ethernet=ethernet @netservice=service @netadmin=services @netready=ready',
                   words(selected, 'netd', values)),
            READY,
            # The folder ship.py writes programs and the app list to; the launcher's shipped build is read from it.
            f'check /bin/busybox 0 mkdir -p /disk{programs}/bin/{version} /disk{files}',
            *lines(selected, 'services', values),
            # SSH on every address, for tools/ship.py and a shell: the root's host key, converted for Dropbear.
            'check /usr/sbin/dropbearconvert 0 openssh dropbear /etc/test-hostkey /tmp/hostkey',
            'start /usr/sbin/dropbear -F -s -p 22 -r /tmp/hostkey']
    if tailscale:
        conf += ['check /bin/busybox 0 mkdir -p /disk/.tailscale', 'check /bin/busybox 0 chmod 700 /disk/.tailscale',
                 'start /bin/busybox sh /etc/tailscale.sh']
    conf += [
        joined('native oscar-session @module/oscar-windowd=module/oscar-windowd @display=display @seat=input @launch=launcher',
               '@tray=tray %app=none %width=$display-width %height=$display-height %stride=$display-stride %format=$display-format',
               words(selected, 'session', values)),
        # A build shipped to /oscar/bin/VERSION/oscar-launcher replaces this one on the running machine.
        joined(f'service oscar-launcher %shipped=/oscar/bin/{version}/oscar-launcher %stop-ms={LAUNCHER_STOP_MS}',
               '@launch=windowd @services=services', apps, fonts, shipped.launcher_grants(), shipped.launcher_values(),
               f'%start={start}', '%proxy=127.0.0.1:1055' if tailscale else '', f'%source-path=/disk{files}',
               '%epoch=$boot-epoch %iwad=/freedoom1.wad %quake=/root/quake', words(selected, 'launcher', values),
               launcher_extra),
        joined(f'service oscar-tray %shipped=/oscar/bin/{version}/oscar-tray @tray=tray @trayview=services', fonts,
               words(selected, 'tray', values)),
        *lines(selected, 'after-session', values),
        f'check /bin/busybox 0 echo DROSS_SOURCE_SHA={source_sha}', 'check /bin/busybox 0 uname -m',
        *lines(selected, 'end', values)]
    return '\n'.join(conf) + '\n'
