#!/usr/bin/env python3
"""Assemble one ordinary-launcher packet from checked owned inputs; no hardware."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

REPO = Path(__file__).resolve().parents[3]
sys.path[:0] = [str(REPO/'dross/rv64'), str(REPO/'dross/aarch64/apple')]
from module import compact
from pack import encode, unpack
from native_elf import inspect
ROOT_PIN = 'ff680f894b1b84143cc444c3011009d0811bb35c'
NATIVE_PIN = 'c433f81f5124b798b3089b4fcb5d137074c2a774'
APP_PIN = NATIVE_PIN
ROUTING_SHA = '8cee3397f801ac7999fe3692174e53ec7bcaec486787a9c3e9d50ba86f5cf83e'
BASE = {
    'rootfs.tar': '90cc61ad915d75763d34d68ef6f7fcbc160c4117e833e715f19a009e74c0a318',
    'tpmtfw-j413.bin': 'f06776c81796d4da6cd80efbbb4f773f545c97a6c9ac58a3ea69938e830f6c5d',
}
RECOVERY = ('unixd', 'fsd', 'serviced', 'apple-usbd', 'apple-smc',
            'apple-mtp', 'apple-watchdog', 'apple-agxd')


def sha(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def digest(data):
    return hashlib.sha256(data).hexdigest()


def owned(path):
    path = path.resolve(strict=True)
    assert path.is_relative_to(REPO/'target') or path.is_relative_to(REPO/'dross'), path
    assert path.is_relative_to(REPO) and 'target' in path.relative_to(REPO).parts, path
    return path


def git(*args):
    return subprocess.check_output(['git', *args], cwd=REPO, text=True).strip()


def source_unchanged(record):
    files = record['files'] if 'files' in record else record['source_files']
    for name, wanted in files.items():
        assert sha(REPO/name) == wanted, name


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ['work', 'evidence', 'gates', 'app-build', 'base-cache', 'assets',
                 'actor-root', 'desktop-root', 'normal-kernel', 'production-init', 'browser']:
        parser.add_argument('--'+name, type=Path, required=True)
    parser.add_argument('--branch', required=True)
    a = parser.parse_args()
    assert Path.cwd().resolve() == REPO and git('branch', '--show-current') == a.branch
    assert not git('status', '--porcelain'), 'commit the complete source before assembly'
    head = git('rev-parse', 'HEAD')
    for ancestor in [ROOT_PIN, NATIVE_PIN, APP_PIN]:
        subprocess.run(['git', 'merge-base', '--is-ancestor', ancestor, head], cwd=REPO, check=True)
    work, evidence, gates = a.work.resolve(), a.evidence.resolve(), a.gates.resolve()
    assert work.is_relative_to(REPO/'target') and not work.exists()
    assert 'results' in evidence.parts and 'target' not in evidence.parts and not evidence.exists()
    for name in ['base_cache', 'assets', 'actor_root', 'desktop_root', 'normal_kernel',
                 'production_init', 'browser']:
        setattr(a, name, owned(getattr(a, name)))
    checks = {}
    for name in ['authority-2', 'vm-bgr-1', 'vm-rgb-1', 'vm-x2r10g10b10-1']:
        path = gates/name/'result.json'
        result = json.loads(path.read_text())
        assert result['passed'] and result['source_unchanged'], name
        source_unchanged(json.loads((gates/name/'source.json').read_text()))
        checks[name] = {'path': str(path), 'sha256': sha(path)}
    restart = gates/'restart/build.json'
    assert json.loads(restart.read_text())['passed']
    checks['restart'] = {'path': str(restart), 'sha256': sha(restart)}
    low = gates/'low/audit.json'
    audit = json.loads(low.read_text())
    binding = gates/'low/final-pt-load-comparison.json'
    assert audit['stack']['scope_guard_sufficient_for_admitted_graph']
    assert json.loads(binding.read_text())['normal']['sha256'] == sha(a.normal_kernel)
    assert not git('diff', '--name-only', NATIVE_PIN, head, '--', 'dross/kernel', 'dross/abi',
                   'dross/user', 'dross/netstack3', 'dross/desktop/native',
                   'dross/desktop/core', 'dross/desktop/launcher', 'dross/desktop/supervisor', 'dross/Cargo.toml', 'dross/Cargo.lock')
    app_file = a.app_build.resolve()/'build.json'
    app = json.loads(app_file.read_text())
    assert app['returncode'] == 0 and app['source_unchanged']
    subprocess.run(['git', 'merge-base', '--is-ancestor', APP_PIN, app['head']], cwd=REPO, check=True)
    subprocess.run(['git', 'merge-base', '--is-ancestor', app['head'], head], cwd=REPO, check=True)
    assert app['native_elf']['staged_sha256'] == sha(a.browser)
    # Check the exact old compiler inputs, including shared UI/text/native
    # libraries. Adding this assembler does not alter an executable dependency.
    source_unchanged({'files': app['source_files']})
    required = set(app['required_default_features'])
    assert any(required <= set(flags) for flags in app['actual_servo_features'])
    desktop = a.desktop_root/'aarch64-unknown-none/release'
    launcher = desktop/'oscar-launcher'
    supervisor = desktop/'oscar-native-supervisor'
    authority = json.loads((gates/'authority-2/inputs.json').read_text())
    assert authority['inputs'][str(launcher)]['sha256'] == sha(launcher)
    assert authority['inputs'][str(supervisor)]['sha256'] == sha(supervisor)
    window = json.loads((gates/'vm-x2r10g10b10-1/inputs.json').read_text())
    for path in [a.browser, desktop/'oscar-windowd', desktop/'oscar-session', desktop/'servo-window-script', supervisor, launcher]:
        assert window['inputs'][str(path)]['sha256'] == sha(path)
    cpu_image = owned(a.actor_root/'Image')
    for name in ['authority-2','vm-bgr-1','vm-rgb-1','vm-x2r10g10b10-1']:
        inputs = json.loads((gates/name/'inputs.json').read_text())['inputs']
        for path in [cpu_image,a.production_init]:
            value = inputs[str(path)]
            assert (value['sha256'] if isinstance(value,dict) else value) == sha(path)
    roots = a.assets/'tls-roots.pem'
    assets = [('tls-roots.pem','asset/tls-roots','asset-bytes/tls-roots','asset-sha256/tls-roots'),
              ('NotoSans-Regular.ttf','font/noto-sans','font-bytes/noto-sans','font-sha256/noto-sans'),
              ('NotoSans-Bold.ttf','font/noto-sans-bold','font-bytes/noto-sans-bold','font-sha256/noto-sans-bold')]
    copied = json.loads((gates/'asset-copy.json').read_text())
    selected = {Path(row['member']).name: row for row in copied['selected']}
    assert sha(roots) == copied['trust']['sha256']
    for name, *_ in assets[1:]:
        assert selected[name]['member'] == 'usr/share/fonts/'+name
        assert sha(a.assets/name) == selected[name]['sha256']
    routing = a.base_cache/'routing.json'
    assert sha(routing) == ROUTING_SHA
    original = json.loads(routing.read_text())['cohorts']['gpu']['configuration']
    lines = original.splitlines()
    old = [line for line in lines if line.startswith('native-check oscar-compositionsession ')]
    assert len(old) == 1
    session = ('native oscar-session %app=none @display=display @seat=input '
        '@module/oscar-windowd=module/oscar-windowd @launcher-server=launcher '
        '%width=$display-width %height=$display-height %stride=$display-stride '
        '%format=$display-format %offset=$display-offset')
    command = ('native-check oscar-launcher 0 @+agx=gpu '
        '@module/oscar-browser-window=module/oscar-browser-window '
        '@module/oscar-native-supervisor=module/oscar-native-supervisor '
        '@launcher-client=windowd @launcher-control=control %start=browser %browser-page=fixture')
    for name, role, length, checksum in assets:
        path = a.assets/name
        assert 0 < path.stat().st_size <= 1<<20
        command += (f' @module/{name}={role} %{length}={path.stat().st_size}'
                    f' %{checksum}={sha(path)}')
    script = ('native servo-window-script @display=framebuffer @seat=seat '
        '@launcher-server=windowd @launcher-client=launcher @launcher-control=control @servo-done=done %launch=browser '
        '%width=$display-width %height=$display-height %stride=$display-stride '
        '%format=$display-format %offset=$display-offset')
    done = 'require servo-done 10000 '+b'servo-window-interaction-v1'.hex()
    replacement = script+'\n'+session+'\n'+command+'\n'+done
    assert lines.count('channel seat 2') == 1
    config = 'channel launcher-server\nchannel launcher-client\nchannel launcher-control\nchannel servo-done\n'+'\n'.join(
        replacement if line == old[0] else 'channel seat 3' if line == 'channel seat 2' else line for line in lines)+'\n'
    assert all(line in config for line in lines if line not in [old[0],'channel seat 2'])
    assert config.index(script) < config.index(session) < config.index(command) < config.index(done)
    assert '%boot-epoch=' not in config and '%writable=1' not in config
    assert '5427c868-97ce-40d8-8ada-0cab94b35735' in config
    assert config.count('native apple-agxd ') == 1
    assert '@hardware/apple-agx=hardware @agx=factory %mode=serve' in config
    assert all(role not in command for role in ['@display=', '@seat=', '=files', '=network', '=device', '=system'])
    work.mkdir(mode=0o700)
    evidence.mkdir()
    raw = {name: a.actor_root/'aarch64-unknown-none/release'/name for name in RECOVERY}
    raw['unix-netd'] = a.actor_root/'network/aarch64-unknown-none/release/unix-netd'
    raw.update({'init':a.production_init, 'oscar-browser-window':a.browser,
                'oscar-launcher':launcher, 'oscar-native-supervisor':supervisor, 'oscar-windowd':desktop/'oscar-windowd',
                'oscar-session':desktop/'oscar-session','servo-window-script':desktop/'servo-window-script'})
    modules, elf, depfiles = {}, {}, {}
    for name, path in raw.items():
        path = owned(path)
        data = path.read_bytes()
        payload = compact(data)
        normalized = bytearray(data)
        normalized[40:48], normalized[58:64] = bytes(8), bytes(6)
        assert inspect(normalized)['loads'] == inspect(payload)['loads'], name
        modules[name] = payload
        elf[name] = {'source':str(path), 'original':inspect(data), 'packed':inspect(payload),
                     'load_bytes_unchanged_except_section_header_metadata':True}
        dep = path.with_suffix('.d')
        if dep.is_file():
            shutil.copyfile(dep, evidence/(name+'.d'))
            depfiles[name] = {'source':str(dep), 'sha256':sha(dep)}
    for name, expected in BASE.items():
        path = a.base_cache/name
        assert sha(path) == expected
        modules[name] = path.read_bytes()
    for name, *_ in assets:
        modules[name] = (a.assets/name).read_bytes()
    modules['init.conf'] = config.encode()
    assert len(modules) <= 48 and not {'entropy.seed','boot-epoch','oscar-windowd-compute','oscar-compositionload'} & modules.keys()
    packet = work/'servo-launcher.bundle'
    packet.write_bytes(encode(modules.items()))
    packet.chmod(0o600)
    assert unpack(packet.read_bytes()) == modules
    image = work/'kernel.Image'
    subprocess.run(['python3', str(REPO/'dross/aarch64/image.py'), str(a.normal_kernel), str(image)], check=True)
    assert sha(image) == sha(cpu_image)
    assert image.read_bytes().count(modules['init']) == 1
    kernel = work/'kernel.elf'
    shutil.copyfile(a.normal_kernel, kernel)
    sources = {}
    for name in git('ls-files').splitlines():
        path = REPO/name
        if path.is_symlink():
            sources[name] = {'link':os.readlink(path)}
        elif path.is_file():
            sources[name] = {'sha256':sha(path)}
    (evidence/'source.json').write_text(json.dumps({'head':head,'files':sources}, indent=2)+'\n')
    plans = []
    for line in (a.app_build/'build.log').read_text(errors='replace').splitlines():
        try: item = json.loads(line)
        except ValueError: continue
        if item.get('reason') == 'build-script-executed' and 'native-honeykrisp#' in item.get('package_id',''):
            plans.append(owned(Path(item['out_dir'])/'honeykrisp-link-plan.json'))
    assert len(plans) == 1
    plan = evidence/'honeykrisp-link-plan.json'
    shutil.copyfile(plans[0], plan)
    receipt_names = ['provider-copy.json','cargo-copy.json','asset-copy.json','base-copy.json',
                     'network-copy.json','registry/directory-source.json','engine-registry/directory-source.json','donor-copy.json','donor-members.json','low/final-pt-load-comparison.json']
    receipts = {name:{'path':str(gates/name),'sha256':sha(gates/name)} for name in receipt_names}
    manifest = {
        'source':head, 'root_union':ROOT_PIN, 'state':'Complete tested ordinary-launcher cohort; Root owns hardware activation',
        'hardware_actions':0, 'remote_mutations':0, 'normal_kernel_features':[],
        'source_pin':{'path':str(evidence/'source.json'),'sha256':sha(evidence/'source.json')},
        'source_equivalence':{'native_actor_build_source':git('rev-parse',NATIVE_PIN),
            'browser_build_source':app['head'], 'native_scopes_unchanged':True,
            'every_recorded_app_compiler_input_unchanged':True},
        'kernel':{'path':str(image),'sha256':sha(image),'elf_path':str(kernel),'elf_sha256':sha(kernel),
                  'embedded_init_sha256':digest(modules['init']),'embedded_init_occurrences':1},
        'bundle':{'path':str(packet),'sha256':sha(packet),'bytes':packet.stat().st_size,'full_readback':True,
                  'modules':{name:{'sha256':digest(data),'bytes':len(data)} for name,data in modules.items()}},
        'configuration':config, 'native_elf':elf, 'native_depfiles':depfiles,
        'routing_baseline':{'path':str(routing),'sha256':ROUTING_SHA,
            'changes':['three seat senders; script starts before session consumes receiver','four private channels','bounded real APPC relay/seat/RO-display script','existing CPU session and ordinary managed launcher','actual init requires script done after launcher exit0']},
        'input_receipts':receipts, 'cpu_gates':checks,
        'guarded_low':{'path':str(low),'sha256':sha(low),'binding_sha256':sha(binding),'stack':audit['stack']},
        'sdk_provider':{'app_build':str(app_file),'app_build_sha256':sha(app_file),
            'configuration':app['configuration'],'servo_features':app['actual_servo_features'],
            'provider_link_plan':str(plan),'provider_link_plan_sha256':sha(plan)},
        'grants':{'script':['launcher/windowd relay Channels','seat/done write-only Channels','private launcher stop/ACK Channel','validated RO framebuffer view'],
            'session':['display Memory','trusted seat Channel','CPU windowd image','ordinary launcher service endpoint'],
            'ordinary_launcher':['private windowd/control channels','browser/common supervisor images','common renderer factory connection','three bounded RO font/CA assets'],
            'browser':['one restricted renderer connection','ordinary window Channel','two verified RO font snapshots','verified RO CA snapshot','private native-fault','private app-control'],
            'never_to_browser':['factory','display','input','device','system','files','network','whole root archive']},
        'entropy_epoch':'Fresh loader seed/epoch; no frozen entropy or epoch module; init injects boot-epoch once.',
        'limits':['CPU guests explicitly select software rendering; native hardware launcher acceptance awaits Root.',
            'This qualifies the ordinary boot-start Browser entry and common start/reap path, not launcher palette UI, physical HID or panel timing.',
            'No network/TLS/durable profile/WAL or AGX whole-owner stop qualification.'],
        'required_root_observations':['ordinary launcher APPC registration and supervised start', 'all servo-script phase PASS markers and actual-init done requirement satisfied',
            'readable public-font text, exact DOM a, Apply blue, real Configure600x500 and replacement FrameDone yellow',
            'title-bar close, child0/faults0/failureNone, actual launcher retirement ACK and exit0'],
        'retained_consumer':'Root #1977 manually hash-checks copy before scripts and owns hardware execution. No extra review pause; task cleans after last-consumer receipt.',
    }
    for destination in [work/'manifest.json', evidence/'manifest.json']:
        destination.write_text(json.dumps(manifest, indent=2)+'\n')
        destination.chmod(0o600)
    print('one complete source-matched ordinary launcher packet:', work)

if __name__ == '__main__':
    main()
