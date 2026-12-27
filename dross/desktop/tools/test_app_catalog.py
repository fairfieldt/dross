#!/usr/bin/env python3
"""The one app catalog: it is consistent, every platform builder takes its apps from it, and the image check catches an
image that differs from it. Source-only; builds nothing."""
import ast
import copy
import io
import re
import struct
import sys
import tarfile
import tempfile
import unittest
from unittest import mock
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import app_catalog

DROSS = app_catalog.DROSS
# Every builder that makes a desktop image, and the shared tools they use.
BUILDERS = ['deck/build-desktop.py', 'desktop/tools/build-mac-desktop.py', 'rv64/build-graph.py', 'aarch64/build-desktop.py',
            'aarch64/apple/desktop.py', 'desktop/tools/package_apps.py', 'desktop/tools/ship.py', 'i586/build-graph.py']


def bundle(modules):
    """A DROSSBND bundle inside a fake EFI, as deck/build.py packages one."""
    data = io.BytesIO()
    data.write(b'MZ fixture loader' + b'\0' * 15 + b'DROSSBND')
    for name, content in modules.items():
        data.write(struct.pack('<H', len(name)) + name.encode() + struct.pack('<Q', len(content)) + content)
    data.write(struct.pack('<H', 0) + b'trailing loader bytes')
    return data.getvalue()


RECEIVES = ['native fsd @disk=block %files-root=/home %programs-root=/oscar',
            'broker @services=view/desktop %rules/desktop=programs:files,files:files',
            'start /usr/sbin/dropbear -F -s -p 22 -r /tmp/hostkey']


def root(names, links=None):
    data = io.BytesIO()
    with tarfile.open(fileobj=data, mode='w') as tar:
        for name, target in (links or {}).items():
            info = tarfile.TarInfo(name)
            info.type, info.linkname = tarfile.SYMTYPE, target
            tar.addfile(info)
        for name in names:
            info = tarfile.TarInfo(name)
            if name == 'oscar':
                info.type, info.linkname = tarfile.SYMTYPE, '/disk/oscar'
            tar.addfile(info, io.BytesIO(b''))
    return data.getvalue()


def image(name, inputs=(), launcher='service oscar-launcher %shipped=/oscar/bin/3/oscar-launcher @launch=windowd @module/apps.conf=apps'):
    shipped = app_catalog.platform(name, inputs)
    modules = {program: b'\x7fELF fixture' for program in shipped.programs}
    places = app_catalog.tool_places(name)
    modules['rootfs.tar'] = root(['oscar', 'etc/dross-platform', *[p for p, target in places.items() if target is None]],
                                 {p: target for p, target in places.items() if target})
    modules.update({module: path.read_bytes() for module, path in shipped.grant_files.items()})
    modules.update({'oscar-launcher': b'\x7fELF launcher', 'apps.conf': app_catalog.apps_conf(name, inputs),
                    'init.conf': '\n'.join([*RECEIVES, f'{launcher} %start=terminal']).encode() + b'\n'})
    return modules


