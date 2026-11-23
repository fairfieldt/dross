#!/usr/bin/env python3
"""Six on the RV64 desktop under QEMU, where there is no Rust toolchain or language server: it opens, highlights, edits and saves, and says plainly what
isn't there, with and without its Linux helper, and with no disk. A machine with KVM isn't needed, as this is TCG: run it on voyage. Input goes in by the
serial console, as rv-desktop's `SeatLines` describes, and pictures of scanout go to target/rv64-six/SCENARIO. What Six's status row says reaches the log.
Needs `python3 unix/build.py --arch riscv64` first, and rv-desktop's `SeatLines`. Off a Mac, CC_riscv64gc_unknown_none_elf has to name a compiler for the
Radeon C core and fsd: see rv64/build.sh. The disk is `test-disk`, in memory, as this desktop has none yet: `no-disk` is what it does now."""
import os, re, shutil, struct, subprocess, sys, tempfile, threading, time, zlib
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import cohort
from pack import pack

ROOT = cohort.ROOT
sys.path.insert(0, str(ROOT / 'desktop/tools'))
import app_catalog

OUTPUT = ROOT / 'target/rv64-six'
QEMU = os.environ.get('QEMU_RV64', 'qemu-system-riscv64')
NATIVE = ROOT / 'desktop/target/riscv64gc-unknown-none-elf/release'
LINUX = ROOT / 'desktop/target/rv64-linux/riscv64gc-unknown-linux-musl/release'
# Under TCG on a shared machine, how long what's only a matter of a key can take, in seconds. Nothing here may need longer.
PROMPT = 45
ESCAPE = 0x29
SOURCE = 'pub fn main() {\n    let x = 1;\n    let y = 2;\n    if x > y { return; }\n}\n' * 4


def build():
    def native(*arguments):
        subprocess.run(['cargo', 'build', '--manifest-path', 'desktop/Cargo.toml', '--release', '--target', 'riscv64gc-unknown-none-elf',
                        '--config', 'profile.release.debug=0', *arguments], cwd=ROOT, check=True)
    subprocess.run(['sh', 'rv64/build.sh', 'rv-desktop'], cwd=ROOT, check=True)
    native('-p', 'oscar-six', '--features', 'app', '--bin', 'oscar-six')
    native('-p', 'oscar-launcher', '--features', 'native', '--bin', 'oscar-launcher')
    native('-p', 'oscar-trash', '--features', 'app', '--bin', 'oscar-terminal')
    key = 'CARGO_TARGET_RISCV64GC_UNKNOWN_LINUX_MUSL'
    subprocess.run(['cargo', 'build', '--manifest-path', 'desktop/Cargo.toml', '--release', '--target', 'riscv64gc-unknown-linux-musl', '-p', 'six-run',
                    '--features', 'app', '--bin', 'six-run'], cwd=ROOT, check=True,
                   env=dict(os.environ, CARGO_TARGET_DIR=str(ROOT / 'desktop/target/rv64-linux'),
                            **{f'{key}_LINKER': 'rust-lld', f'{key}_RUSTFLAGS': '-C link-self-contained=yes -C target-feature=+crt-static'}))
    subprocess.run(['cargo', 'build', '--release', '--target', 'riscv64gc-unknown-none-elf', '--config', 'profile.release.debug=0', '-p', 'fsd'], cwd=ROOT, check=True)


def disk(path):
    with tempfile.TemporaryDirectory() as tree:
        (Path(tree) / 'main.rs').write_text(SOURCE)
        subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(path), '32', tree], check=True, stdout=subprocess.DEVNULL)


def bundle(place, helper, with_disk):
    """The desktop's own modules, and what's being tried. The root has a shell and no Rust, Git or language server."""
    stage = cohort.STAGE
    fonts = {name: ROOT / 'desktop/fonts' / name for name in ['NotoSans-Regular.ttf', 'NotoSansMono-Regular.ttf']}
    dns = place / 'dns-server'
    dns.write_text(cohort.DNS_SERVER + '\n')
    marker = place / 'seat-test'
    marker.write_text('The serial console is a seat.\n')
    grants = place / 'launcher-grants'
    modules = {'launcher-grants': grants, 'init': ROOT / 'target/rv64-modules/rv-desktop.elf', 'unixd': stage / 'unixd', 'unix-netd': stage / 'unix-netd', 'serviced': stage / 'serviced',
               'dns-server': dns, 'unix-terminal-bridge': stage / 'unix-terminal-bridge', 'rootfs.tar': stage / 'rootfs.tar',
               'oscar-terminal': NATIVE / 'oscar-terminal', 'oscar-launcher': NATIVE / 'oscar-launcher', 'oscar-six': NATIVE / 'oscar-six', 'seat-test': marker, **fonts}
    grants.write_bytes(app_catalog.rv_launcher_header(modules))
    if helper:
        modules['six-run'] = LINUX / 'six-run'
    if with_disk:
        disk(place / 'test-disk')
        modules['test-disk'] = place / 'test-disk'
        modules['fsd'] = ROOT / 'target/riscv64gc-unknown-none-elf/release/fsd'
    pack(place / 'bundle', list(modules.items()))
    return place / 'bundle'


