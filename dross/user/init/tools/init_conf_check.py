#!/usr/bin/env python3
"""Check an init.conf against init's fixed capacities before it reaches a machine.

init wires a boot from init.conf at run time, and some of what it does has hard limits: a `channel NAME [S]` has
S + 1 ends, every process's bootstrap message is one channel message (MSG_HANDLES handles, MSG_BYTES bytes), and the
service broker's seed is a v2 bootstrap (MAX_BOOTSTRAP_ENTRIES entries, MAX_NAME_BYTES names, MAX_VALUE_BYTES
values; MAX_VIEWS views of at most MAX_VIEW_NAMES rules). Exceeding one shows up only on hardware, as a refused end or
an unreadable bootstrap. This reads the limits from the sources that define them and fails with the line at fault.

It also checks how the kernel's platform grants are used. A grant issued without DUPLICATE (a hardware capsule
such as hardware/apple-audio-playback) can only be moved to its owner with `@!NAME=...`, once: a plain `@NAME=...`
asks init to duplicate it, which fails at boot. The set comes from the kernel source (move_only_grants).

Some channels init makes itself, with one end for init.conf (INIT_CHANNELS): `@unix-power=`, `@unix-grants=` and `@unix-storage=`
(unixd holds the other end) and `@initctl-power=` (init's control thread holds it, for a root shell's `initctl reset`;
only powerd takes it, as `system/initctl`, beside its `smc-system`). Each may be taken once and not declared again.

It warns (never fails, until ARCHITECTURE.md's Phase 7) about a driver that isn't supervised: in a platform graph
(desktop/oscar/platforms/*.toml), every line in `drivers`, `disks` or `services` should be a `service` line, so init
restarts it and a shipped build replaces it (ARCHITECTURE.md §2.3). Session roots and one-shot checks are exempt.

Usage: init_conf_check.py PATH...  (an init.conf, a DROSSRV1 bundle, or a directory searched for both)
       init_conf_check.py --graphs [DIR]  (the unsupervised-driver warnings for every platform graph)
Lines that `include` read from the root at run time are not visible here and are not checked.
"""
from pathlib import Path
import re
import struct
import sys

DROSS = Path(__file__).resolve().parents[3]
# init adds at most this many handles of its own to a process (pci, and a supervisor/control/shutdown endpoint).
IMPLICIT_HANDLES = 3
# A `%name=$value` takes a platform value at boot; assume this many bytes for the message-size estimate.
PLATFORM_VALUE_BYTES = 128
LAUNCH = ('start', 'native', 'check', 'native-check', 'service')
# Channels init makes itself when a line names them (main.rs), each with one end for init.conf.
INIT_CHANNELS = ('unix-power', 'unix-grants', 'unix-storage', 'initctl-power')


def rule_kinds():
    """The rule kinds init's start_broker maps to a protocol (user/init/src/main.rs), as `Some((service, "KIND"))`."""
    source = (DROSS / 'user/init/src/main.rs').read_text()
    body = source[source.index('fn start_broker'):]
    body = body[:body.index('let Some((service, protocol)) = protocol')]
    return set(re.findall(r'Some\(\(service, "([a-z-]+)"\)\)', body))


def limits():
    abi = (DROSS / 'abi/src/lib.rs').read_text()
    found = {}
    for name in ('MSG_BYTES', 'MSG_HANDLES'):
        expression = re.search(rf'pub const {name}: usize = ([0-9 *]+);', abi).group(1)
        found[name] = eval(expression, {'__builtins__': {}})  # digits and '*' only, by the pattern above
    for line in (DROSS / 'protocol/schema.def').read_text().splitlines():
        words = line.split()
        if len(words) == 3 and words[0] == 'LIMIT':
            found['MAX_' + words[1]] = int(words[2])
    senders = re.search(r'filter\(\|s\| \(1\.\.=(\d+)\)\.contains\(s\)\)', (DROSS / 'user/init/src/main.rs').read_text())
    found['CHANNEL_SENDERS'] = int(senders.group(1))
    return found


def _call_argument(text, start):
    """The text between the parenthesis at text[start] and its match."""
    depth = 0
    for i in range(start, len(text)):
        depth += {'(': 1, ')': -1}.get(text[i], 0)
        if depth == 0:
            return text[start + 1:i]
    raise ValueError('unbalanced call')


def _top_level_split(text):
    parts, depth, current = [], 0, ''
    for ch in text:
        depth += {'(': 1, ')': -1}.get(ch, 0)
        if ch == ',' and depth == 0:
            parts.append(current)
            current = ''
        else:
            current += ch
    return parts + [current] if current.strip() else parts