class Catalog(unittest.TestCase):
    def test_it_loads_and_validates(self):
        catalog = app_catalog.load()
        self.assertGreaterEqual(len(catalog['apps']), 13)
        self.assertEqual(set(catalog['platforms']), {'deck', 'indite', 'five', 'aarch64', 'x86-vm', 'hallow', 'phone', 'vaio', 'q800'})

    def test_every_xtask_desktop_is_a_catalog_platform(self):
        source = (DROSS / 'xtask/src/main.rs').read_text()
        body = source[source.index('fn desktop_image'):]
        body = body[:body.index('\n}\n')]
        named = set(re.findall(r'"([a-z0-9-]+)"', body.split('match o.platform')[1])) - {'--check', '--bench', '--s3-cycles'}
        # five-vm is Five's graph on QEMU and carries Five's catalog (xtask's image check maps it to five), as vaio-vm
        # does the VAIO's.
        named = {{'five-vm': 'five', 'vaio-vm': 'vaio'}.get(name, name) for name in named}
        platforms = app_catalog.load()['platforms']
        self.assertEqual(named, set(platforms))

    def test_every_platform_ships_every_app_or_says_why(self):
        catalog = app_catalog.load()
        for name in catalog['platforms']:
            shipped = app_catalog.platform(name)
            ids = {entry.id for entry in shipped.entries}
            self.assertEqual(ids | set(shipped.excluded), set(catalog['apps']), name)
            self.assertFalse(ids & set(shipped.excluded))
            for app, reason in shipped.excluded.items():
                self.assertGreater(len(reason), 20, (name, app))

    def test_every_shipped_program_has_one_recipe_per_architecture(self):
        for name in app_catalog.load()['platforms']:
            shipped = app_catalog.platform(name, {'browser', 'agx'})
            for program in shipped.programs:
                step = app_catalog.recipe(program, shipped.arch)
                if step is None:
                    self.assertEqual(program, 'oscar-browser-window')
                    continue
                self.assertTrue(step.output.is_relative_to(DROSS), program)
                if step.command[0] == 'sh' or step.command[0] == sys.executable:
                    self.assertTrue((DROSS / step.command[1]).is_file(), step.command)

    def test_m68k_build_with_desktop_without_toolkit(self):
        import tempfile
        from unittest import mock
        target = app_catalog.native_target('m68k')
        self.assertEqual(Path(target[target.index('--target') + 1]), DROSS / 'm68k/toolchain/m68040-dross.json')
        environment = app_catalog.native_environment('m68k')
        self.assertEqual(environment['RUSTUP_TOOLCHAIN'], app_catalog.M68K_TOOLCHAIN)
        self.assertEqual(environment['RUSTC_WRAPPER'], str(DROSS / 'm68k/toolchain/rustc-wrapper.sh'))
        shipped = app_catalog.platform('q800')
        own = {'oscar-session': ['-p', 'oscar-desktop-native', '--features', 'native', '--bin', 'oscar-session']}
        calls = []
        with tempfile.TemporaryDirectory() as folder:
            env = {'CARGO_TARGET_DIR': folder, 'CARGO_ENCODED_RUSTFLAGS': 'caller-flags'}
            paths = app_catalog.build('q800', environment=env, desktop=own, run=lambda command, **kwargs: calls.append((command, kwargs)))
            for program in [*shipped.programs, 'oscar-session']:
                self.assertEqual(paths[program], Path(folder) / 'm68040-dross/release' / program)
            self.assertEqual(len(calls), len(shipped.programs) + 1)
            for command, kwargs in calls:
                self.assertIn(str(DROSS / 'm68k/toolchain/m68040-dross.json'), command)
                self.assertEqual(kwargs['env']['CARGO_ENCODED_RUSTFLAGS'], 'caller-flags')
                self.assertEqual(kwargs['env']['RUSTUP_TOOLCHAIN'], app_catalog.M68K_TOOLCHAIN)
            with mock.patch.dict(app_catalog.os.environ, {'CARGO_TARGET_DIR': folder}):
                self.assertEqual(app_catalog.desktop_recipe('oscar-session', own['oscar-session'], 'm68k').output,
                                 Path(folder) / 'm68040-dross/release/oscar-session')

    def test_one_source_and_feature_set_per_program(self):
        # Architectures differ only in target and toolchain, never in what is built.
        for program in app_catalog.NATIVE_CARGO | app_catalog.LINUX_CARGO:
            built = set()
            arches = app_catalog.ARCHES if program in app_catalog.NATIVE_CARGO else app_catalog.LINUX_TARGET
            for arch in arches:
                command = app_catalog.recipe(program, arch).command
                target = command.index('--target')
                built.add(tuple(word for i, word in enumerate(command[target + 2:])))
            self.assertEqual(len(built), 1, program)

    def test_launcher_lists_parse(self):
        for name in app_catalog.load()['platforms']:
            for row in app_catalog.entries(app_catalog.apps_conf(name, {'browser'})):
                self.assertGreaterEqual(len(row), 6, row)
                self.assertIn(row[2], ('native', 'linux'))
                self.assertRegex(row[3], r'^\d+x\d+$')
                self.assertTrue(row[4] == '-' or {w.split(':')[0] for w in row[4].split(',')} <= set(app_catalog.REACH), row)
            for part in ('oscar-tray', 'oscar-settingsd'):
                self.assertNotIn(f' {part} ', app_catalog.apps_conf(name).decode())

    def test_settings_reaches_wifi_and_settingsd_and_only_desktop_parts_are_unlisted(self):
        catalog = app_catalog.load()
        self.assertEqual(catalog['apps']['settings']['reach'], ['bluetooth', 'wifi', 'settings', 'resources'])
        self.assertIs(catalog['apps']['settingsd']['listed'], False)
        c = copy.deepcopy(catalog)
        c['apps']['notepad']['listed'] = False
        self.assertIn('notepad: only desktop parts are unlisted', app_catalog.validate(c))

    def test_quake_is_one_engine(self):
        # The native vkQuake where the platform has a Vulkan driver; elsewhere left out with its reason.
        for name in app_catalog.load()['platforms']:
            shipped = app_catalog.platform(name)
            quake = [entry for entry in shipped.entries if 'quake' in entry.id]
            if 'quake' in shipped.excluded:
                self.assertEqual(quake, [], name)
            else:
                self.assertEqual([(e.id, e.program, e.runs) for e in quake], [('quake', 'oscar-quake', 'native')], name)
        for name in ['aarch64', 'five']:
            self.assertTrue(app_catalog.platform(name).excluded['quake'].startswith('No Vulkan driver here yet'), name)
            self.assertNotIn('quake ', app_catalog.apps_conf(name).decode())

    def test_apps_md_shows_the_catalog(self):
        self.assertIn(app_catalog.table(), (DROSS / 'desktop/APPS.md').read_text())

    def test_every_hallow_image_has_the_native_quake_and_the_browser(self):
        # No build input turns them on or off: every hallow image runs the GPU and carries the whole catalog.
        line = [r for r in app_catalog.entries(app_catalog.apps_conf('hallow')) if r[0] == 'quake']
        self.assertEqual(line, [['quake', 'oscar-quake', 'native', '960x600', 'gpu,audio,folder:Quake', 'Quake']])
        shipped = app_catalog.platform('hallow')
        self.assertLessEqual({'oscar-quake', 'oscar-browser-window'}, shipped.programs)
        self.assertEqual(shipped.excluded, {})
        modules = image('hallow', ())
        self.assertEqual(app_catalog.check('hallow', modules), [])
        # An image without the browser fails the check, rather than ship an app fewer.
        del modules['oscar-browser-window']
        self.assertIn('missing program oscar-browser-window', app_catalog.check('hallow', modules))

    def test_phone_keeps_the_browser_on_its_disk(self):
        phone = app_catalog.platform('phone')
        # The browser and the helper only it uses, Python and its terminal, the large network apps and Six, Photobooth,
        # and with the Linux root on the disk every Linux program; its image lists the apps but carries none of them.
        self.assertEqual(phone.disk_programs, {'oscar-browser-window', 'oscar-native-supervisor', 'oscar-python',
                                               'oscar-terminal', 'oscar-term', 'oscar-doom', 'six-run',
                                               'oscar-webb3', 'oscar-lichess', 'oscar-rag', 'oscar-six', 'oscar-photobooth',
                                               *app_catalog.LADYBIRD_PROGRAMS})
        self.assertTrue(phone.linux_on_disk)
        self.assertNotIn('oscar-six', app_catalog.image_apps('phone')[1])
        self.assertIn('oscar-scrawl', app_catalog.image_apps('phone')[1])
        listed, carried = app_catalog.image_apps('phone')
        self.assertIn('oscar-browser-window', listed)
        self.assertFalse(phone.disk_programs & set(carried))
        self.assertEqual(app_catalog.platform('hallow').disk_programs, set())

    def test_browser_is_no_build_option(self):
        # Every image builder takes the browser as a required input (browser_input.py); no input brings it in.
        for name in ['aarch64', 'hallow', 'phone']:
            self.assertIn('browser', [e.id for e in app_catalog.platform(name).entries])
        for spec in app_catalog.load()['platforms'].values():
            self.assertNotIn('unless', spec.get('exceptions', {}).get('browser', {}))


