#!/usr/bin/env python3
"""Runs native programs on the 32-bit x86 kernel in QEMU and reads the verdict from the kernel's log.

  test-native.py HOST DIR [CASE...]     every case by default; HOST and DIR as i586/run-remote.sh takes them
  ACCEL=tcg test-native.py HOST DIR     QEMU's own Pentium, which faults on what KVM lets the host's CPU run

Each case builds its programs for i586/i586-unknown-none.json, refuses any that holds an instruction a Pentium lacks
(check-instructions.py), packs them with init's script (build.sh) and boots the bundle on HOST in 112 MB, as the VAIO has
(run-remote.sh: QEMU never runs on this machine). A case passes when the run ends as it should, the log has the case's
lines in order and nothing in it marks a failure. Every run's log stays in target/i586/native/, named for the case,
KVM or TCG, and the time.

  storage   ramdiskd serves an ext4 image carried as a boot module; fsd checks it and mounts it writable; filetest
            writes through a broker view; init restarts fsd, which unmounts clean, checks and mounts again; filetest
            finds what it wrote
  services  on the same disk: the resource service hands the text corpus its fonts from a pack, the settings service
            writes its store and reads it back through restarts of fsd and of itself, and powerd restarts the machine
  text      the text corpus against the host's goldens (desktop/text/golden): shaping and rasterising on the x87
  network   the network service's own checks with no link: loopback TCP and UDP, an absent driver, a down link
  ui        the toolkit's scenes and the chat window against the host's goldens, with no display
  python    oscar-python (user/python/build.py) runs check.py from the disk, through fsd: the language, big integers,
            exceptions, floats on the x87, the collector growing its heap and freeing it, files, and import; then a
            script that raises and one that exits with a code, each judged by its exit code. memory-check first
            reports what a Python waiting in a script holds
  tls       ring's known answers, and the apps' TLS client against a rustls server in one process for every default
            cipher suite, key-exchange group and kind of server key, timing each handshake (desktop/tls, tls-suites-check)
"""
import os
import re
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
DROSS = HERE.parent
DESKTOP = DROSS / 'desktop'
sys.path[:0] = [str(DESKTOP / 'tools'), str(DROSS / 'rv64')]
import app_catalog  # noqa: E402
import desktop_graph  # noqa: E402
from module import compact  # noqa: E402

ARCH = 'i586'
OUT = DROSS / 'target/i586/native'
RELEASE = Path('target') / app_catalog.NATIVE_TARGET[ARCH] / 'release'
SBIN = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin'))
# The system workspace's programs, by package, and the feature a package's program needs.
SYSTEM = {'ramdiskd': 'ramdiskd', 'fsd': 'fsd', 'filetest': 'filetest', 'powerd': 'powerd', 'initctl-fixture': 'service-check',
          'memory-check': 'service-check'}
FEATURES = {'ramdiskd': 'ramdiskd/native'}
# The desktop's check programs, which the catalog has no recipe for: their package and the feature that builds them.
CHECKS = {'oscar-textcheck': ('oscar-text-native', 'native'), 'oscar-uicheck': ('oscar-ui-native', 'native'),
          'tls-suites-check': ('oscar-tls', 'check')}
# The network service and its check, which netstack3/build-netd.py builds with that workspace's own toolchain.
NETWORK = ('unix-netd', 'loopback-net-test')
NETWORK_RELEASE = DROSS / 'netstack3/target/service-build' / ARCH / app_catalog.NATIVE_TARGET[ARCH] / 'release'
# The fonts the checks take, in the order desktop/text-native/qemu-init.conf and desktop/ui-native/qemu-init.conf give them.
FONTS = ['NotoSans-Regular.ttf', 'NotoSansMono-Regular.ttf', 'NotoSansArabic-Regular.ttf', 'NotoSansHebrew-Regular.ttf',
         'NotoSansDevanagari-Regular.ttf', 'NotoSansThai-Regular.ttf', 'NotoSansCJKjp-Regular.otf']
