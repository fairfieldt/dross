#!/usr/bin/env python3
"""Build native apps in Six with the existing unixd tools, then run the result."""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
import tarfile
import time
from elf import check

HERE = Path(__file__).resolve().parent
DROSS = HERE.parent
REPO = DROSS.parent
p = argparse.ArgumentParser()
p.add_argument('--out', type=Path, required=True)
p.add_argument('--quake', action='store_true', help='Also compile native wgpu Quake, including its shaders')
p.add_argument('--seconds', type=int, default=1800)
p.add_argument('--reuse-disk', type=Path, help='Continue a previous disposable fixture disk')
a = p.parse_args()
a.out = a.out.resolve()
a.out.mkdir(parents=True, exist_ok=True)
if not os.access('/dev/kvm', os.W_OK):
    raise SystemExit('Run this compiler/GUI acceptance fixture on an x86_64 KVM host')

def run(command, *, cwd=DROSS, env=None, name):
    with (a.out / f'{name}.log').open('w') as log:
        subprocess.run(list(map(str, command)), cwd=cwd, env=env, stdout=log, stderr=subprocess.STDOUT, check=True)

vm = HERE / 'target/unix-build'
vm.mkdir(parents=True, exist_ok=True)
# Build the editor/helper and native desktop used by the fixture.
manifest = DROSS / 'desktop/Cargo.toml'
run(['cargo','build','--locked','--manifest-path',manifest,'--release','--target','x86_64-unknown-none',
     '-p','oscar-desktop-native','-p','oscar-launcher','--features','native','--bin','oscar-windowd','--bin','oscar-session','--bin','oscar-launcher',
     '--target-dir',vm/'cargo'],name='build-desktop')
run(['cargo','build','--locked','--manifest-path',manifest,'--release','--target','x86_64-unknown-none',
     '-p','oscar-six','--features','app','--bin','oscar-six','--target-dir',vm/'cargo'],name='build-six')
env = dict(os.environ, CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER='rust-lld',
           CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS='-C link-self-contained=yes')
run(['cargo','build','--locked','--manifest-path',manifest,'--release','--target','x86_64-unknown-linux-musl',
     '-p','six-run','--features','app','--bin','six-run','--target-dir',vm/'cargo'],env=env,name='build-helper')
run(['cargo','build','--locked','-p','fsd','--release','--target','x86_64-unknown-none','--target-dir',vm/'cargo'],name='build-filesystem')
# Cargo vendor was prepared with the kernel, desktop and std window manifests.
vendor = DROSS / ('target/native-quake-vendor' if a.quake else 'target/native-guest-vendor')
if not vendor.is_dir():
    raise SystemExit('Vendor the dross, desktop and toolchain/window workspaces first')
source_tar = vm / 'source.tar'
files = subprocess.check_output(['git','ls-files','--cached','--others','--exclude-standard','--','dross'],cwd=REPO,text=True).splitlines()
source_digest = hashlib.sha256()
def source_identity(name, file):
    source_digest.update(name.encode()+b'\0'+str(file.lstat().st_mode & 0o777).encode()+b'\0')
    if file.is_symlink(): source_digest.update(b'L'+os.readlink(file).encode()+b'\0')
    else:
        with file.open('rb') as stream: source_digest.update(b'F'+hashlib.file_digest(stream,'sha256').digest())
with tarfile.open(source_tar,'w',format=tarfile.PAX_FORMAT) as packed:
    for name in sorted(set(files)):
        file = REPO / name
        if file.is_file() or file.is_symlink():
            source_identity(name,file)
            packed.add(file,arcname='src/'+name,recursive=False)
    for file in sorted(vendor.rglob('*')):
        if file.is_file():
            source_identity('dross/vendor/'+str(file.relative_to(vendor)),file)
            packed.add(file,arcname='src/dross/vendor/'+str(file.relative_to(vendor)),recursive=False)
source_key = source_digest.hexdigest()
# Preserve the packed project sources alongside evidence. Registry sources can
# be fetched from Cargo.lock and are excluded from this smaller source archive.
with tarfile.open(source_tar) as source, tarfile.open(a.out/'source.tar.gz','w:gz') as frozen:
    for member in source:
        if not member.name.startswith('src/dross/vendor/'):
            frozen.addfile(member,source.extractfile(member) if member.isfile() else None)