class Validation(unittest.TestCase):
    def mutate(self, change):
        catalog = copy.deepcopy(app_catalog.load())
        change(catalog)
        return app_catalog.validate(catalog)

    def test_disk_names_shipped_apps(self):
        self.assertTrue(self.mutate(lambda c: c['platforms']['phone'].update(disk=['nothing'])))
        self.assertTrue(self.mutate(lambda c: c['platforms']['phone'].update(disk=['quake'])))
        # The Linux root goes on the disk only where Linux programs run.
        self.assertTrue(self.mutate(lambda c: c['platforms']['hallow'].update(provides=['files'], disk=['linux-root'],
                                                                               exceptions={})))
        self.assertTrue(any('does not provide linux' in p for p in self.mutate(
            lambda c: c['platforms']['phone'].update(provides=['files', 'touch']))))

    def test_valid(self):
        self.assertEqual(self.mutate(lambda c: None), [])

    def test_exception_needs_a_reason(self):
        def change(c):
            c['platforms']['five']['exceptions']['tray']['reason'] = ''
        self.assertTrue(any('needs a reason' in p for p in self.mutate(change)))

    def test_missing_capability_needs_an_exception(self):
        def change(c):
            del c['platforms']['aarch64']['exceptions']['quake']
        self.assertTrue(any('quake needs vulkan' in p for p in self.mutate(change)))

    def test_unknown_names(self):
        for change in [lambda c: c['apps']['doom'].update(needs=['smell']),
                       lambda c: c['apps']['doom'].update(reach=['teleport']),
                       lambda c: c['platforms']['deck'].setdefault('exceptions', {}).update(nothing={'reason': 'x' * 30}),
                       lambda c: c['platforms']['five']['exceptions']['quake'].update(instead='oscar-quake'),
                       lambda c: c['apps']['doom']['on'] if False else c['apps']['doom'].update(on={'x86_64': {'size': '1x1'}})]:
            self.assertTrue(self.mutate(change))