FILE_FONTS = ' '.join(f'@module/{name}=file/{name}' for name in FONTS)
# The resource service copies each file it shares into memory of its own (desktop/resources), so the pack leaves out the
# CJK font: 16 MiB twice over does not fit beside the services in 112 MB. The text check is given it as a module.
CJK = FONTS[-1]
PACKED = FONTS[:-1]
EMOJI = '@module/NotoEmoji-Regular.ttf=emoji @module/NotoSansSymbols2-Regular.ttf=symbols'
MEMORY = 'native-check memory-check 0 @boot-log=system'
DISK = '''channel disk
channel fsadmin
channel fsready
service ramdiskd @disk=disk @module/disk.ext4=image
'''
RESTART = 'native-check initctl-fixture 0 @{0}=initctl %role=restart %target={1}'
CASES = {
    'storage': (DISK + f'''channel first
channel second
channel control
initctl control
broker @fsadmin=admin/files @first=view/first @second=view/second %rules/first=files:files %rules/second=files:files
service fsd @disk=block @fsadmin=services @fsready=ready %writable=1 %check=1 %files-root=/docs %epoch=$boot-epoch
wait fsready 30000
{MEMORY} %at=mounted %least=32
native-check filetest 0 @first=files-view %phase=write
{RESTART.format('control', 'fsd')}
native-check filetest 0 @second=files-view %phase=verify
{MEMORY} %at=verified %least=32
reboot
''', ['ramdiskd: .* 16 MiB: a new disk', 'fsd: check: clean', 'fsd: ext4 ready', 'filetest: 0 failed', 'fsd: stopping: unmounted clean',
      'init: service fsd: start 2', 'fsd: check: clean', 'fsd: ext4 ready', 'the large file lasted', 'filetest: 0 failed',
      'init: all checks passed']),
    'services': (DISK + f'''channel control
channel again
channel settingsadmin
channel settingsview
channel resourcesadmin
channel reader
channel powersystem
channel powerready
initctl control
initctl again
broker @fsadmin=admin/files @settingsadmin=admin/settings @settingsview=view/settingsd %rules/settingsd=settings:files,files:files @resourcesadmin=admin/resources @reader=view/reader %rules/reader=desktop/resources:resources
service powerd @resource/system=system-reset @powersystem=system @powerready=ready
require powerready 5000 7265616479
service fsd @disk=block @fsadmin=services @fsready=ready %writable=1 %check=1 %files-root=/docs %settings-root=/settings %epoch=$boot-epoch
wait fsready 30000
service oscar-resourced @resourcesadmin=admin @module/fonts.pack=fonts-pack
service oscar-settingsd @settingsadmin=admin @settingsview=services
{MEMORY} %at=services %least=8
native-check oscar-textcheck 0 @reader=resources {EMOJI} @module/NotoSans-Regular.ttf=file/NotoSans-Regular.ttf @module/{CJK}=file/{CJK}
{MEMORY} %at=fonts-shared %least=6
{RESTART.format('control', 'fsd')}
{RESTART.format('again', 'oscar-settingsd')}
sleep 3000
{MEMORY} %at=restarted %least=6
reboot powersystem
''', ['require powerready 5000 7265616479: Ok\\("ready"\\)', 'fsd: ext4 ready', 'settingsd: store read',
      "settingsd: imported the user's earlier settings", f'resourced: shares fonts/{PACKED[-1]}', 'textcheck: ok',
      'fsd: stopping: unmounted clean', 'init: service fsd: start 2', 'fsd: check: clean', 'fsd: ext4 ready', 'settingsd: store read',
      'settingsd: serving, run 2', 'init: all checks passed', 'powerd: Restart through the kernel']),
    'text': (f'''native-check oscar-textcheck 0 {EMOJI} {FILE_FONTS}
{MEMORY} %at=rendered %least=48
reboot
''', ['textcheck: [0-9]+ faces in [0-9]+ us; rejected \\[\\]', 'textcheck: corpus cold: [0-9]+ cases', 'textcheck: corpus cached: [0-9]+ cases',
      'textcheck: emoji layout [0-9]+ us, missing 0,', 'textcheck: ok', 'init: all checks passed']),
    'network': (f'''native-check loopback-net-test 0 @module/unix-netd=netd-image
{MEMORY} %at=stopped %least=64
reboot
''', ['loopback-net-test: ALL PASSED', 'init: all checks passed']),
    'python': ('''channel disk
channel fsadmin
channel fsready
channel waits
channel check
channel fails
channel exits
service ramdiskd @disk=disk @module/python.ext4=image
broker @fsadmin=admin/files @waits=view/waits @check=view/check @fails=view/fails @exits=view/exits %rules/waits=files:files %rules/check=files:files %rules/fails=files:files %rules/exits=files:files
service fsd @disk=block @fsadmin=services @fsready=ready %writable=1 %check=1 %files-root=/docs %epoch=$boot-epoch
wait fsready 30000
native oscar-python waits.py @waits=files-view
sleep 3000
''' + f'''{MEMORY} %at=python-waiting %least=32
''' + '''native-check oscar-python 0 check.py @check=files-view
native-check oscar-python 1 fails.py @fails=files-view
native-check oscar-python 7 exits.py @exits=files-view
''' + f'''{MEMORY} %at=python %least=32
reboot
''', ['fsd: ext4 ready', 'python check: ok', 'oscar-python check.py.* exited with Ok\\(0\\)', 'ValueError: on purpose',
      'oscar-python fails.py.* exited with Ok\\(1\\)', 'oscar-python exits.py.* exited with Ok\\(7\\)', 'init: all checks passed']),
    'ui': (f'''native-check oscar-uicheck 0 {FILE_FONTS}
{MEMORY} %at=rendered %least=48
reboot
''', ['uicheck: 7 fonts', 'uicheck: ok', 'init: all checks passed']),
    'tls': (f'''native-check tls-suites-check 0
{MEMORY} %at=handshakes %least=64
reboot
''', ['tls-suites-check: aes-128-gcm: ok', 'tls-suites-check: ecdsa p-256 sha-256: ok',
      'tls-suites-check: 3 cipher suites, 3 key-exchange groups, 4 kinds of server key',
      'tls-suites-check: 36 of 36 handshakes: ok', 'tls-suites-check: ALL PASSED', 'init: all checks passed']),
}
# What a log never has when all went well; the settings service imports the old files once, before its store has them.
FAILURES = re.compile('panic|FAIL|MISMATCH|STALE')
ONCE = "settingsd: imported the user's earlier settings"
# How run-qemu.sh says a run ended: by init, with every check passed, or (QEMU has -no-reboot) by powerd's restart of
# the machine, which a script asks for with `reboot CHANNEL`.
PASSED, RESTARTED = 'run-qemu.sh: passed', 'run-qemu.sh: QEMU exited with 0'