def move_only_grants(kernel=None):
    """Bootstrap grants the kernel issues without DUPLICATE: each `text.push_str("@NAME\\n")` with the handle pushed
    beside it. Entry::new gives every object kind DUPLICATE; Entry::with_rights has it only when the rights name it
    (or rights::ALL) and don't remove it."""
    kernel = Path(kernel or DROSS / 'kernel/src')
    found = {}
    for source in sorted(kernel.rglob('*.rs')):
        text = source.read_text()
        for match in re.finditer(r'text\.push_str\("@([^"\\]+)\\n"\);', text):
            # Its handle is pushed next to it, before or after (the text and handle lists stay in step).
            pushes = [m.start() for m in re.finditer(r'handles\.push\(', text)]
            if not pushes:
                raise ValueError(f'{source}: no handle for grant {match.group(1)}')
            push = min(pushes, key=lambda at: min(abs(at - match.start()), abs(at - match.end())))
            entry = _call_argument(text, push + len('handles.push'))
            if entry.lstrip().startswith('Entry::new('):
                continue
            # A platform's grant collection (devices::collection): its channel with READ, WAIT and TRANSFER, no
            # DUPLICATE, sent in as many messages as its grants need.
            if re.match(r'\s*(super::devices::)?collection\(', entry):
                found[match.group(1)] = f'{source.relative_to(kernel.parent.parent) if kernel.parent.parent in source.parents else source}'
                continue
            if not entry.lstrip().startswith('Entry::with_rights('):
                raise ValueError(f'{source}: cannot read the rights of grant {match.group(1)}')
            rights = _top_level_split(_call_argument(entry, entry.index('(')))[-1]
            removed = re.search(r'!\s*(\([^)]*DUPLICATE|rights::DUPLICATE)', rights)
            if removed or not ('DUPLICATE' in rights or 'rights::ALL' in rights):
                found[match.group(1)] = f'{source.relative_to(kernel.parent.parent) if kernel.parent.parent in source.parents else source}'
    return found


def _pairs(words, prefix):
    for word in words:
        if word.startswith(prefix) and '=' in word:
            yield word[len(prefix):].split('=', 1)