class NoBuilderKeepsItsOwnList(unittest.TestCase):
    def test_builders_use_the_catalog(self):
        programs = {spec['program'] for spec in app_catalog.load()['apps'].values()} | {'six-run', 'oscar-terminal'}
        for builder in BUILDERS:
            text = (DROSS / builder).read_text()
            # Reading a list kept in the repository, rather than generating one.
            self.assertIsNone(re.search(r"desktop/oscar/apps\.conf|/ 'oscar/apps\.conf'", text), builder)
            if builder != 'desktop/tools/build-mac-desktop.py':
                self.assertIn('app_catalog', text, builder)
            # A list, tuple, set or dict naming several apps is an app list of its own.
            for node in ast.walk(ast.parse(text)):
                if isinstance(node, (ast.List, ast.Tuple, ast.Set, ast.Dict)):
                    items = node.keys if isinstance(node, ast.Dict) else node.elts
                    named = {item.value for item in items if isinstance(item, ast.Constant) and item.value in programs}
                    self.assertLess(len(named), 3, f'{builder}:{node.lineno} lists apps: {sorted(named)}')

    def test_no_hand_kept_launcher_list(self):
        self.assertFalse((DROSS / 'desktop/oscar/apps.conf').exists())

    def test_ship_tables_by_architecture(self):
        table, unbuilt = app_catalog.ship_programs('aarch64')
        self.assertIn('oscar-gps', table)
        self.assertIn('--bin', table['oscar-webb3'][0])
        self.assertIn('aarch64-unknown-none', table['oscar-webb3'][0])
        # Scripts that build from this tree alone run as their recipes, for the phone's disk.
        self.assertEqual(table['oscar-python'][0].command[-2:], ['user/python/build.py', 'aarch64'])
        self.assertEqual(table['oscar-doom'][0].environment, {'DROSS_LINUX_ARCH': 'aarch64'})
        self.assertEqual(set(unbuilt), {'oscar-browser-window'})
        # Native Quake, one binary per architecture: ship.py runs its build script told the architecture.
        self.assertEqual(table['oscar-quake'][0][1:], ('--arch', 'aarch64'))
        x86, _ = app_catalog.ship_programs('x86_64')
        self.assertEqual(x86['oscar-quake'][0][1:], ('--arch', 'x86_64'))

    def test_phone_images_carry_native_apps_and_the_list(self):
        import ship
        listed, recipes, grants, environment = ship.image_apps('phone')
        self.assertEqual(listed, [e.program for e in app_catalog.platform('phone').entries if e.listed])
        self.assertIn('oscar-gps', listed)
        self.assertNotIn('six-run', recipes)  # Six's Linux helper: on the phone's disk, with its Linux root
        self.assertEqual(grants['apps.conf'][1], 'apps')
        self.assertEqual(grants['apps.conf'][0].read_bytes(), app_catalog.apps_conf('phone'))
        self.assertIn('CC_aarch64_unknown_none', environment)

    def test_linux_apps_need_linux(self):
        catalog = copy.deepcopy(app_catalog.load())
        catalog['platforms']['aarch64']['provides'].remove('linux')
        self.assertTrue(any('doom needs linux' in p for p in app_catalog.validate(catalog)))

    def test_ship_table_builds_before_it_takes(self):
        import ship
        names = list(ship.PROGRAMS)
        built = [n for n, (recipe, _) in ship.PROGRAMS.items() if recipe is not None]
        self.assertEqual(names[:len(built)], built)

    def test_ship_table_is_the_catalog(self):
        import ship
        # Besides the apps, the machine's Vulkan driver module (toolchain/driver-module) and the test programs.
        tests = {spec['program'] for spec in app_catalog.load().get('tests', {}).values()}
        apps = {name for name in ship.PROGRAMS if not name.startswith('vulkan-') and name not in tests}
        self.assertEqual(apps, app_catalog.platform('indite').programs)

    def test_tests_are_never_listed_or_in_an_image(self):
        test = next(iter(app_catalog.load()['tests']))
        entry = app_catalog.test_entry(test)
        self.assertIn('test', entry.reach)
        for name in app_catalog.load()['platforms']:
            self.assertNotIn(entry.program, app_catalog.platform(name).programs)
        catalog = copy.deepcopy(app_catalog.load())
        catalog['tests']['quake'] = dict(catalog['tests'][test])
        self.assertTrue(any('not an app' in p for p in app_catalog.validate(catalog)))


# What may still read data outside the file service. Remove a name when its app moves; never add one.
# Scrawl's word list, the CA roots and the fonts, the browser's among them, went to the resource service (oscar-resourced);
# Quake wgpu went with the one Quake.
TRANSITIONAL = {'doom', 'quake'}


class Data(unittest.TestCase):
    def test_transitional_only_shrinks(self):
        self.assertLessEqual(set(app_catalog.load().get('transitional', {})), TRANSITIONAL)

    def test_memory_grants_must_be_transitional(self):
        catalog = copy.deepcopy(app_catalog.load())
        catalog['apps']['notepad']['grants'] = {'x': {'module': 'notepad-x', 'file': 'desktop/resources/ca/roots.pem'}}
        self.assertTrue(any('transitional' in p for p in app_catalog.validate(catalog)))

    def test_data_goes_to_the_apps_folder(self):
        with tempfile.TemporaryDirectory() as directory:
            quake = Path(directory) / 'player/id1'
            quake.mkdir(parents=True)
            (quake / 'pak0.pak').write_bytes(b'PACK')
            files = Path(directory) / 'home'
            catalog = copy.deepcopy(app_catalog.load())
            catalog['apps']['doom']['data']['from'] = 'desktop/tools/app_catalog.py'
            written = app_catalog.install_data('hallow', files, {'quake-data': quake}, catalog)
            self.assertEqual((files / 'Quake/id1/pak0.pak').read_bytes(), b'PACK')
            self.assertIn('Quake/id1/pak0.pak', written)
            self.assertTrue((files / 'Doom/freedoom1.wad').is_file())
            # Without the player's data, Quake's folder is left for them to fill.
            other = Path(directory) / 'other'
            app_catalog.install_data('hallow', other, {}, catalog)
            self.assertFalse((other / 'Quake').exists())
            # A platform that leaves Quake out gets none of its data.
            vm = Path(directory) / 'vm'
            app_catalog.install_data('aarch64', vm, {'quake-data': quake}, catalog)
            self.assertFalse((vm / 'Quake').exists())
            self.assertTrue((vm / 'Doom/freedoom1.wad').is_file())

    def test_folder_reach_names_the_data_folder(self):
        catalog = copy.deepcopy(app_catalog.load())
        catalog['apps']['quake']['reach'] = ['audio', 'folder']
        self.assertEqual(app_catalog.validate(catalog), [])
        line = app_catalog.apps_conf('deck', catalog=catalog).decode()
        self.assertIn('quake oscar-quake native 960x600 audio,folder:Quake Quake\n', line)
        catalog['apps']['quake']['reach'] = ['files', 'folder']
        self.assertTrue(app_catalog.validate(catalog))

    def test_bad_data(self):
        catalog = copy.deepcopy(app_catalog.load())
        catalog['apps']['quake']['data'] = {'folder': 'quake', 'from': 'quake-data', 'into': '../x'}
        self.assertTrue(any('data is' in p for p in app_catalog.validate(catalog)))
        for bad in [{'folder': 'Quake', 'from': 'quake-data'}, {'folder': 'Quake', 'into': 'id1'}, {'folder': 'my quake'}, {}]:
            catalog['apps']['quake']['data'] = bad
            self.assertTrue(any('data is' in p for p in app_catalog.validate(catalog)), bad)

    def test_a_folder_alone_is_made_with_nothing_in_it(self):
        # Photobooth's: the launcher makes the folder, and no builder puts anything in it.
        self.assertEqual(app_catalog.load()['apps']['photobooth']['data'], {'folder': 'Photobooth'})
        line = app_catalog.apps_conf('vaio').decode()
        self.assertIn('photobooth oscar-photobooth native 576x420 camera,folder:Photobooth,resources Photobooth\n', line)
        self.assertFalse(any(path.startswith('Photobooth') for path in app_catalog.tree_data('hallow')))
        catalog = copy.deepcopy(app_catalog.load())
        catalog['apps']['doom']['data']['from'] = 'desktop/tools/app_catalog.py'
        with tempfile.TemporaryDirectory() as directory:
            written = app_catalog.install_data('x86-vm', Path(directory), {}, catalog)
            self.assertIn('Doom/freedoom1.wad', written)
            self.assertFalse(any(path.startswith('Photobooth') for path in written))