# Small generated root additions. The compiler and target libraries are separate.
root = vm / ('root-'+source_key[:16])
for path in ['work','src/.config/six','src/dross/.cargo','oscar','sdk','usr/local/lib/rustlib']:
    (root/path).mkdir(parents=True,exist_ok=True)
(root/'work/source-key').write_text(source_key+'\n')
config = (DROSS/'.cargo/config.toml').read_text()
config += '''\n[source.crates-io]
replace-with = "vendored-sources"
[source.vendored-sources]
directory = "/src/dross/vendor"
[target.x86_64-unknown-dross]
rustflags = ["-C", "link-arg=-T/src/dross/user/user.ld"]
'''
(root/'src/dross/.cargo/config.toml').write_text(config)
(root/'src/.config/six/config.toml').write_text('rundir = "/src/dross"\nrootdir = "/src"\nmakeprg = "sh /work/native-apps.sh"\nlsp = false\n')
version = re.search(r'pub const VERSION: u16 = (\d+);',(DROSS/'desktop/core/src/protocol.rs').read_text())[1]
(root/f'oscar/bin/{version}').mkdir(parents=True,exist_ok=True)
sdk = HERE/'target/sdk'
sdk_lib = sdk/'lib/rustlib/x86_64-unknown-dross/lib'
sdk_key = hashlib.sha256(b''.join(file.name.encode()+hashlib.sha256(file.read_bytes()).digest() for file in sorted(sdk_lib.glob('*.rlib')))).hexdigest()[:12]
script = '''#!/bin/sh
set -eu
export PATH=/usr/local/bin:/usr/bin:/bin CARGO_HOME=/work/cargo CARGO_TARGET_DIR=/src/dross/target/sdk-SDKKEY
export RUSTC_BOOTSTRAP=1 CARGO_TERM_COLOR=never
export CC_x86_64_unknown_none=/sdk/cc-native AR_x86_64_unknown_none=ar
# The shipped musl rust-lld has no zlib decoder for compressed C debug sections.
export CFLAGS_x86_64_unknown_none=-gz=none CFLAGS_x86_64_unknown_dross=-gz=none
mkdir -p /work/cargo /work/tmp
export TMPDIR=/work/tmp
trap 'rc=$?; echo NATIVE-BUILD-EXIT-$rc > /dev/console' EXIT
cd /src/dross
rustc -Vv
cargo build --offline --locked --release --manifest-path toolchain/window/Cargo.toml --target /sdk/x86_64-unknown-dross.json -Zjson-target-spec
cp "$CARGO_TARGET_DIR/x86_64-unknown-dross/release/dross-std-window" /oscar/bin/VERSION/native-counter
cargo build --offline --locked --release --manifest-path desktop/Cargo.toml --target x86_64-unknown-none -p oscar-notepad -p oscar-scrawl -p oscar-six -p oscar-trash --features app --bins
for program in oscar-notepad oscar-scrawl oscar-six oscar-terminal trash; do
 cp "$CARGO_TARGET_DIR/x86_64-unknown-none/release/$program" /oscar/bin/VERSION/$program
done
cat > /oscar/apps.conf <<'APPS'
count native-counter native 320x160 - Count
notepad oscar-notepad native 560x420 files Notepad
scrawl oscar-scrawl native 800x600 files Scrawl
six oscar-six native 900x640 source,linux Six
APPS
'''.replace('VERSION',version).replace('SDKKEY',sdk_key)
if a.quake:
    script = script.replace('cargo build --offline --locked --release --manifest-path desktop/Cargo.toml', 'glslc --version\ncargo build --offline --locked --release --manifest-path desktop/quake-wgpu/Cargo.toml --target /sdk/x86_64-unknown-dross.json -Zjson-target-spec --bin oscar-quake-wgpu\ncp "$CARGO_TARGET_DIR/x86_64-unknown-dross/release/oscar-quake-wgpu" /oscar/bin/' + version + '/oscar-quake-wgpu\ncargo build --offline --locked --release --manifest-path desktop/Cargo.toml')