def guardian_routes(lines, name, required=False, mode=None):
    """Mirror init's complete, single VAIO gate. Includes no general pre-PCI grant syntax."""
    if not required and not any(w[0].startswith('pre-pci') or '%operation=rollback-guard' in w or '%operation=first-write' in w
                                or 'transmeta-guard-save' in w for _, w in lines):
        return []
    ports = {'ioport': (0xcf8, 0xd00), 'physical': (0xfff80000, 1 << 32)}
    protected = {'cms-evidence', 'cms-saved', 'powerready', 'ata', 'disk', 'trialok', 'trialbooted',
                 'trialrestart', 'sessiondone',
                 'powersystem', 'bootfiles', 'bootslots', 'bootview', 'bootimage2', 'fsready',
                 'resource/ioport', 'resource/physical', 'resource/system',
                 'module/transmeta-romctl', 'module/transmeta-guard-save',
                 'module/boot-update', 'module/ali-watchdog'}
    partial = {'powerd', 'atad', 'filedisk', 'boot-image', 'fsd', 'oscar-session'}
    owners = partial | {'oscar-windowd', 'transmeta-romctl', 'transmeta-guard-save', 'ali-watchdog', 'boot-update'}

    def reserved(word):
        source, _, destination = word.partition('=')
        return source.lstrip('@!+') in protected or destination.lstrip('@!+') in protected

    def guardian_value(program, word):
        key = word[1:].partition('=')[0] if word.startswith('%') else None
        keys = {'transmeta-romctl': {'operation', 'writer-mode'}, 'atad': {'writable'},
                'filedisk': {'file', 'partition', 'writable', 'file2', 'partition2', 'writable2',
                             'file4', 'partition4', 'window4'},
                'boot-image': {'slot'}, 'fsd': {'files-channel-root', 'writable'},
                'boot-update': {'command', 'slot'}}
        return key in keys.get(program, set()) or word == '/etc/booted-ok.sh'

    def guardian_destination(program, word):
        destination = word.lstrip('@!+').partition('=')[2]
        names = {'powerd': {'system-reset', 'system', 'session', 'ready', 'power-menu/boot-update'},
                 'atad': {'block'}, 'filedisk': {'block', 'disk', 'disk2', 'view4'},
                 'boot-image': {'image', 'serve2'}, 'fsd': {'block', 'ready', 'files'},
                 'transmeta-guard-save': {'evidence', 'files', 'done'}, 'ali-watchdog': {'trial'},
                 'boot-update': {'block', 'files', 'watchdog', 'booted', 'restart', 'boot-image'}}
        return destination in names.get(program, set())

    def number(word):
        return int(word, 16 if word.startswith('0x') else 10)

    route_files = {'resident': 'vaio/guardian.routes', 'qualify': 'vaio/guardian-qualify.routes',
                   'writer-withheld': 'vaio/writer-withheld.routes',
                   'writer-authorized': 'vaio/writer-authorized.routes'}
    if mode is not None and mode not in route_files:
        return [f'{name}: invalid rollback guardian mode {mode!r}']
    expected_routes = [(DROSS / path).read_text().splitlines() for key, path in route_files.items()
                       if mode is None or key == mode]

    def matches(routes):
        routes = iter(routes)
        need_ack = False
        for n, words in lines:
            if words[0] == 'include':
                return False
            if words[0] in ports:
                low, high = ports[words[0]]
                try:
                    base, count = map(number, words[2:])
                    if base < 0 or count <= 0 or base + count >= 1 << 64 or base < high and base + count > low:
                        raise ValueError
                except ValueError:
                    return False
            program = words[1].rsplit('/', 1)[-1] if len(words) > 1 else ''
            if not (need_ack or program in owners or words[0].startswith('pre-pci')
                    or words[0] in ('sleep', 'reboot', 'poweroff')
                    or words[:2] == ['require', 'sessiondone']
                    or any(reserved(s) or guardian_value(program, s) or guardian_destination(program, s)
                           for s in words)):
                continue
            actual = words if program not in partial else words[:2] + [
                s for s in words[2:] if reserved(s) or guardian_value(program, s)
                or guardian_destination(program, s)]
            if ' '.join(actual) != next(routes, None):
                return False
            need_ack = program == 'transmeta-guard-save'
        return next(routes, None) is None

    if any(matches(routes) for routes in expected_routes):
        return []
    return [f'{name}: invalid or incomplete rollback guardian route or order']