def granting():
    """The catalog with a grant, as an app still reading boot-image Memory would have one: webb3's `ca`."""
    catalog = copy.deepcopy(app_catalog.load())
    catalog['apps']['webb3']['grants'] = {'ca': {'module': 'webb3-ca', 'file': 'desktop/resources/ca/roots.pem'}}
    catalog['transitional']['webb3'] = 'a test'
    return mock.patch.object(app_catalog, 'load', lambda path=app_catalog.CATALOG: catalog)


class Grants(unittest.TestCase):
    def test_no_app_reads_boot_image_memory(self):
        self.assertEqual(app_catalog.load_grant_files(), {})

    def test_grants_follow_the_apps(self):
        with granting():
            self.assertIn('@module/webb3-ca=grant/oscar-webb3/ca', app_catalog.platform('aarch64').launcher_grants())
            self.assertIn('@/usr/share/dross/apps/webb3-ca=grant/oscar-webb3/ca',
                          app_catalog.platform('deck').launcher_grants('@/usr/share/dross/apps/'))
            self.assertIn(b'grant webb3-ca grant/oscar-webb3/ca\n', app_catalog.platform('five').launcher_conf())

    def test_standalone_rv_launcher_matches_current_and_archived_bundles(self):
        modules = image('five')
        modules.update({'oscar-six': b'six', 'NotoSans-Regular.ttf': b'font'})
        catalog = app_catalog.platform('five').launcher_conf()
        header = app_catalog.rv_launcher_header(modules)
        font = b'grant NotoSans-Regular.ttf grant/oscar-six/file/NotoSans-Regular.ttf\n'
        self.assertEqual(header, b'unix-instance-only\n' + font)
        problem = "launcher-grants differs from the catalog's"
        for grants in (header + catalog, catalog):
            self.assertNotIn(problem, app_catalog.check('five', modules | {'launcher-grants': grants}))
        for grants in (b'unix-instance-only\n' + catalog, header + catalog + font.replace(b'oscar-six', b'oscar-chat')):
            self.assertIn(problem, app_catalog.check('five', modules | {'launcher-grants': grants}))

    def test_missing_grant_file(self):
        with granting():
            modules = image('aarch64')
            del modules['webb3-ca']
            self.assertIn("missing oscar-webb3's grant ca (webb3-ca)", app_catalog.check('aarch64', modules))

    def test_grant_from_the_root(self):
        with granting():
            modules = image('deck')
            data = modules.pop('webb3-ca')
            root = io.BytesIO()
            with tarfile.open(fileobj=root, mode='w') as tar, tarfile.open(fileobj=io.BytesIO(modules['rootfs.tar'])) as base:
                for member in base:
                    tar.addfile(member, base.extractfile(member) if member.isfile() else None)
                info = tarfile.TarInfo('usr/share/dross/apps/webb3-ca')
                info.size = len(data)
                tar.addfile(info, io.BytesIO(data))
            modules['rootfs.tar'] = root.getvalue()
            self.assertEqual(app_catalog.check('deck', modules), [])