if a.quake:
    extra = '''cargo build --offline --locked --release --manifest-path desktop/Cargo.toml --target x86_64-unknown-none -p oscar-chat --no-default-features --features gui --bin oscar-chat-gui
cargo build --offline --locked --release --manifest-path desktop/Cargo.toml --target x86_64-unknown-none -p oscar-webb3 --no-default-features --features app --bin oscar-webb3
cargo build --offline --locked --release --manifest-path desktop/Cargo.toml --target x86_64-unknown-none -p oscar-ui-native --features native --bin oscar-controls
cargo build --offline --locked --release --manifest-path desktop/Cargo.toml --target x86_64-unknown-none -p oscar-quake-session --features native --bin oscar-quake-session
for program in oscar-chat-gui oscar-webb3 oscar-controls oscar-quake-session; do
 cp "$CARGO_TARGET_DIR/x86_64-unknown-none/release/$program" /oscar/bin/VERSION/$program
done
'''.replace('VERSION',version)
    script = script.replace("cat > /oscar/apps.conf", extra+"cat > /oscar/apps.conf")
(root/'work/native-build-body.sh').write_text(script)
(root/'work/native-apps.sh').write_text('#!/bin/sh\nsh /work/native-build-body.sh 2>&1 | tee /work/build.log\n')
(root/'sdk/cc-native').write_text('''#!/bin/sh
for a in "$@"; do
 shift
 case "$a" in --target=*) ;; *) set -- "$@" "$a" ;; esac
done
exec gcc -ffreestanding -fno-stack-protector -fno-pic -mno-red-zone -DNDEBUG "$@"
''')
(root/'sdk/cc-native').chmod(0o755)
sdk = HERE/'target/sdk'
shutil.copy2(sdk/'x86_64-unknown-dross.json',root/'sdk/x86_64-unknown-dross.json')
staged_lib = root/'usr/local/lib/rustlib/x86_64-unknown-dross/lib'
if staged_lib.is_dir():
    for file in staged_lib.glob('*.rlib'): file.unlink()
shutil.copytree(sdk/'lib/rustlib',root/'usr/local/lib/rustlib',dirs_exist_ok=True)
tools = DROSS/'target/selfhost'
disk = a.reuse_disk.resolve() if a.reuse_disk else a.out/'disk.img'
if a.reuse_disk:
    if not disk.is_file(): raise SystemExit('The reused disk must be a stopped, regular fixture image')
    receipt = subprocess.run(['/usr/sbin/debugfs','-R','cat /work/source-key',str(disk)],capture_output=True,text=True)
    if receipt.returncode or receipt.stdout.strip() != source_key:
        raise SystemExit('The fixture source/vendor cohort changed or has no receipt; use a fresh disk')
    recovery = subprocess.run(['/usr/sbin/e2fsck','-fy',str(disk)],capture_output=True,text=True)
    (a.out/'recovery.log').write_text(recovery.stdout+recovery.stderr)
    if recovery.returncode not in (0,1):
        raise SystemExit('Could not recover the stopped fixture disk')
    # Replace the disposable target sysroot as a unit. Cargo's build cache is
    # keyed by the SDK contents above, so old std metadata cannot be reused.
    guest_lib = '/usr/local/lib/rustlib/x86_64-unknown-dross/lib'
    listing = subprocess.check_output(['/usr/sbin/debugfs','-R',f'ls -l {guest_lib}',str(disk)],stderr=subprocess.DEVNULL,text=True)
    commands = [f'rm {guest_lib}/{line.split()[-1]}' for line in listing.splitlines() if line.split() and line.split()[-1].endswith('.rlib')]
    commands += [f'write {file} {guest_lib}/{file.name}' for file in sorted(sdk_lib.glob('*.rlib'))]
    update = a.out/'update-sdk.cmd'; update.write_text('\n'.join(commands)+'\n')
    run(['/usr/sbin/debugfs','-w','-f',update,disk],name='update-sdk')
    # Only the known edit/build exercise differs within an unchanged cohort.
    for command in ['rm /src/dross/toolchain/window/src/main.rs',
                    f'write {HERE}/window/src/main.rs /src/dross/toolchain/window/src/main.rs']:
        run(['/usr/sbin/debugfs','-w','-R',command,disk],name='reset-'+('remove' if command.startswith('rm ') else 'write'))
    for name in ['native-apps.sh','native-build-body.sh']:
        for operation in [f'rm /work/{name}',f'write {root}/work/{name} /work/{name}']:
            run(['/usr/sbin/debugfs','-w','-R',operation,disk],name='reset-script-'+name+('-remove' if operation.startswith('rm ') else '-write'))