def check(text, name='init.conf', move_only=None):
    """Every capacity this init.conf exceeds, as messages naming the line; empty when it fits."""
    lim = limits()
    move_only = move_only_grants() if move_only is None else move_only
    errors = []
    lines = [(n, line.split()) for n, line in enumerate(text.splitlines(), 1)]
    lines = [(n, w) for n, w in lines if w and not w[0].startswith('#')]
    errors += guardian_routes(lines, name)
    ends, uses = {}, {}
    for n, w in lines:
        if w[0] == 'channel' and len(w) in (2, 3):
            senders = int(w[2]) if len(w) == 3 and w[2].isdigit() else 1 if len(w) == 2 else 0
            if not 1 <= senders <= lim['CHANNEL_SENDERS']:
                errors.append(f'{name}:{n}: channel {w[1]}: {senders} senders, init allows 1 to {lim["CHANNEL_SENDERS"]}')
            ends[w[1]] = senders + 1

    def take(n, channel, retain=False):
        if channel in ends:
            uses.setdefault(channel, []).append((n, retain))

    for n, w in lines:
        if w[0] in LAUNCH or w[0] == 'broker':
            for chan, _ in _pairs(w, '@'):
                if chan.startswith('!') or chan.startswith('/'):
                    continue
                take(n, chan.lstrip('+'), chan.startswith('+'))
        elif w[0] in ('require', 'wait') and len(w) > 1:
            take(n, w[1])
        elif w[0] in ('reboot', 'poweroff') and len(w) == 2:
            take(n, w[1])
        elif w[0] == 'root' and len(w) >= 3:
            take(n, w[2])
        elif w[0] in ('files-directory', 'files-image', 'files-image-provider', 'initctl'):
            size_ok = len(w) >= 4 if w[0] in ('files-directory', 'files-image') else len(w) == (4 if w[0] == 'files-image-provider' else 2)
            if size_ok and w[1] in ends:
                take(n, w[1])
            else:
                errors.append(f'{name}:{n}: {w[0]} requires a declared channel')
    if 'pcid-power' in ends:
        uses.setdefault('pcid-power', []).append((0, False))
    for channel, taken in uses.items():
        popped = [n for n, retain in taken if not retain]
        if len(popped) > ends[channel]:
            where = ', '.join(f'line {n}' if n else 'pcid' for n in popped)
            errors.append(f'{name}: channel {channel} has {ends[channel]} ends ({ends[channel] - 1} senders) but '
                          f'{len(popped)} users take one ({where}): raise `channel {channel} N`')

    moved = {}
    for n, w in lines:
        if w[0] not in LAUNCH and w[0] != 'broker':
            continue
        for source, _ in _pairs(w, '@'):
            if source.startswith('!') and w[0] == 'service':
                errors.append(f'{name}:{n}: service {w[1]}: @{source} moves init\'s only copy to one run, so a restart '
                              f'would start without it (init refuses the line)')
            elif source.startswith('!'):
                moved.setdefault(source[1:], []).append(n)
            elif source.lstrip('+') in move_only and source.lstrip('+') not in ends and w[0] == 'service':
                errors.append(f'{name}:{n}: service {w[1]}: {source.lstrip("+")} has no DUPLICATE right '
                              f'({move_only[source.lstrip("+")]}), so init could give it to one run only and a restart '
                              f'would start without it: grant it with DUPLICATE in the kernel, or use a native line')
            elif source.lstrip('+') in move_only and source.lstrip('+') not in ends:
                errors.append(f'{name}:{n}: {source.lstrip("+")} has no DUPLICATE right ({move_only[source.lstrip("+")]}): '
                              f'move it to its one owner with @!{source.lstrip("+")}=...')
    for grant, where in moved.items():
        if grant in move_only and len(where) > 1:
            errors.append(f'{name}: {grant} is moved on lines {", ".join(map(str, where))}; it has one owner')

    for n, w in lines:
        if w[0] in LAUNCH:
            program_args = w[3:] if w[0] in ('check', 'native-check') else w[2:]
            handles = [k for k, _ in _pairs(program_args, '@')]
            if any(v == 'firmware' for k, v in _pairs(program_args, '@') if k == 'acpi'):
                handles += ['acpi/*'] * 8
            values = list(_pairs(program_args, '%'))
            argv = [w[1]] + [a for a in program_args if a[0] not in '@%']
            count = len(handles) + IMPLICIT_HANDLES
            if count > lim['MSG_HANDLES']:
                errors.append(f'{name}:{n}: {w[1]} gets {len(handles)} handles (+{IMPLICIT_HANDLES} from init); '
                              f'a bootstrap message carries {lim["MSG_HANDLES"]}')
            size = sum(len(h) + 2 for h in handles) + 64 * IMPLICIT_HANDLES
            size += sum(len(k) + 2 + (PLATFORM_VALUE_BYTES if v.startswith('$') else len(v)) for k, v in values)
            size += sum(len(a) + 6 for a in argv) * 2 + 64
            if size > lim['MSG_BYTES']:
                errors.append(f'{name}:{n}: {w[1]}\'s bootstrap is about {size} bytes; one message holds {lim["MSG_BYTES"]}')
        elif w[0] == 'broker':
            views = list(_pairs(w[1:], '@'))
            values = list(_pairs(w[1:], '%'))
            entries = len(views) + len(values) + 2  # events and handoff-ms, added by start_broker
            if entries > lim['MAX_BOOTSTRAP_ENTRIES']:
                errors.append(f'{name}:{n}: broker seed has {entries} entries; its bootstrap holds {lim["MAX_BOOTSTRAP_ENTRIES"]}')
            if len(views) > min(lim['MAX_VIEWS'], lim['MAX_HANDLES'] - 1):
                errors.append(f'{name}:{n}: broker has {len(views)} views; it serves {lim["MAX_VIEWS"]}')
            for _, entry in views:
                if len(entry.encode()) > lim['MAX_NAME_BYTES']:
                    errors.append(f'{name}:{n}: broker entry name {entry} is over {lim["MAX_NAME_BYTES"]} bytes')
            kinds = rule_kinds()
            for key, value in values:
                rules = value.split(',')
                for rule in rules:
                    kind = rule.split(':', 1)[1] if ':' in rule else ''
                    if kind not in kinds:
                        # init refuses the whole broker line, and with it every service a program registers.
                        errors.append(f'{name}:{n}: broker {key} rule {rule}: init knows no kind {kind!r} '
                                      f'(start_broker: {", ".join(sorted(kinds))})')
                encoded = 4 + sum(12 + len(rule.split(':', 1)[0].encode()) for rule in rules)
                if len(rules) > lim['MAX_VIEW_NAMES']:
                    errors.append(f'{name}:{n}: broker {key} names {len(rules)} services; a view holds {lim["MAX_VIEW_NAMES"]}')
                if encoded > lim['MAX_VALUE_BYTES']:
                    errors.append(f'{name}:{n}: broker {key} encodes to {encoded} bytes; a seed value holds {lim["MAX_VALUE_BYTES"]}')
    for n, w in lines:
        unix = dict(_pairs(w[1:], '%')).get('unix')
        if unix is not None and (w[0] != 'service' or unix != '1'):
            errors.append(f'{name}:{n}: %unix={unix}: init reads %unix=1 on a service line only')
    errors += init_channels(lines, ends, name)
    errors += shipped_order(lines, ends, name)
    seen = {}
    for n, w in lines:
        if w[0] == 'service' and len(w) > 1:
            service = dict(_pairs(w[2:], '%')).get('service') or w[1].rsplit('/', 1)[-1]
            if service in seen:
                errors.append(f'{name}:{n}: service {service} is already line {seen[service]}\'s name: name each with %service=NAME')
            seen.setdefault(service, n)
    return errors