class Ship(unittest.TestCase):
    def test_image_takes_ship_py(self):
        self.assertEqual(app_catalog.ship_problems(image('aarch64')), [])

    def test_each_missing_piece_is_named(self):
        for drop, problem in [(0, 'programs folder'), (1, '`programs` rule'), (2, 'SSH')]:
            modules = image('aarch64')
            lines = modules['init.conf'].decode().splitlines()
            del lines[drop]
            modules['init.conf'] = '\n'.join(lines).encode()
            self.assertTrue(any(problem in p for p in app_catalog.check('aarch64', modules)), (problem, app_catalog.check('aarch64', modules)))
        modules = image('aarch64', launcher='native oscar-launcher @launch=windowd @module/apps.conf=apps')
        self.assertIn('ship.py: the launcher is not a service with a %shipped build', app_catalog.check('aarch64', modules))
        modules = image('aarch64')
        modules['rootfs.tar'] = root(['etc/dross-platform'])
        self.assertIn('ship.py: the root has no /oscar', app_catalog.check('aarch64', modules))

    def test_virt_graph_takes_ship_py(self):
        import desktop_graph
        conf = desktop_graph.init_conf('aarch64', source_sha='a' * 40, fonts='@/f=file/f')
        modules = image('aarch64')
        modules['init.conf'] = conf.encode()
        self.assertEqual(app_catalog.ship_problems(modules), [])
        self.assertEqual(app_catalog.check('aarch64', modules), [])


    def test_a_system_workspace_test_program_keeps_its_recipe(self):
        # audio-check is user/service-check's, in dross/'s workspace: ship.py must not build it as a desktop package.
        for arch in ('x86_64', 'aarch64'):
            table, _ = app_catalog.ship_programs(arch)
            build, _ = table['audio-check']
            self.assertIsInstance(build, app_catalog.Recipe)
            self.assertNotIn('--manifest-path', build.command)
            self.assertIn('service-check', build.command)

    def test_resource_monitor_gets_only_its_view_and_shared_resources(self):
        import desktop_graph
        import ship

        for name in app_catalog.load()['platforms']:
            shipped = app_catalog.platform(name)
            monitor = next(e for e in shipped.entries if e.id == 'resource-monitor')
            self.assertEqual([e.id for e in shipped.entries if 'telemetry' in e.reach], ['resource-monitor'])
            self.assertEqual(list(monitor.reach), ['resources', 'telemetry'])
            self.assertIn('oscar-telemetryd', desktop_graph.init_parts(shipped))
            programs, _, _, _ = ship.tables(shipped.arch)
            self.assertIn(monitor.program, programs)
            self.assertIn('oscar-telemetryd', programs)
        self.assertIn('oscar-telemetryd', ship.SHIPPED_SERVICES)

        conf = desktop_graph.init_conf('vaio', source_sha='a' * 40)
        services = [line.split() for line in conf.splitlines() if line.startswith('service ')]
        self.assertEqual([words[1] for words in services if '@system-telemetry=sample' in words], ['oscar-telemetryd'])
        telemetry = next(words for words in services if words[1] == 'oscar-telemetryd')
        self.assertIn('@telemetry-register=registrar', telemetry)
        self.assertIn(f'%shipped=/oscar/bin/{app_catalog.protocol_version()}/oscar-telemetryd', telemetry)
        broker = next(line.split() for line in conf.splitlines() if line.startswith('broker '))
        self.assertIn('@telemetry-register=register/telemetry', broker)
        self.assertIn('%rules/telemetry=desktop/telemetry:telemetry', broker)

    def test_vaio_tray_reads_battery_through_powerd_only(self):
        import desktop_graph
        conf = desktop_graph.init_conf('vaio', source_sha='a' * 40)
        lines = conf.splitlines()
        self.assertEqual(lines.count('channel poweradmin'), 1)
        power = next(line.split() for line in lines if line.startswith('service powerd '))
        self.assertIn('@poweradmin=services/broker-admin', power)
        self.assertIn('@acpi-battery=smc', power)
        broker = next(line.split() for line in lines if line.startswith('broker '))
        self.assertIn('@poweradmin=admin/power', broker)
        self.assertEqual([word.split('=')[0] for word in broker if 'power:power' in word], ['%rules/tray'])
        tray = next(line.split() for line in lines if line.startswith('service oscar-tray '))
        self.assertIn('@trayview=services', tray)
        self.assertFalse(any(arg.startswith(('@acpi-', '@power')) for arg in tray))

    def test_a_computers_power_key_asks_rather_than_locks(self):
        # Only a handset (`phone`) locks on the power key; elsewhere a press asks the launcher for the power dialog.
        import desktop_graph
        for name in ('aarch64', 'x86-vm'):
            conf = desktop_graph.init_conf(name, source_sha='a' * 40, fonts='@/f=file/f')
            self.assertNotIn('%power-key=lock', conf)
        self.assertNotIn('phone', app_catalog.load()['platforms']['deck']['provides'])
        self.assertIn('phone', app_catalog.load()['platforms']['phone']['provides'])

    def test_graph_keeps_the_kernel_log_once_the_disk_is_ready(self):
        import desktop_graph
        sys.path.insert(0, str(app_catalog.DESKTOP.parent / 'user/init/tools'))
        import init_conf_check
        conf = desktop_graph.init_conf('aarch64', source_sha='a' * 40, fonts='@/f=file/f')
        lines = conf.splitlines()
        logd = lines.index('service /usr/bin/logd %unix=1 /disk/log')
        self.assertFalse([line for line in lines if '%link=' in line])
        self.assertLess(lines.index(desktop_graph.READY), logd)
        self.assertEqual([e for e in init_conf_check.check(conf) if 'logd' in e], [])


    def test_the_launcher_reads_every_reach_word(self):
        # A word apps.conf names that the launcher's parser doesn't know drops the app from the list without a word.
        import re
        source = (app_catalog.DESKTOP / 'launcher/src/lib.rs').read_text()
        known = set(re.findall(r'"([a-z]+)" => Reach::', source)) | {'folder'}
        self.assertEqual(set(app_catalog.REACH) - known, set())


    def test_a_linux_root_carries_the_catalogs_tools(self):
        self.assertIn('usr/bin/curl', app_catalog.tool_places('deck'))
        self.assertEqual(app_catalog.tool_places('aarch64')['usr/bin/ping'], 'netbox')
        # The phone's root is on its disk, with the tools: its image's root needn't carry them.
        self.assertIn('usr/bin/curl', app_catalog.tool_places('phone'))
        modules = image('aarch64')
        modules['rootfs.tar'] = root(['oscar', 'etc/dross-platform'])
        self.assertIn('the root lacks the tool /usr/bin/curl', app_catalog.check('aarch64', modules))
        self.assertIn('the root lacks the tool /usr/bin/ping (a link to netbox)', app_catalog.check('aarch64', modules))

    def test_tools_are_built_for_the_platforms_architecture_and_added_to_a_root(self):
        import tempfile
        ran = []
        catalog = app_catalog.load()
        with tempfile.TemporaryDirectory() as out:
            tool = dict(catalog['tools']['nettools'], out=out)
            catalog = dict(catalog, tools={'nettools': tool})
            for built in tool['files']:
                path = Path(out) / built.format(arch='riscv64')
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(b'\x7fELF tool' if '/bin/' in built else b'roots')
            files, links = app_catalog.tool_root('five', run=lambda command, **_: ran.append(command), catalog=catalog)
        self.assertEqual(ran[0][-2:], ['--arch', 'riscv64'])
        self.assertEqual(files['usr/bin/curl'], (b'\x7fELF tool', 0o755))
        self.assertEqual(files['etc/ssl/certs/ca-certificates.crt'], (b'roots', 0o644))
        data = io.BytesIO()
        with tarfile.open(fileobj=data, mode='w') as archive:
            app_catalog.add_tools(archive, 'five', (files, links))
        with tarfile.open(fileobj=io.BytesIO(data.getvalue())) as archive:
            self.assertEqual(archive.getmember('usr/bin/ping').linkname, 'netbox')
            self.assertEqual(archive.getmember('usr/libexec/sftp-server').mode, 0o755)