def run(*command, **arguments):
    return subprocess.run([str(word) for word in command], cwd=DROSS, check=True, **arguments)


def cargo(*arguments):
    run('cargo', 'build', '--locked', '--release', *app_catalog.native_target(ARCH), *arguments,
        env={**os.environ, **app_catalog.native_environment(ARCH)})


def build(programs):
    """Builds `programs` and returns each one's ELF."""
    system = sorted({SYSTEM[name] for name in programs if name in SYSTEM})
    if system:
        features = [FEATURES[package] for package in system if package in FEATURES]
        cargo(*[word for package in system for word in ('-p', package)], *(['--features', ','.join(features)] if features else []))
    built = {name: DROSS / RELEASE / name for name in programs if name in SYSTEM}
    if programs & set(NETWORK):
        run(sys.executable, 'netstack3/build-netd.py', '--arch', ARCH)
        built.update({name: NETWORK_RELEASE / name for name in NETWORK})
    for name in programs - built.keys():
        if name in CHECKS:
            package, feature = CHECKS[name]
            cargo('--manifest-path', 'desktop/Cargo.toml', '-p', package, '--features', feature, '--bin', name)
            built[name] = DESKTOP / RELEASE / name
        else:
            recipe = app_catalog.recipe(name, ARCH)
            run(*recipe.command, env={**os.environ, **recipe.environment})
            built[name] = recipe.output
    return built


def disk(name='disk.ext4'):
    """The disk user/filetest expects (linux/rwfs/native-files-test.py), 16 MiB: its files under /docs, one outside,
    and links that lead out, stay in and go up. `python.ext4` adds Python's checks and their scripts to /docs."""
    image = OUT / name
    image.unlink(missing_ok=True)
    with tempfile.TemporaryDirectory() as tree:
        tree = Path(tree)
        (tree / 'docs/sub').mkdir(parents=True)
        (tree / 'secret.txt').write_text('secret\n')
        (tree / 'docs/hello.txt').write_text('hello\n')
        (tree / 'docs/sub/note.txt').write_text('note\n')
        if name == 'python.ext4':
            for script in ('check.py', 'helper.py'):
                (tree / 'docs' / script).write_bytes((DROSS / 'user/python' / script).read_bytes())
            (tree / 'docs/fails.py').write_text('raise ValueError("on purpose")\n')
            (tree / 'docs/exits.py').write_text('import sys\nsys.exit(7)\n')
            # What Python holds at its start, measured while it waits: the modules check.py uses, imported.
            (tree / 'docs/waits.py').write_text('import gc, json, math, re, struct, sys, oscar\noscar.sleep_ms(8000)\n')
        run(sys.executable, 'linux/mkroot.py', image, 16, tree, stdout=subprocess.DEVNULL)
    for link, target in [('/docs/link', '/secret.txt'), ('/docs/inside', 'hello.txt'), ('/docs/up', '/'), ('/docs/sub/back', '..')]:
        run(SBIN / 'debugfs', '-w', '-R', f'symlink {link} {target}', image, capture_output=True)
    return image


