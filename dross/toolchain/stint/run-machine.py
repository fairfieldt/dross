#!/usr/bin/env python3
"""Boot the native Webb3 worker with a persistent filesystem and outbound endpoint grants."""
import argparse
import fcntl
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import secrets
import signal
import subprocess
import sys
import tempfile
import time
from urllib.parse import urlsplit

HERE = Path(__file__).resolve().parent
SDK = HERE.parent
DROSS = SDK.parent
sys.path.insert(0, str(SDK))
import network_vm
import providers

BUILD = SDK / 'target/build/x86_64-unknown-dross/release'
OUT = HERE / 'target/machine-vm'


def private_copy(source, destination):
    shutil.copyfile(source, destination)
    destination.chmod(0o600)


def endpoint(url):
    parsed = urlsplit(url)
    if parsed.scheme not in ('https', 'wss', 'http', 'ws') or not parsed.hostname or parsed.username is not None:
        raise ValueError('Expected an HTTP(S) or WebSocket origin without user information')
    host = parsed.hostname.encode('idna').decode('ascii').lower()
    if len(host) > 253 or any(not re.fullmatch(r'[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?', label)
                               for label in host.split('.')):
        raise ValueError('Expected an IPv4 address or a DNS hostname for each endpoint')
    port = parsed.port if parsed.port is not None else (443 if parsed.scheme in ('https', 'wss') else 80)
    if not 1 <= port <= 65535:
        raise ValueError('Endpoint ports must be in 1..65535')
    return host, port


def seed_models(path):
    return json.loads(path.read_text()) if path else {'models': {}}


def routes(machine, models):
    urls = [machine['server']]
    for model in models['models'].values():
        if not isinstance(model.get('baseUrl'), str):
            raise ValueError('Specify baseUrl for each model to identify its network endpoint')
        urls.append(model['baseUrl'])
    return sorted(set(endpoint(url) for url in urls))


def network(endpoints, overrides):
    mappings = {}
    for item in overrides:
        name, separator, destination = item.partition('=')
        if not separator or name not in {host for host, _ in endpoints} or name in mappings:
            raise ValueError('--map-host requires one configured hostname=IPv4-address per entry')
        mappings[name] = str(ipaddress.IPv4Address(destination))

    options = ['restrict=on', 'ipv6=off', 'host=10.0.2.254']
    names = {}
    for host, port in endpoints:
        if endpoint(f'http://{host}:{port}') != (host, port):
            raise ValueError('Invalid endpoint in routing.json')
        if host == '10.0.2.2':
            address, destination = host, '127.0.0.1'
        else:
            try:
                ipaddress.ip_address(host)
            except ValueError:
                pass
            else:
                raise ValueError('Use a DNS hostname for remote endpoints, or 10.0.2.2 for a host-local endpoint')
            if host not in names:
                if len(names) >= 192:
                    raise ValueError('Too many distinct endpoint names')
                names[host] = f'10.0.2.{32 + len(names)}'
            address, destination = names[host], host
        # QEMU starts a new byte-stream relay for each accepted guest connection.
        destination = mappings.get(host, destination)
        command = shlex.join([sys.executable, str(HERE / 'relay.py'), destination, str(port)])
        options.append(f'guestfwd=tcp:{address}:{port}-cmd:{command.replace(",", ",,")}')
    config = (HERE / 'init.conf').read_text().replace('%gateway=10.0.2.2', '%gateway=10.0.2.254')
    records = ','.join(f'{host}={address}' for host, address in names.items())
    # A direct resolver grant requires a names table even for an IP-only configuration.
    if not records:
        records = 'host.oscar.internal=10.0.2.2'
    config = config.replace('%dns-server=10.0.2.3', f'%dns-hosts={records}')
    return options, config