class LogCheck(unittest.TestCase):
    def test_listed_apps(self):
        want = ' '.join(row[0] for row in app_catalog.entries(app_catalog.apps_conf('aarch64')))
        self.assertEqual(app_catalog.check_log('aarch64', f'x\r\nlauncher: lists {want}\r\n'), [])
        self.assertTrue(app_catalog.check_log('aarch64', 'launcher: lists terminal notepad\n'))
        self.assertTrue(app_catalog.check_log('aarch64', 'no launcher here\n'))

    def test_the_last_list_counts(self):
        rows = [row[0] for row in app_catalog.entries(app_catalog.apps_conf('deck'))]
        shown = ' '.join(rows)
        no_doom = ' '.join(r for r in rows if r != 'doom')
        self.assertEqual(app_catalog.check_log('deck', f'launcher: lists {no_doom}\nlauncher: lists {shown}\n'), [])
        self.assertTrue(app_catalog.check_log('deck', f'launcher: lists {shown}\nlauncher: lists {no_doom}\n'))


class ImageCheck(unittest.TestCase):
    def test_every_platform_passes_with_exactly_its_apps(self):
        for name in app_catalog.load()['platforms']:
            self.assertEqual(app_catalog.check(name, image(name)), [], name)
        self.assertEqual(app_catalog.check('hallow', image('hallow', {'browser'})), [])

    def test_missing_app(self):
        modules = image('deck')
        del modules['oscar-lichess']
        self.assertIn('missing program oscar-lichess', app_catalog.check('deck', modules))

    def test_list_without_an_app(self):
        modules = image('aarch64')
        modules['apps.conf'] = b''.join(line + b'\n' for line in modules['apps.conf'].splitlines() if not line.startswith(b'doom '))
        problems = app_catalog.check('aarch64', modules)
        self.assertTrue(any(p.startswith('apps.conf lacks: doom') for p in problems), problems)

    def test_app_not_in_the_catalog(self):
        modules = image('five')
        modules['apps.conf'] += b'wgpudraw oscar-wgpudraw native 480x320 gpu 3D\n'
        problems = app_catalog.check('five', modules)
        self.assertTrue(any('does not ship here: wgpudraw' in p for p in problems), problems)

    def test_app_the_platform_leaves_out(self):
        modules = image('aarch64')
        modules['oscar-quake'] = b'\x7fELF'
        self.assertIn('carries oscar-quake, which the catalog leaves out of aarch64', app_catalog.check('aarch64', modules))

    def test_launcher_must_use_the_list(self):
        modules = image('hallow', launcher='native oscar-launcher @launch=windowd')
        self.assertIn('the launcher is not given apps.conf as `apps`', app_catalog.check('hallow', modules))
        modules = image('hallow')
        del modules['apps.conf']
        self.assertTrue(app_catalog.check('hallow', modules))

    def test_reads_x86_and_rv_bundles(self):
        modules = image('deck')
        with tempfile.TemporaryDirectory() as directory:
            (Path(directory) / 'DROSS.EFI').write_bytes(bundle(modules))
            self.assertEqual(app_catalog.image_entries(directory), modules)
            self.assertEqual(app_catalog.check('deck', app_catalog.image_entries(directory)), [])
        sys.path.insert(0, str(DROSS / 'rv64'))
        from pack import pack
        modules = image('five')
        with tempfile.TemporaryDirectory() as directory:
            files = []
            for name, content in modules.items():
                (Path(directory) / name).write_bytes(content)
                files.append((name, Path(directory) / name))
            pack(Path(directory) / 'desktop.bundle', files, include_entropy=False)
            self.assertEqual(app_catalog.check('five', app_catalog.image_entries(directory)), [])