def init_channels(lines, ends, name):
    """The channels init makes itself: one end each for init.conf, never declared by a `channel` line. powerd takes
    `initctl-power` as `system/initctl`, and needs its `smc-system` route to use it."""
    errors = []
    for channel in INIT_CHANNELS:
        if channel in ends:
            errors.append(f'{name}: channel {channel}: init makes this channel itself; remove the `channel` line')
            continue
        taken = [(n, w, given) for n, w in lines if w[0] in LAUNCH or w[0] == 'broker'
                 for source, given in _pairs(w[1:], '@') if source == channel]
        if len(taken) > 1:
            errors.append(f'{name}: {channel} has one end but lines {", ".join(str(n) for n, _, _ in taken)} take it')
        for n, w, given in taken:
            if channel != 'initctl-power':
                continue
            program = w[1].rsplit('/', 1)[-1] if w[0] != 'broker' else 'broker'
            if program != 'powerd' or given != 'system/initctl':
                errors.append(f'{name}:{n}: @initctl-power={given} on {program}: it is powerd\'s `system/initctl`')
            elif not {'smc-system', 'system-reset'} & {v for _, v in _pairs(w[2:], '@')}:
                errors.append(f'{name}:{n}: powerd has `system/initctl` but no `smc-system` route to the platform owner '
                              'or `system-reset` grant for the kernel')
    return errors


def shipped_order(lines, ends, name):
    """A `service` line loading `%shipped` through a Unix disk mount must follow readiness, so a shipped build
    runs from the first start. A native path with a delegated directory can use its bundled image during boot.
    /tmp (the default, /tmp/services) is never on a disk. A Unix
    service's (`%unix=1`) path arguments, such as logd's directory, are held to the same rule."""
    errors = []
    mounts = {w[1]: w[2].rstrip('/') or '/' for _, w in lines if w[0] == 'mount' and len(w) == 3}
    roots = [n for n, w in lines if w[0] == 'root' and len(w) >= 3]
    native_prefixes = [prefix + '/' for _, w in lines if w[0] in ('files-directory', 'files-image') and len(w) >= 4 and w[1] in ends
                       for prefix in w[3:]]

    def ready(source):
        """The line of the first `require`/`wait` on a channel the server holding `@SOURCE=` was given, after it."""
        for n, w in lines:
            if w[0] in LAUNCH and any(k == source for k, _ in _pairs(w, '@')):
                signals = {k.lstrip('+') for k, _ in _pairs(w, '@')} & ends.keys()
                return n, next((m for m, v in lines if m > n and v[0] in ('require', 'wait') and len(v) > 1
                                and v[1] in signals), None)
        return None, None

    for n, w in lines:
        if w[0] != 'service':
            continue
        values = dict(_pairs(w[2:], '%'))
        paths = [(f'%shipped={values["shipped"]}', values['shipped'], ', or init starts the built-in and swaps')] \
            if values.get('shipped') else []
        if values.get('unix') == '1':
            paths += [(f'argument {a}', a, '') for a in w[2:] if a.startswith('/')]
        for label, path, why in paths:
            if path == '/tmp' or path.startswith('/tmp/'):
                continue
            if values.get('unix') != '1' and any(path.startswith(prefix) for prefix in native_prefixes):
                continue
            under = [m for m, at in mounts.items() if at == '/' or path == at or path.startswith(at + '/')]
            # A path on no mount is on the root, or behind a link onto a mounted disk, which this can't tell apart:
            # then every disk must be ready first.
            needed = [max(under, key=lambda m: len(mounts[m]))] if under else list(mounts)
            for mount in needed:
                server, signal = ready(mount)
                where = f'the disk mounted at {mounts[mount]} (`mount {mount}`)'
                if server is None:
                    errors.append(f'{name}:{n}: service {w[1]}: {label} may be on {where}, which no line serves')
                elif signal is None:
                    errors.append(f'{name}:{n}: service {w[1]}: {label} may be on {where}, but nothing waits for '
                                  f'its server (line {server}) to be ready')
                elif n < signal:
                    errors.append(f'{name}:{n}: service {w[1]}: {label} may be on {where}, ready at line '
                                  f'{signal}: move the service line after it{why}')
            if not under:
                for root in roots:
                    if n < root:
                        errors.append(f'{name}:{n}: service {w[1]}: {label} is on the root, which moves to disk at '
                                      f'line {root}: move the service line after it')
    return errors


