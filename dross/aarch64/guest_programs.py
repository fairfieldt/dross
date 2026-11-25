"""The cargo builds behind the native programs an AArch64 VM test packs. guest.Guest builds every program it packs from
target/aarch64-unknown-none/release (NATIVE) or desktop/target/aarch64-unknown-none/release (DESKTOP) before it boots,
one cargo call per workspace and feature set, so a test never packs a missing or stale program. A packed program with
no entry here stops the test before boot; other packed files must exist, and a missing one names what makes it."""
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'desktop/tools'))
import app_catalog

TARGET = 'aarch64-unknown-none'
NATIVE = ROOT / 'target' / TARGET / 'release'
DESKTOP = ROOT / 'desktop/target' / TARGET / 'release'
UNIX = ROOT / 'unix/target/aarch64'
NETSTACK = ROOT / 'netstack3/target' / TARGET / 'release'
# As aarch64/build.sh builds: run from dross/, so dross/.cargo/config.toml gives the target's flags.
CARGO = ['cargo', 'build', '--locked', '--release', '--target', TARGET, '--config', 'profile.release.debug=0']

# Programs of the dross/ workspace: program -> its cargo arguments.
NATIVE_PROGRAMS = {
    'init': ['-p', 'init'],
    'unixd': ['-p', 'dross-unixd'],
    'fsd': ['-p', 'fsd'],
    'block-relay': ['-p', 'fsd'],
    'serviced': ['-p', 'dross-serviced'],
    'job-test': ['-p', 'job-test'],
    **{name: ['-p', 'service-check'] for name in ['service-check', 'eth-relay', 'audio-fake', 'audio-check',
                                                  'location-check', 'zero-check', 'hung-fs', 'initctl-fixture', 'crash-check',
                                                  'seat-relay', 'files-check', 'native-provider-check']},
    'virtiod': ['-p', 'virtiod', '--features', 'native'],
    'ramdiskd': ['-p', 'ramdiskd', '--features', 'native'],
    'powerd': ['-p', 'powerd', '--features', 'native'],
    'mic-fake': ['-p', 'audiod', '--features', 'native'],
    'wifi-fake': ['-p', 'oscar-wifi-control', '--features', 'native'],
    'camera-fake': ['-p', 'oscar-camera', '--features', 'native'],
    'camera-check': ['-p', 'oscar-camera', '--features', 'native'],
    'bluetooth-store-check': ['-p', 'oscar-bluetooth-control', '--features', 'native'],
    'bluetooth-reconnect-check': ['-p', 'oscar-bluetooth-control', '--features', 'native'],
    'modemd': ['-p', 'modemd', '--features', 'native'],
}
# Programs of the desktop/ workspace: the catalog's apps and services as desktop/tools/app_catalog.py builds them, and the
# desktop itself and the test programs, which the catalog doesn't list.
DESKTOP_PROGRAMS = {
    **app_catalog.NATIVE_CARGO,
    **{name: ['-p', 'oscar-desktop-native', '--features', 'native']
       for name in ['oscar-session', 'oscar-windowd', 'oscar-screenshot', 'oscar-draincheck']},
    'oscar-launcher': ['-p', 'oscar-launcher', '--features', 'native'],
    'oscar-jobcheck': ['-p', 'oscar-launcher', '--features', 'native'],
    **{name: ['-p', 'oscar-tray', '--features', 'native'] for name in ['tray-power-fake', 'tray-volume-fake', 'tray-mic-fake']},
}
WORKSPACES = {NATIVE.resolve(): ('dross/', [], {}, NATIVE_PROGRAMS, 'NATIVE_PROGRAMS'),
              DESKTOP.resolve(): ('desktop/', ['--manifest-path', 'desktop/Cargo.toml'], app_catalog.native_environment('aarch64'),
                        DESKTOP_PROGRAMS, 'DESKTOP_PROGRAMS (or app_catalog.NATIVE_CARGO for a catalog program)')}
# What makes the other files tests pack, for a missing one: the first place that holds it.
MAKERS = [(UNIX / 'native', 'python3 netstack3/build-netd.py --arch aarch64'),
          (UNIX, 'python3 unix/build.py --arch aarch64'),
          (NETSTACK, 'in netstack3/: cargo build --locked --release --target aarch64-unknown-none -p oscar-netd '
                     '--bin unix-netd --bin two-link-check'),
          (ROOT / 'target/dross-aarch64.Image', 'sh aarch64/build.sh virtio'),
          (ROOT / 'desktop/fonts', 'sh desktop/fonts/fetch.sh')]

# The cargo calls this run has made already. A call builds what one guest packs, the same each time that guest boots:
# which packages share a call decides their dependencies' features, so a call never depends on what ran before it.
built = set()


def split(arguments, program):
    """A table entry as (package, features, other options such as --no-default-features), without its --bin/--bins:
    each program is built by its own --bin."""
    words, package, features, options = list(arguments), None, [], []
    while words:
        word = words.pop(0)
        if word == '-p':
            package = words.pop(0)
        elif word == '--features':
            features += words.pop(0).split(',')
        elif word == '--bin':
            words.pop(0)
        elif word != '--bins':
            options.append(word)
    if package is None:
        raise SystemExit(f'aarch64/guest_programs.py: the entry for {program} names no package')
    return package, tuple(sorted(features)), tuple(options)


def plan(paths):
    """The cargo calls that make the programs among `paths`: [(command, environment)], one per workspace and feature
    set. Stops, naming the program and the table to add it to, at one with no entry."""
    groups = {}
    for path in paths:
        directory = Path(path).parent.resolve()
        if directory not in WORKSPACES:
            continue
        name = Path(path).name
        workspace, manifest, environment, table, where = WORKSPACES[directory]
        if name not in table:
            raise SystemExit(f'{path}: no build for {name} in the {workspace} workspace; add it to {where} in '
                             f'aarch64/guest_programs.py')
        package, features, options = split(table[name], name)
        packages, names = groups.setdefault((str(directory), features, options), ({}, {}))
        packages[package] = None
        names[name] = None
    calls = []
    for (directory, features, options), (packages, names) in sorted(groups.items()):
        workspace, manifest, environment, table, where = WORKSPACES[Path(directory)]
        command = [*CARGO, *manifest, *options]
        for package in packages:
            command += ['-p', package]
        if features:
            # Each package's own: one call may build several.
            command += ['--features', ','.join(f'{package}/{feature}' for package in packages for feature in features)]
        for name in names:
            command += ['--bin', name]
        calls.append((command, environment))
    return calls


def build(paths):
    """Builds every program among `paths` that cargo makes (see the module's docstring), then checks every path
    exists. Returns `paths`."""
    paths = [Path(path) for path in paths]
    for command, environment in plan(paths):
        if tuple(command) in built:
            continue
        print('+', ' '.join(command), flush=True)
        result = subprocess.run(command, cwd=ROOT, env={**os.environ, **{k: str(v) for k, v in environment.items()}})
        if result.returncode != 0:
            raise SystemExit(f'building the test\'s programs failed ({result.returncode}): {" ".join(command)}')
        built.add(tuple(command))
    for path in paths:
        if not path.exists():
            maker = next((command for place, command in MAKERS if path.resolve().is_relative_to(place.resolve())), None)
            raise SystemExit(f'{path} is missing' + (f'; it is made by `{maker}`' if maker else ''))
    return paths