def png(path, width, rows):
    def chunk(kind, data):
        return struct.pack('>I', len(data)) + kind + data + struct.pack('>I', zlib.crc32(kind + data))
    raw = b''.join(b'\0' + bytes(int(digit, 16) * 17 for digit in row) for row in rows)
    path.write_bytes(b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', width, len(rows), 8, 2, 0, 0, 0)) +
                     chunk(b'IDAT', zlib.compress(raw)) + chunk(b'IEND', b''))


class Machine:
    def __init__(self, place, image, modules):
        self.place = place
        self.log = (place / 'uart.log').open('wb')
        self.text = ''
        self.process = subprocess.Popen(['timeout', os.environ.get('TIMEOUT', '1500'), QEMU, '-machine', 'virt', '-cpu', 'sifive-u54', '-smp', '4', '-m', '2G',
                                         '-kernel', str(image), '-initrd', str(modules), '-nographic', '-monitor', 'none', '-no-reboot', '-nic', 'none'],
                                        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        self.reading = threading.Thread(target=self.reader, daemon=True)
        self.reading.start()

    def reader(self):
        for line in self.process.stdout:
            self.log.write(line)
            self.log.flush()
            self.text += line.decode(errors='replace')

    def send(self, line):
        self.process.stdin.write(line.encode() + b'\n')
        self.process.stdin.flush()
        time.sleep(0.5)

    def wait_for(self, wanted, limit, after=0):
        """Returns how long it took. A panic, or the machine ending, fails it at once."""
        start = time.monotonic()
        while time.monotonic() - start < limit:
            if self.text.count(wanted) > after:
                return time.monotonic() - start
            if 'panic' in self.text:
                raise SystemExit(f'a panic; see {self.place}/uart.log')
            if self.process.poll() is not None:
                break
            time.sleep(0.25)
        raise SystemExit(f'{wanted!r} did not appear in {limit} s; see {self.place}/uart.log')

    def keys(self, text, then_enter=True):
        self.send(f't {text}')
        if then_enter:
            self.send('n')

    def escape(self):
        self.send(f'd {ESCAPE:x}')
        self.send(f'u {ESCAPE:x}')

    def says(self, line, wanted):
        """Runs an Ex command, and it has to say this, in good time, with no window in the way of the next key."""
        before = self.text.count(wanted)
        self.keys(line)
        took = self.wait_for(wanted, PROMPT, before)
        print(f'  {line}: {wanted!r} after {took:.0f} s', flush=True)

    def shot(self, name):
        count = self.text.count('shot ')
        self.send('s')
        self.wait_for('shot ', 120, count)
        start = self.text.rindex('shot ')
        width, height = map(int, re.match(r'shot (\d+) (\d+)', self.text[start:]).groups())
        end = time.monotonic() + 180
        while time.monotonic() < end:
            rows = re.findall(r'row ([0-9a-f]+)', self.text[start:])
            if len(rows) >= height:
                break
            time.sleep(1)
        rows = rows[:height]
        if len(rows) != height or any(len(row) != 3 * width for row in rows):
            raise SystemExit(f'incomplete {name} frame; see {self.place}/uart.log')
        png(self.place / f'{name}.png', width, rows)
        return rows

    def stop(self):
        self.process.terminate()
        self.process.wait()
        self.reading.join(10)
        self.log.close()


def keyword_pixels(rows):
    """Pixels of the color keywords are drawn in: redder and bluer than they're green. Nothing else in the window is."""
    count = 0
    for row in rows:
        for at in range(0, len(row), 3):
            red, green, blue = (int(row[at + n], 16) for n in range(3))
            if red >= green + 3 and blue >= green:
                count += 1
    return count


def different(first, second):
    return sum(a != b for x, y in zip(first, second) for a, b in zip(x, y))


def scenario(name, image, helper, with_disk):
    place = OUTPUT / name
    shutil.rmtree(place, ignore_errors=True)
    place.mkdir(parents=True)
    print(f'== {name}', flush=True)
    machine = Machine(place, image, bundle(place, helper, with_disk))
    try:
        machine.wait_for('native terminal ready', 900)
        time.sleep(10)
        machine.send('h')
        time.sleep(5)
        machine.send('t six')
        time.sleep(3)
        machine.send('n')
        took = machine.wait_for('launcher: started oscar-six', 120)
        print(f'  started after {took:.0f} s', flush=True)
        time.sleep(15)
        blank = machine.shot('started')
        if keyword_pixels(blank):
            raise SystemExit('keyword colors before there is any code')
        missing = "Linux programs aren't available here."
        if with_disk:
            machine.keys(':e main.rs')
            time.sleep(10)
            opened = machine.shot('opened')
            coloured = keyword_pixels(opened)
            print(f'  opened: {coloured} pixels in the keyword color', flush=True)
            if coloured < 20:
                raise SystemExit(f'main.rs is not highlighted; see {place}/opened.png')
            # An edit, saved and read back through fsd.
            machine.keys('Oconst Z: u8 = 7;', False)
            machine.escape()
            time.sleep(5)
            edited = machine.shot('edited')
            if different(opened, edited) < 50:
                raise SystemExit('the edit does not show')
            machine.says(':w', 'oscar-six: Saved main.rs')
            machine.wait_for('rv-desktop: test disk flushed', PROMPT)
            machine.keys(':e!')
            time.sleep(10)
            again = machine.shot('read-back')
            if different(edited, again) > 2000 or different(opened, again) < 50:
                raise SystemExit(f'what was read back is not what was saved; see {place}')
        else:
            machine.says(':e main.rs', "oscar-six: Can't open main.rs: Files aren't available here.")
            machine.says(':w name.rs', "oscar-six: Can't save name.rs: Files aren't available here.")
            machine.keys('Otyped here', False)
            machine.escape()
            time.sleep(5)
            if different(blank, machine.shot('typed')) < 50:
                raise SystemExit('typing does not show with no disk')
        # What needs Linux programs that aren't here. With no helper, one message for all of them; with one, what each of them comes to.
        machine.says(':Problems', "oscar-six: rust-analyzer isn't running. Use :set lsp.")
        machine.says(':make', f'oscar-six: {missing}' if not helper else "oscar-six: That program isn't installed here.")
        machine.says(':Git', f'oscar-six: {missing}' if not helper else "oscar-six: Git isn't available here.")
        if with_disk:
            machine.keys(':set lsp')
            machine.keys('x', False)
            machine.wait_for(f'oscar-six: {missing}' if not helper else "oscar-six: rust-analyzer isn't available here.", PROMPT)
            machine.says(':Problems', "oscar-six: rust-analyzer isn't available here.")
            # All of that left the editor as it was: it edits and saves as before.
            machine.keys('u', False)
            machine.keys('Olet w = 3;', False)
            machine.escape()
            before = machine.text.count('oscar-six: Saved main.rs')
            machine.keys(':w')
            took = machine.wait_for('oscar-six: Saved main.rs', PROMPT, before)
            print(f'  saved again after {took:.0f} s', flush=True)
        final = machine.shot('final')
        if with_disk and keyword_pixels(final) < 20:
            raise SystemExit(f'the highlighting has gone; see {place}/final.png')
        if 'panic' in machine.text:
            raise SystemExit(f'a panic; see {place}/uart.log')
    finally:
        machine.stop()
    build_line = re.search(r'rv-desktop: build \S+', machine.text)
    print(f'  {build_line[0] if build_line else "no build line"}', flush=True)
    for line in machine.text.splitlines():
        if 'oscar-six:' in line or 'launcher: ' in line or 'six-run' in line:
            print('  ' + line[:150], flush=True)
    print(f'six on riscv64, {name}: ok', flush=True)


def main():
    build()
    image = ROOT / 'target/dross-rv64-rv-desktop.Image'
    wanted = sys.argv[1:] or ['helper-no-tools', 'no-helper', 'no-disk']
    table = {'helper-no-tools': (True, True), 'no-helper': (False, True), 'no-disk': (True, False), 'no-disk-no-helper': (False, False)}
    for name in wanted:
        scenario(name, image, *table[name])


if __name__ == '__main__':
    main()