# Programs a graph's driver groups may start as `native`: the session roots ARCHITECTURE.md §2.3 names (unixd, the
# broker's serviced and pcid; init is no line), which can't restart under init.
SESSION_ROOTS = ('unixd', 'serviced', 'pcid')
# The graph groups whose lines are drivers and system services.
DRIVER_GROUPS = ('drivers', 'disks', 'services')


def unsupervised(data, source):
    """Warnings for the driver lines of one platform graph (a parsed platforms/NAME.toml) that aren't `service` lines,
    from every group in it: the base, the GPU and touch groups, and each feature."""
    warnings = []

    def walk(table, path):
        for key, value in table.items():
            if isinstance(value, dict):
                walk(value, path + [key])
            elif key in DRIVER_GROUPS and isinstance(value, list):
                for line in value:
                    words = line.split() if isinstance(line, str) else []
                    if len(words) < 2 or words[0] in ('service', 'check', 'native-check') or words[0] not in LAUNCH:
                        continue
                    program = words[1].rsplit('/', 1)[-1]
                    # A check (`*-check`) runs for a test and ends: not a driver.
                    if program in SESSION_ROOTS or program.endswith('-check'):
                        continue
                    where = '.'.join(path + [key])
                    warnings.append(f'{source} [{where}]: {words[0]} {program}: a driver or system service should be a '
                                    f'`service` line (ARCHITECTURE.md §2.3)')
    walk(data, [])
    return warnings


def graph_warnings(directory=None):
    """The unsupervised-driver warnings for every platforms/*.toml in DIRECTORY (the desktop's by default)."""
    import tomllib
    directory = Path(directory) if directory else DROSS / 'desktop/oscar/platforms'
    warnings = []
    for path in sorted(directory.glob('*.toml')):
        warnings += unsupervised(tomllib.loads(path.read_text()), path.name)
    return warnings


def configurations(path):
    """(label, text) for each init.conf at PATH: the file, a bundle's module, or everything under a directory."""
    path = Path(path)
    if path.is_dir():
        for found in sorted(path.rglob('*')):
            if found.is_file() and (found.name == 'init.conf' or found.suffix == '.bundle'):
                yield from configurations(found)
        return
    data = path.read_bytes()
    if data[:8] == b'DROSSRV1':
        count = struct.unpack_from('<Q', data, 8)[0]
        for i in range(min(count, 48)):
            at = 16 + i * 80
            entry = data[at:at + 64].split(b'\0', 1)[0]
            offset, length = struct.unpack_from('<QQ', data, at + 64)
            if entry == b'init.conf':
                yield f'{path}:init.conf', data[offset:offset + length].decode(errors='replace')
        return
    yield str(path), data.decode(errors='replace')


def main(argv):
    if argv[:1] == ['--graphs']:
        warnings = graph_warnings(argv[1] if len(argv) > 1 else None)
        for warning in warnings:
            print('warning: ' + warning, file=sys.stderr)
        print(f'{len(warnings)} unsupervised driver line(s)')
        return
    if not argv:
        sys.exit(__doc__.strip().split('\n\n')[-1])
    errors = []
    checked = 0
    for arg in argv:
        for label, text in configurations(arg):
            checked += 1
            errors += check(text, label)
    for error in errors:
        print(error, file=sys.stderr)
    if errors:
        sys.exit(1)
    print(f'init.conf capacity check: {checked} configuration(s) fit')


if __name__ == '__main__':
    main(sys.argv[1:])