if not a.reuse_disk:
    extras = [HERE/'target/fixture-packages.tar'] if a.quake else []
    run(['python3',DROSS/'linux/mkroot.py',disk,'12288' if a.quake else '6144',tools/'alpine-minirootfs-3.24.3-x86_64.tar.gz',
         tools/'rust.tar',tools/'alpine-cc.tar',*extras,source_tar,root],name='make-disk')
conf = a.out/'init.conf'
conf.write_text(f'''channel seat
channel launch
channel disk
channel rootup
channel fsadmin
channel services
broker @fsadmin=admin/files @services=view/desktop %rules/desktop=files:files,source:files,programs:files
native usbd @disk=block @seat=seat %width=$display-width %height=$display-height
native fsd @disk=block @rootfs=service @rootup=ready @fsadmin=services %writable=1 %files-root=/home %source-root=/src %programs-root=/oscar %epoch=$boot-epoch
root rootfs rootup 60000
native oscar-session @module/oscar-windowd=module/oscar-windowd @display=display @seat=input @launch=launcher %app=none %width=$display-width %height=$display-height %stride=$display-stride %format=$display-format
native oscar-launcher @launch=windowd @services=services @module/oscar-six=module/oscar-six @module/six-run=module/six-run @module/NotoSans-Regular.ttf=file/NotoSans-Regular.ttf @module/NotoSansMono-Regular.ttf=file/NotoSansMono-Regular.ttf %start=six %source-path=/src
sleep {a.seconds*1000}
reboot
''')
with tarfile.open(vm/'empty.tar','w'): pass
native = vm/'cargo/x86_64-unknown-none/release'
modules = [(name,native/name) for name in ['oscar-session','oscar-windowd','oscar-launcher','oscar-six','fsd']]
modules += [('six-run',vm/'cargo/x86_64-unknown-linux-musl/release/six-run')]
modules += [(name,DROSS/'desktop/fonts'/name) for name in ['NotoSans-Regular.ttf','NotoSansMono-Regular.ttf']]
run(['python3',DROSS/'stage-image.py','--out',vm,'--init-conf',conf,'--rootfs',vm/'empty.tar','--features','unix',
     '--omit-module','selftest',*[f'--module={name}={file}' for name,file in modules]],name='stage')
shutil.copy2(vm/'manifest.json',a.out/'manifest.json')
spec = importlib.util.spec_from_file_location('ui_qemu',DROSS/'desktop/ui-native/test-qemu.py')
ui = importlib.util.module_from_spec(spec); spec.loader.exec_module(ui)
os.environ['TIMEOUT'] = str(a.seconds)
# NetworkedMachine retains live VM files under the build directory; copy evidence afterward.
machine = ui.NetworkedMachine(vm,['-net','none','-drive',f'if=none,id=stick,format=raw,cache=none,file={disk}',
    '-device','usb-storage,bus=xhci.0,drive=stick'],memory='16G')