class Packs(unittest.TestCase):
    def test_pack_programs_are_stripped_and_cut_to_what_they_load(self):
        import desktop_graph
        built = DROSS / 'desktop/target/aarch64-unknown-none/release/oscar-notepad'
        if not built.exists():
            self.skipTest('needs an AArch64 build of oscar-notepad')
        data = built.read_bytes()
        packed = desktop_graph.packed_program(data)
        self.assertLess(len(packed), len(data))
        self.assertEqual(packed[:4], b'\x7fELF')
        # No section headers left: compact clears e_shoff and the section counts.
        self.assertEqual(packed[40:48], b'\0' * 8)
        self.assertEqual(desktop_graph.packed_program(packed), packed)

    def test_what_is_not_a_program_goes_as_it_is(self):
        import desktop_graph
        for data in [b'\x7fELF', b'# apps.conf\n', bytes(100)]:
            self.assertEqual(desktop_graph.packed_program(data), data)

    def test_an_aligned_pack_starts_each_file_on_a_page_with_only_zeroes_after_it(self):
        # The launcher and the resource service hand out a page-aligned file as the pack's own pages (MEM_SLICE): its
        # last page must hold nothing of the next file.
        import desktop_graph
        files = {'first': b'\x01' * 5000, 'second': b'\x02' * 3, 'third': b'\x03' * 4096}
        packed = desktop_graph.pack(files, 4096)
        self.assertEqual(desktop_graph.unpack(packed), files)
        self.assertEqual(len(packed) % 4096, 0)
        at = 12
        for name, content in files.items():
            length = int.from_bytes(packed[at:at + 4], 'little')
            offset = int.from_bytes(packed[at + 4 + length:at + 12 + length], 'little')
            self.assertEqual(offset % 4096, 0, name)
            end = offset + len(content)
            self.assertEqual(packed[end:-(-end // 4096) * 4096], bytes(-end % 4096), name)
            at += 20 + length
        # Unaligned, as every other pack is: the files follow the table and each other.
        self.assertEqual(len(desktop_graph.pack(files)), 12 + sum(20 + len(n) for n in files) + 5000 + 3 + 4096)


class LinuxRootArchive(unittest.TestCase):
    def test_two_builds_at_once_each_get_a_whole_root(self):
        # Two phone twin checks on one checkout each build the phone's Linux root (ship.py --missing) into the same
        # folder. A stand-in for the root's contents writes a file of its own beside the archive, as unix_tools does,
        # and takes a while; it fails if another build is inside it at the same time.
        import subprocess
        import textwrap
        build = textwrap.dedent('''
            import hashlib, io, os, sys, tarfile, time
            from pathlib import Path
            sys.path.insert(0, sys.argv[1])
            import desktop_graph
            out, me = Path(sys.argv[2]), sys.argv[3]
            def root(archive, name, arch, private):
                inside = out / 'inside'
                try:
                    os.close(os.open(inside, os.O_CREAT | os.O_EXCL))
                except FileExistsError:
                    sys.exit('two builds wrote the root at once')
                try:
                    for i in range(20):
                        (Path(private) / 'logd').write_text(me)
                        time.sleep(0.01)
                        data = (Path(private) / 'logd').read_bytes() * 1000
                        entry = tarfile.TarInfo(f'usr/bin/tool{i}')
                        entry.size = len(data)
                        archive.addfile(entry, io.BytesIO(data))
                finally:
                    inside.unlink()
                return b''
            desktop_graph.linux_root = root
            path = desktop_graph.linux_root_archive('phone', out)
            content = path.read_bytes()
            with tarfile.open(fileobj=io.BytesIO(content)) as tar:
                builders = {tar.extractfile(m).read()[:20] for m in tar}
                assert len(tar.getmembers()) == 20 and len(builders) == 1, builders
            print(hashlib.sha256(content).hexdigest())
        ''')
        with tempfile.TemporaryDirectory() as out:
            runs = [subprocess.Popen([sys.executable, '-c', build, str(Path(__file__).resolve().parent), out, f'build {n:<14}'],
                                     stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) for n in range(2)]
            results = [run.communicate(timeout=60) + (run.returncode,) for run in runs]
            for stdout, stderr, code in results:
                self.assertEqual(code, 0, stderr)
            # Nothing of a build is left behind but the archive and the lock.
            self.assertEqual(sorted(p.name for p in Path(out).iterdir()), ['.lock', 'linux-root.tar'])
            with tarfile.open(Path(out) / 'linux-root.tar') as tar:
                self.assertEqual(len(tar.getmembers()), 20)


if __name__ == '__main__':
    unittest.main()