def machine_network(state, endpoints, overrides, stint_home, system_web):
    if stint_home:
        home = stint_home.resolve()
        _, entries = providers.load(home)
        endpoints = sorted({tuple(pair) for pair in endpoints} |
                           {endpoint(grant['baseUrl']) for _, grant, _ in entries.values()})
    options, config = network(endpoints, overrides)
    if stint_home:
        key_file = state / 'provider-channel.key'
        if not key_file.exists():
            with key_file.open('x') as f:
                f.write(secrets.token_hex(32))
        key = key_file.read_text().strip()
        if not re.fullmatch(r'[0-9a-f]{64}', key):
            raise ValueError('Invalid private provider channel key')
        command = shlex.join([sys.executable, str(HERE / 'providers.py'), str(home), str(key_file)])
        options.append(f'guestfwd=tcp:10.0.2.253:8042-cmd:{command.replace(",", ",,")}')
        config = config.replace('native oscar-webb3-machine ', f'native oscar-webb3-machine %provider-key={key} ')

    if system_web:
        config = config.replace('channel ethernet', 'channel listener\nchannel ethernet')
        config = config.replace('@connect=native/network', '@listener=native/listen @connect=native/network')
        config = config.replace('native oscar-webb3-machine', 'native oscar-system-web @listener=network-tcp\nnative oscar-webb3-machine')
    return options, config


def validate_workspace(root):
    if not root.is_dir():
        raise ValueError('The workspace must be a directory')
    for parent, directories, files in os.walk(root):
        for name in directories + files:
            path = Path(parent) / name
            if not (path.is_symlink() or path.is_dir() or path.is_file()):
                raise ValueError(f'Unsupported workspace entry type: {path}')


def e2fsprogs():
    return Path(os.environ.get('E2FSPROGS',
                '/opt/homebrew/opt/e2fsprogs/sbin' if sys.platform == 'darwin' else '/usr/sbin'))


GUEST_PROGRAMS = [('oscar-sh', 'sh'), ('stint', 'stint')]


def update_programs(disk):
    """Put the programs of this build on an existing data disk.

    A new disk gets them in create_disk. Without this, a rebuilt machine kept
    the programs of its first boot: the boot image changed, /bin/stint did not.
    The caller holds the state lock, so no guest uses the disk.
    """
    e2fs = e2fsprogs()
    for source, name in GUEST_PROGRAMS:
        path = f'/guest/bin/{name}'
        subprocess.run([e2fs / 'debugfs', '-w', '-R', f'rm {path}', disk],
                       check=True, capture_output=True)
        commands = '\n'.join([f'write {BUILD / source} {path}', f'sif {path} mode 0100755',
                               f'sif {path} uid 0', f'sif {path} gid 0']) + '\n'
        subprocess.run([e2fs / 'debugfs', '-w', '-f', '-', disk], input=commands.encode(),
                       check=True, capture_output=True)
    subprocess.run([e2fs / 'e2fsck', '-fn', disk], check=True, capture_output=True)


def create_disk(disk, args, ca_name):
    disk.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='.oscar-disk-', dir=disk.parent) as temp:
        temp = Path(temp)
        tree = temp / 'seed'
        private = tree / 'machine'
        private.mkdir(parents=True, mode=0o700)
        private_copy(args.machine, private / 'machine.json')
        if args.models:
            private_copy(args.models, private / 'models.json')
        if ca_name:
            private_copy(args.ca, private / ca_name)
        guest = tree / 'guest'
        (guest / 'bin').mkdir(parents=True)
        (guest / 'sessions').mkdir()
        for source, name in GUEST_PROGRAMS:
            shutil.copyfile(BUILD / source, guest / 'bin' / name)
            (guest / 'bin' / name).chmod(0o755)
        if args.workspace:
            validate_workspace(args.workspace)
            shutil.copytree(args.workspace, guest / 'workspace', symlinks=True)
        else:
            (guest / 'workspace').mkdir()
        image = temp / 'disk.img'
        e2fs = e2fsprogs()
        with image.open('xb') as stream:
            stream.truncate(args.disk_mib * 1024 * 1024)
        subprocess.run([e2fs / 'mke2fs', '-q', '-F', '-t', 'ext4', '-b', '4096',
                        '-O', '^orphan_file,^metadata_csum_seed', '-E',
                        'lazy_itable_init=0,lazy_journal_init=0,root_owner=0:0',
                        '-L', 'oscar-machine', '-d', tree, image], check=True)
        subprocess.run([e2fs / 'e2fsck', '-fn', image], check=True)
        image.chmod(0o600)
        with image.open('rb') as stream:
            os.fsync(stream.fileno())
        # Publish only the complete image. An existing disk is never replaced.
        os.link(image, disk)
        parent = os.open(disk.parent, os.O_RDONLY)
        try:
            os.fsync(parent)
        finally:
            os.close(parent)