def font(name):
    return next(path for path in (DESKTOP / 'fonts' / name, DESKTOP / 'fonts/cjk' / name) if path.exists())


def bundle(case, conf):
    """Builds the case's bundle, target/i586/native-CASE.bundle: the programs its script starts and the modules it
    grants, by name."""
    lines = [line.split() for line in conf.splitlines()]
    granted = sorted(set(re.findall(r'@module/(\S+?)=', conf)))
    programs = {words[1] for words in lines if words[0] in ('service', 'native', 'native-check')} | set(NETWORK).intersection(granted)
    built = build(programs)
    run(sys.executable, 'i586/check-instructions.py', *built.values(), stdout=subprocess.DEVNULL)
    modules = OUT / 'modules'
    modules.mkdir(parents=True, exist_ok=True)
    items = []
    for name, elf in sorted(built.items()):
        (modules / name).write_bytes(compact(elf.read_bytes()))
        items.append(f'{name}={modules / name}')
    for name in (name for name in granted if name not in built):
        if name in ('disk.ext4', 'python.ext4'):
            path = disk(name)
        elif name == 'fonts.pack':
            path = OUT / name
            path.write_bytes(desktop_graph.pack({each: font(each).read_bytes() for each in PACKED}))
        else:
            path = font(name)
        items.append(f'{name}={path}')
    script = OUT / f'{case}.conf'
    script.write_text(conf)
    run('i586/build.sh', 'bundle', f'native-{case}', script, *items, stdout=subprocess.DEVNULL)
    # build.sh builds init and the service supervisor, which every bundle has.
    run(sys.executable, 'i586/check-instructions.py', DROSS / RELEASE / 'init', DROSS / RELEASE / 'serviced', stdout=subprocess.DEVNULL)


def judge(conf, wanted, said, log):
    """What is wrong with a run, as a list: empty when the case passed. `said` is what run-qemu.sh reported."""
    text = log.read_text(errors='replace')
    ending = RESTARTED if re.search('^reboot \\S', conf, re.M) else PASSED
    problems = [] if ending in said else [f'no `{ending}`: {" ".join(said.split()[-8:])}']
    problems += [f'the log has `{line.strip()[:160]}`' for line in text.splitlines() if FAILURES.search(line)]
    at = 0
    for pattern in wanted:
        found = re.compile(pattern).search(text, at)
        if not found:
            problems.append(f'the log lacks `{pattern}` after what came before it')
            break
        at = found.end()
    if text.count(ONCE) > 1:
        problems.append(f'`{ONCE}` more than once: the store was not read back')
    return problems


def main():
    if len(sys.argv) < 3 or any(case not in CASES for case in sys.argv[3:]):
        raise SystemExit(f'usage: test-native.py HOST DIR [{" | ".join(CASES)}]...')
    host, directory, cases = sys.argv[1], sys.argv[2], sys.argv[3:] or list(CASES)
    tcg = os.environ.get('ACCEL') == 'tcg'
    stamp = time.strftime('%Y%m%d-%H%M%S')
    OUT.mkdir(parents=True, exist_ok=True)
    run('desktop/fonts/fetch.sh', stdout=subprocess.DEVNULL)
    failed = []
    for case in cases:
        conf, wanted = CASES[case]
        bundle(case, conf)
        log = OUT / f'{case}-{"tcg" if tcg else "kvm"}-{stamp}.log'
        said = subprocess.run([HERE / 'run-remote.sh', host, directory, f'native-{case}', log], stderr=subprocess.PIPE, text=True,
                              env={'TIMEOUT': '900' if tcg else '240', **os.environ}).stderr
        problems = judge(conf, wanted, said, log)
        memory = re.findall(r'memory-check: (\S+: [0-9]+ MiB free of [0-9]+)', log.read_text(errors='replace'))
        print(f'{case}: {"FAILED" if problems else "passed"}; {"; ".join(memory)}; {log.relative_to(DROSS)}')
        for problem in problems:
            print(f'  {problem}')
        if problems:
            failed.append(case)
    if failed:
        raise SystemExit(f'failed: {" ".join(failed)}')


if __name__ == '__main__':
    main()