log = lambda: machine.log.read_text(errors='replace')
record = {'source_key':source_key,'source_snapshot_sha256': hashlib.sha256((a.out/'source.tar.gz').read_bytes()).hexdigest(), 'sdk_fingerprint': sdk_key, 'command':machine.qemu.args,'source':subprocess.check_output(['git','rev-parse','HEAD'],cwd=REPO,text=True).strip()}
try:
    machine.until('Six',lambda: 'started oscar-six' in log())
    time.sleep(3)
    with socket.socket(socket.AF_UNIX) as connection:
        connection.connect(str(machine.monitor))
        def type_in(text):
            for key in ui.typed_keys(text):
                connection.sendall(f'sendkey {key}\n'.encode()); time.sleep(0.05)
        type_in(':e dross/toolchain/window/src/main.rs\n')
        time.sleep(2)
        source = (HERE/'window/src/main.rs').read_text().splitlines()
        for needle in ['let count =', 'let label =']:
            line = next(index + 1 for index, text in enumerate(source) if needle in text)
            type_in(f':{line}\n0f0i4')
            machine.press(connection,'esc')
        type_in(':w\n')
        time.sleep(1)
        machine.shot(connection,'edited')
        type_in(':make\n')
        time.sleep(3)
        machine.shot(connection,'compiling')
        last_shot = time.monotonic()
        while 'NATIVE-BUILD-EXIT-' not in log():
            if time.monotonic() - last_shot > 10:
                machine.shot(connection,'compiling')
                last_shot = time.monotonic()
            if machine.qemu.poll() is not None or time.monotonic() > machine.end:
                raise RuntimeError('Native compilation ended or timed out')
            time.sleep(0.2)
        machine.until('build output drained', lambda: 'oscar-six: Finished.' in log() or 'oscar-six: Stopped with exit code' in log())
        time.sleep(1)
        record['build_status'] = re.search(r'NATIVE-BUILD-EXIT-(\d+)',log())[1]
        machine.shot(connection,'built')
        if record['build_status'] != '0':
            raise RuntimeError('Native build failed; see the Six terminal screenshot and build log on disk')
        machine.press(connection,'meta_l-spc')
        type_in('count')
        machine.press(connection,'ret')
        machine.until('native counter',lambda: 'launcher: started native-counter from disk' in log() and 'std-window: ready' in log())
        machine.shot(connection,'counter')
        machine.press(connection,'ret')
        machine.until('edited behavior',lambda: 'std-window: count=41' in log())
        machine.shot(connection,'counted')
        record['passed'] = True
        connection.sendall(b'quit\n')
    machine.qemu.wait(timeout=10)
finally:
    if machine.qemu.poll() is None:
        machine.qemu.kill(); machine.qemu.wait()
    shutil.copy2(machine.log,a.out/'serial.log')
    for file in vm.glob('*.png'): shutil.copy2(file,a.out/file.name)
    (a.out/'run.json').write_text(json.dumps(record,indent=2)+'\n')
recovery = subprocess.run(['/usr/sbin/e2fsck','-fy',str(disk)],capture_output=True,text=True)
(a.out/'fsck-recovery.log').write_text(recovery.stdout+recovery.stderr)
verified = subprocess.run(['/usr/sbin/e2fsck','-fn',str(disk)],capture_output=True,text=True)
(a.out/'fsck-verified.log').write_text(verified.stdout+verified.stderr)
assert verified.returncode == 0
built = a.out/'built'; built.mkdir(exist_ok=True)
record['native_images'] = {}
for name in ['native-counter','oscar-notepad','oscar-scrawl','oscar-six','oscar-terminal','trash'] + (['oscar-quake-wgpu','oscar-chat-gui','oscar-webb3','oscar-controls','oscar-quake-session'] if a.quake else []):
    image = built/name
    run(['/usr/sbin/debugfs','-R',f'dump /oscar/bin/{version}/{name} {image}',disk],name='dump-'+name)
    record['native_images'][name] = {**check(image,'x86_64'),'sha256':hashlib.sha256(image.read_bytes()).hexdigest()}
for guest, local in [('work/build.log','guest-build.log'),('src/dross/toolchain/window/src/main.rs','edited-main.rs')]:
    run(['/usr/sbin/debugfs','-R',f'dump /{guest} {a.out/local}',disk],name='dump-'+local)
edited = (a.out/'edited-main.rs').read_text()
assert 'Mutex::new(40)' in edited and 'Label::plain("40")' in edited
(a.out/'run.json').write_text(json.dumps(record,indent=2)+'\n')
print(('Native Quake compiled in guest; ' if a.quake else '') + 'PASS: Six edited source; unixd tools built native apps; the native counter changed from 0 to 40 and then 41')