def stage(config, no_build, system_web):
    # The boot image has executable modules and routing names. Credentials live on the data disk.
    variant = hashlib.sha256(config.encode()).hexdigest()[:20]
    stage_dir = OUT / variant
    stage_dir.mkdir(parents=True, exist_ok=True)
    with (stage_dir / '.lock').open('a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        image = stage_dir / 'machine.efi'
        if no_build:
            if not image.is_file():
                raise ValueError('No staged boot image for this network configuration; run once without --no-build')
            return image
        conf = stage_dir / 'init.conf'
        conf.write_text(config)
        target = SDK / 'target/vm/cargo'
        subprocess.run(['cargo', 'build', '--locked', '--release', '--target', network_vm.TARGET,
                        '--target-dir', target, '-p', 'fsd'], cwd=DROSS, check=True)
        modules = {
            'oscar-webb3-machine': BUILD / 'oscar-webb3-machine',
            'fsd': target / network_vm.TARGET / 'release/fsd',
        }
        if system_web:
            subprocess.run([sys.executable, SDK / 'system-web/build.py'], check=True)
            modules['oscar-system-web'] = BUILD / 'oscar-system-web'
        built = network_vm.stage(stage_dir, conf, modules, keep_usbd=True, keep_serviced=True)
        partial = stage_dir / 'machine.efi.tmp'
        shutil.copyfile(built, partial)
        partial.replace(image)
        return image


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--state', type=Path, required=True, help='Private persistent machine directory')
    parser.add_argument('--map-host', action='append', default=[], metavar='NAME=IPv4',
                        help='Forward a configured hostname to this host-side IP while preserving its TLS name')
    parser.add_argument('--stint-home', type=Path, help='Use the provider catalog and credentials configured in this Stint home')
    parser.add_argument('--disk-mib', type=int, default=256, help='New data image size in MiB')
    parser.add_argument('--machine', type=Path, help='Initial private machine.json')
    parser.add_argument('--models', type=Path, help='Initial private models.json')
    parser.add_argument('--ca', type=Path, help='PEM trust root named by machine.json ca_file')
    parser.add_argument('--workspace', type=Path, help='Seed /workspace on the first boot')
    parser.add_argument('--log', type=Path, help='New guest console log (default: timestamped file in STATE)')
    parser.add_argument('--stint-source', type=Path, help='Native-enabled Stint checkout')
    parser.add_argument('--no-build', action='store_true', help='Reuse a previously staged EFI and native programs')
    parser.add_argument('--web-address', type=ipaddress.IPv4Address, help='Serve the guest system page on this host address')
    parser.add_argument('--web-port', type=int, default=8080, help='Host port for the system page')
    args = parser.parse_args()
    if not 1 <= args.web_port <= 65535:
        parser.error('--web-port must be in 1..65535')
    os.umask(0o077)
    state = args.state.resolve()
    if args.workspace and (state.is_relative_to(args.workspace.resolve()) or args.workspace.resolve().is_relative_to(state)):
        parser.error('The workspace and machine state must be separate directories')
    state.mkdir(parents=True, exist_ok=True, mode=0o700)
    disk = state / 'disk.img'
    with (state / '.lock').open('a') as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            parser.error('The machine state is in use')
        settings = state / 'routing.json'
        first = not disk.exists()
        if first:
            if not args.machine or not (args.models or args.stint_home) or args.disk_mib < 32:
                parser.error('A new disk needs --machine, either --models or --stint-home, and at least 32 MiB')
            machine = json.loads(args.machine.read_text())
            models = seed_models(args.models)
            endpoints = routes(machine, models)
            ca_name = machine.get('ca_file')
            if bool(ca_name) != bool(args.ca) or (ca_name and (ca_name != 'ca.pem')):
                parser.error('Pass --ca and set ca_file to ca.pem together')
        else:
            if not disk.is_file() or not settings.is_file():
                parser.error('Existing disk requires its original state directory and routing.json')
            saved = json.loads(settings.read_text())
            endpoints = saved['endpoints']
            if args.stint_home is None and saved.get('stint_home'):
                args.stint_home = Path(saved['stint_home'])
            if not args.map_host:
                args.map_host = saved['host_overrides']
            if not args.stint_home and bool(args.machine) != bool(args.models):
                parser.error('Pass both configuration files, or omit them to reuse the state')
            if args.machine:
                supplied = routes(json.loads(args.machine.read_text()), seed_models(args.models))
                if supplied != [tuple(pair) for pair in endpoints]:
                    parser.error('Supplied endpoints differ from this disk; use its original configuration')
        options, config = machine_network(state, endpoints, args.map_host, args.stint_home, args.web_address)
        OUT.mkdir(parents=True, exist_ok=True)
        with (OUT / '.build-lock').open('a') as build_lock:
            # Builds for distinct machines also use a shared staged Stint source.
            fcntl.flock(build_lock, fcntl.LOCK_EX)
            if not args.no_build:
                if not args.stint_source:
                    parser.error('--stint-source is required when building')
                subprocess.run([sys.executable, SDK / 'build-stint.py', args.stint_source.resolve()], check=True)
                subprocess.run([sys.executable, SDK / 'build.py', SDK / 'trash-sh/Cargo.toml'], check=True)
                subprocess.run([sys.executable, HERE / 'machine/build.py'], check=True)
            image = stage(config, args.no_build, bool(args.web_address))
            if args.stint_home and args.models:
                providers.save_legacy_models(state, args.models)
            if first or args.stint_home:
                routing = {'endpoints': endpoints, 'host_overrides': args.map_host}
                if args.stint_home:
                    routing['stint_home'] = str(args.stint_home.resolve())
                pending = settings.with_suffix('.tmp')
                pending.write_text(json.dumps(routing) + '\n')
                pending.replace(settings)
            if first:
                create_disk(disk, args, ca_name)
            elif not args.no_build:
                update_programs(disk)
        log = args.log or state / f'console-{time.time_ns()}.log'
        devices = ['-device', 'qemu-xhci,id=xhci', '-drive',
                   f'if=none,id=stick,format=raw,file={str(disk).replace(",", ",,")}',
                   '-device', 'usb-storage,bus=xhci.0,drive=stick']
        print(f'Guest console: {log}', flush=True)
        def terminate(signum, frame):
            raise SystemExit(128 + signum)
        signal.signal(signal.SIGTERM, terminate)
        try:
            forward = dict(host_address=args.web_address, host_port=args.web_port, guest_port=8080) if args.web_address else {}
            with network_vm.boot(image, log, devices=devices, user_options=options, **forward) as guest:
                return guest.wait()
        except KeyboardInterrupt:
            return 130


if __name__ == '__main__':
    try:
        sys.exit(main())
    except (ValueError, OSError, KeyError, subprocess.CalledProcessError) as error:
        sys.exit(str(error))
