#!/usr/bin/env python3
"""Power-loss test on disposable images. Boots dross in QEMU on an NBD disk with a volatile write cache
(nbddisk.py), runs crash-workload on it, kills QEMU at a random moment, and makes the disk what a power cut could leave:
everything flushed, plus none, all or a random subset of the writes since. Then, on a copy, Linux's e2fsck replays the journal
and must find nothing to repair, and everything the guest reported durable must be there. Then it boots the crashed
image, fsd recovers it, and the guest checks every file and carries on. Extra sampled points check complete-tree
integrity and consistency with one nondecreasing guest transcript prefix. Asynchronous serial receipt cannot establish
the true acknowledgement time at those points; the post-kill check uses every drained acknowledgement strictly.
usage: crash-test.py OUT [--iterations N] [--workers N] [--samples N] [--mmap]"""
import argparse, bisect, json, os, random, re, shutil, signal, struct, subprocess, sys, tempfile, threading, time, traceback
from pathlib import Path
here = Path(__file__).resolve().parent
dross = here.parent.parent
sys.path.insert(0, str(here))
import nbddisk
ACCEL = 'kvm' if os.access('/dev/kvm', os.W_OK) else 'tcg,thread=multi'
sbin = Path('/opt/homebrew/opt/e2fsprogs/sbin' if Path('/opt/homebrew/opt/e2fsprogs/sbin').is_dir() else '/usr/sbin')
BAD = ['Fix?', 'Clear?', 'Salvage?', 'count wrong', 'bitmap differences', 'has zero dtime', 'UNEXPECTED INCONSISTENCY', 'Connect to', 'Unattached', 'Relocate']
MAGIC = 0x31574353
ROT = [bytes((base + i) & 255 for i in range(4096)) for base in range(256)]
SECTOR_FILE = 64 << 10


def expected(off, n, seed):
    """crash-workload's fill()."""
    out = bytearray()
    at = off
    end = off + n
    while at < end:
        page, inner = at // 4096, at % 4096
        take = min(4096 - inner, end - at)
        base = (seed * 31 + page * 7 + 1) & 255
        out += ROT[base][inner:inner + take]
        at += take
    return bytes(out)


class Model:
    """What the guest has said: for each name, what it may hold now."""
    def __init__(self):
        self.allowed = {}
        self.logs = {}
        self.sectors = {}
        self.boot_have = None

    def line(self, line):
        if 'CW ' not in line:
            return
        w = line[line.index('CW '):].split()
        arity = {'intent': 4, 'ack': 4, 'logack': 4, 'sector': 5, 'have': 5, 'synced': 2, 'done': 2}
        if len(w) < 2 or w[1] not in arity or len(w) != arity[w[1]]:
            raise ValueError(f'invalid workload line: {line!r}')
        if any(not 0 <= int(value) < 1 << 64 for value in w[3:]):
            raise ValueError(f'invalid workload number: {line!r}')
        if w[1] == 'intent':
            self.allowed.setdefault(w[2], {0}).add(int(w[3]))
        elif w[1] == 'ack':
            self.allowed[w[2]] = {int(w[3])}
        elif w[1] == 'logack':
            self.logs[w[2]] = max(self.logs.get(w[2], 0), int(w[3]))
        elif w[1] == 'sector':
            self.sectors[(w[2], int(w[3]))] = max(self.sectors.get((w[2], int(w[3])), 0), int(w[4]))

    def copy(self):
        m = Model()
        m.allowed = {k: set(v) for k, v in self.allowed.items()}
        m.logs = dict(self.logs)
        m.sectors = dict(self.sectors)
        return m

    def adopt(self, tree):
        """After recovery, what is there is what the next run starts from."""
        for name, seed in list(self.allowed.items()):
            self.allowed[name] = {tree.get(name, 0)}

    def problems(self, tree):
        bad = []
        for name in sorted(self.allowed.keys() | tree.seeds.keys()):
            allowed = self.allowed.get(name, {0})
            seed = tree.seeds.get(name, 0)
            if seed not in allowed or (seed == 0 and name in tree.seeds):
                bad.append(f'{name}: seed {seed}, allowed {sorted(allowed)[:6]}')
        for name, length in self.logs.items():
            if tree.logs.get(name, -1) < length:
                bad.append(f'{name}: {tree.logs.get(name, "missing")} < durable {length}')
        for (name, sector), counter in self.sectors.items():
            got = tree.sectors.get((name, sector), 0)
            if got < counter or name not in tree.logs:
                bad.append(f'{name}: sector {sector} counter {got} < durable {counter}')
        return bad


class Tree:
    def __init__(self):
        self.seeds, self.logs, self.sectors = {}, {}, {}


class PrefixChecker:
    """One complete guest prefix for each host record, advancing monotonically.

    Serial receipt is a lower bound on the guest's progress, not its true time.
    A later-received ack may already have happened at the sampled disk point.
    Thus this checks transcript consistency, not actual acknowledgement timing.
    The live harness supplies the baseline, including prior sector guarantees.
    """
    def __init__(self, baseline, lines):
        self.records, self.models = [], [baseline.copy()]
        self.last = 0
        self.last_record = -1
        self.selected = []
        for record, line in lines:
            if (self.records and record <= self.records[-1]) or 'CW ' not in line:
                raise ValueError('expected strictly ordered workload lines')
            self.records.append(record)
            m = self.models[-1].copy()
            m.line(line)
            self.models.append(m)

    def check(self, record, trees):
        """Check all observations at this record together; return diagnostics."""
        if record <= self.last_record:
            raise ValueError('group observations at equal records; visit records in increasing order')
        self.last_record = record
        lower = max(self.last, bisect.bisect_right(self.records, record))
        best = None
        for prefix in range(lower, len(self.models)):
            bad = [b for tree in trees for b in self.models[prefix].problems(tree)]
            if not bad:
                self.last = prefix
                self.selected.append((record, prefix, self.records[prefix - 1] if prefix else -1))
                return []
            if best is None or len(bad) < len(best[1]):
                best = (prefix, bad)
        return [f'no complete nondecreasing guest prefix at record {record}; received/previous lower bound {lower}; closest prefix {best[0]}', *best[1]]


def inspect_tree(root):
    """Validate every dumped regular file independently of transcript timing."""
    bad, tree = [], Tree()
    for path in sorted(root.rglob('*')):
        name = str(path.relative_to(root))
        if path.is_symlink():
            if not path.name.startswith('s') or os.readlink(path) != 'f1':
                bad.append(f'{name}: unsupported symlink target {os.readlink(path)!r}')
            continue
        if path.is_dir():
            continue
        if not path.is_file():
            bad.append(f'{name}: unsupported entry type')
            continue
        data = path.read_bytes()
        base = path.name
        tree.logs[name] = len(data)
        if base[0] == 'l':
            if data != expected(0, len(data), 7):
                bad.append(f'{name}: log content')
        elif base[0] in 'om':
            if len(data) % 512:
                bad.append(f'{name}: size {len(data)}')
            for i in range(0, len(data) - 511, 512):
                counter, sector = struct.unpack_from('<QQ', data, i)
                tree.sectors[(name, i // 512)] = counter
                if counter == 0 and sector == 0:
                    if any(data[i:i + 512]):
                        bad.append(f'{name}: sector {i // 512} neither zero nor a record')
                elif sector != i // 512 or data[i + 16:i + 512] != bytes([(counter * 13 + sector) & 255]) * 496:
                    bad.append(f'{name}: sector {i // 512} torn or misplaced')
        elif base[0] in 'ftbnhx':
            if not data and base[0] != 'f':
                continue
            if len(data) < 24:
                if base[0] == 'f':
                    bad.append(f'{name}: {len(data)} bytes')
                continue
            magic, _, seed, size = struct.unpack_from('<IIQQ', data)
            if magic != MAGIC:
                bad.append(f'{name}: header {data[:8].hex()}')
                continue
            if base[0] == 'f':
                tree.seeds[name] = seed
                if size != len(data):
                    bad.append(f'{name}: {len(data)} bytes, header says {size}')
            want = expected(24, len(data) - 24, seed)
            if data[24:] != want:
                at = next(i for i in range(len(want)) if data[24 + i] != want[i]) + 24
                bad.append(f'{name}: content differs at {at} of {len(data)}, seed {seed}, got {data[at:at + 16].hex()} want {expected(at, 16, seed).hex()}')
        else:
            bad.append(f'{name}: unsupported regular file')
    return bad, tree


def check_tree(root, model):
    bad, tree = inspect_tree(root)
    return bad + model.problems(tree), tree.seeds


def fsck(image):
    """Independent replay, then a read-only check. Returns what is wrong."""
    env = dict(os.environ, LC_ALL='C')
    for args in (['-E', 'journal_only', '-y'], ['-fn']):
        r = subprocess.run([sbin / 'e2fsck', *args, str(image)], text=True, errors='replace', capture_output=True, env=env)
        out = r.stdout + r.stderr
        for b in BAD:
            if b.lower() in out.lower():
                return f'e2fsck {args} said {b}:\n{out}'
        # lwext4 never collapses a tree after truncating: a hint, which -n can only decline. The only allowance.
        if r.returncode != 0 and not (r.returncode == 4 and 'Optimize? no' in out):
            return f'e2fsck {args} exit {r.returncode}:\n{out}'
    return None


def inspect_image(image, work, subdir='w', allow_missing=False):
    """Replay a disposable image copy, check structure, then inspect all content."""
    problem = fsck(image)
    if problem:
        return [problem], Tree()
    dump = Path(tempfile.mkdtemp(dir=work))
    try:
        r = subprocess.run([sbin / 'debugfs', '-R', f'rdump /{subdir} {dump}', str(image)], text=True, errors='replace', capture_output=True)
        root = dump / subdir
        # Unprivileged rdump cannot chown root-owned files; this does not
        # prevent extraction. No other diagnostic is silently discarded.
        ownership = re.compile(r'(?:dump_file|rdump): Operation not permitted while changing ownership of ' + re.escape(str(root)) + r'(?:/.*)?$')
        errors = '\n'.join(s for s in r.stderr.splitlines() if not s.startswith('debugfs ') and not ownership.fullmatch(s))
        # Before the first mkdir, /w legitimately does not exist. Do not turn
        # arbitrary extraction failures into an empty, apparently valid tree.
        if allow_missing and not r.returncode and not r.stdout.strip() and not root.exists() and errors == f'/{subdir}: File not found by ext2_lookup ':
            return [], Tree()
        if r.returncode or errors or r.stdout.strip() or not root.is_dir() or root.is_symlink():
            return [f'debugfs extraction failed ({r.returncode}): {r.stdout}{r.stderr}'], Tree()
        return inspect_tree(root)
    finally:
        shutil.rmtree(dump, ignore_errors=True)


def check_image(image, model, work, subdir='w'):
    """Strict post-kill check against every drained acknowledgement."""
    bad, tree = inspect_image(image, work, subdir)
    return bad + model.problems(tree), tree.seeds


def clone(source, dest):
    # APFS's clone, or Linux's where the filesystem has one.
    subprocess.run(['cp', '-c' if sys.platform == 'darwin' else '--reflink=auto', str(source), str(dest)], check=True)


def subset(rng, pending, mode):
    if mode == 'none':
        return []
    if mode == 'all':
        return pending
    if mode == 'prefix':
        return pending[:rng.randint(0, len(pending))]
    keep = rng.random()
    return [w for w in pending if rng.random() < keep]


# Of the sampled crash points, how many left how many transactions for replay.
REPLAYS = {}


def transactions_to_replay(image):
    r = subprocess.run([sbin / 'debugfs', '-R', 'logdump', str(image)], text=True, errors='replace', capture_output=True)
    return r.stdout.count('(commit block)')


def sample_log(log_path, base, model, work, rng, samples, report, tail=0, trace=None, stop=None):
    """Rebuilds the disk along a run's log and checks random moments with random unflushed subsets."""
    records = 0
    for _ in nbddisk.read_log(log_path):
        records += 1
    if not records:
        return 0, False
    points = sorted(rng.randrange(max(0, records - tail) if tail and i % 2 else 0, records) for i in range(samples))
    # Half of them just after a commit block: a queue's commit blocks land one at a time, and each is a different filesystem.
    commits = [i for i, (kind, _, data) in enumerate(nbddisk.read_log(log_path)) if kind == nbddisk.LOG_WRITE and data[:8] == b'\xc0\x3b\x39\x98\x00\x00\x00\x02']
    if commits:
        points = sorted(points[:len(points) // 2] + [rng.choice(commits) for _ in range(samples - len(points) // 2)])
    # Receipt order across the serial reader and NBD threads is not guest order.
    # Search all complete guest prefixes, retaining every intervening guarantee.
    lines = []
    for i, (kind, _, data) in enumerate(nbddisk.read_log(log_path)):
        if kind == nbddisk.LOG_LINE:
            lines.append((i, data.decode(errors='strict')))
    checker = PrefixChecker(model, lines)
    live = work / 'sample-live.img'
    clone(base, live)
    fd = os.open(live, os.O_RDWR)
    pending = []
    checked = 0
    try:
        for i, (kind, offset, data) in enumerate(nbddisk.read_log(log_path)):
            if stop and stop.is_set():
                break
            if kind == nbddisk.LOG_WRITE:
                pending.append((offset, data))
            elif kind == nbddisk.LOG_FLUSH:
                for off, d in pending:
                    os.pwrite(fd, d, off)
                pending = []
            group = []
            while points and points[0] == i:
                points.pop(0)
                state = work / f'sample-{len(group)}.img'
                clone(live, state)
                mode = rng.choice(['none', 'all', 'random', 'random', 'prefix'])
                sfd = os.open(state, os.O_RDWR)
                for off, d in subset(rng, pending, mode):
                    os.pwrite(sfd, d, off)
                os.close(sfd)
                unreplayed = work / f'sample-{len(group)}-unreplayed.img'
                clone(state, unreplayed)
                try:
                    n = transactions_to_replay(unreplayed)
                    n = '10+' if n >= 10 else '2-9' if n >= 2 else str(n)
                    REPLAYS[n] = REPLAYS.get(n, 0) + 1
                    bad, tree = inspect_image(state, work, allow_missing=True)
                except Exception:
                    # Keep this checkpoint, rather than reporting the final
                    # post-kill disk as though it were the failed sample.
                    bad, tree = ['sample inspection failed: ' + traceback.format_exc()], Tree()
                checked += 1
                group.append((state, unreplayed, mode, bad, tree))
            if not group:
                continue
            prefix_bad = checker.check(i, [entry[4] for entry in group]) if not any(entry[3] for entry in group) else []
            failed = bool(prefix_bad) or any(entry[3] for entry in group)
            for state, unreplayed, mode, bad, tree in group:
                if bad or prefix_bad:
                    bad = bad + prefix_bad
                    keep = report(f'sample at record {i}/{records} mode {mode}, {len(pending)} writes unflushed', bad)
                    if keep:
                        shutil.copy(unreplayed, keep)
                        shutil.copy(log_path, str(keep) + '.nbdlog')
                        (Path(str(keep) + '.model.json')).write_text(json.dumps(model_dict(model), indent=1))
                state.unlink()
                unreplayed.unlink()
            if failed:
                return checked, True
    finally:
        os.close(fd)
        live.unlink()
        if trace:
            Path(trace).write_text(json.dumps({'oracle': 'guest-prefix-consistency',
                'limit': 'Asynchronous serial receipt does not establish actual acknowledgement timing.',
                'baseline': model_dict(model), 'checked': checked, 'selected': checker.selected}, indent=1))
    return checked, False


def model_dict(model):
    return {'allowed': {k: sorted(v) for k, v in model.allowed.items()},
            'logs': model.logs, 'sectors': [[n, s, c] for (n, s), c in model.sectors.items()]}


class Worker:
    def __init__(self, index, args, esp, firmware, out, seed, stop):
        self.index, self.args, self.firmware, self.out = index, args, firmware, out / f'w{index}'
        self.out.mkdir(parents=True, exist_ok=True)
        self.rng = random.Random(seed)
        self.work = Path(tempfile.mkdtemp(prefix=f'crash{index}-', dir=args.scratch))
        self.image = self.work / 'disk.img'
        # QEMU's FAT view of a directory is writable only per directory, and firmware wants it writable.
        self.esp = self.work / 'esp'
        shutil.copytree(esp, self.esp)
        self.failures = []
        self.iterations = self.samples = 0
        self.kills = {}
        self.stop = stop
        self.current_log = None

    def report(self, what, bad):
        text = f'worker {self.index} iteration {self.iterations}: {what}\n' + '\n'.join(str(b) for b in bad[:20])
        print('FAIL', text, flush=True)
        self.failures.append(text)
        self.stop.set()
        keep = self.out / f'fail-{len(self.failures)}.img'
        (self.out / f'fail-{len(self.failures)}.txt').write_text(text + '\n')
        if self.current_log and self.current_log.exists():
            shutil.copy(self.current_log, str(keep) + '.nbdlog')
        return keep

    def boot(self, log):
        sock = str(self.work / 'nbd.sock')
        disk = nbddisk.Disk(str(self.image), sock, log=log)
        vars_ = self.work / 'vars.fd'
        shutil.copy(self.firmware[1], vars_)
        cmd = ['qemu-system-x86_64', '-machine', 'q35,i8042=off', '-accel', ACCEL, '-cpu', 'IvyBridge,+x2apic', '-smp', str(self.args.smp), '-m', '1G',
               '-device', 'intel-iommu,intremap=off', '-device', 'qemu-xhci,id=xhci',
               '-drive', f'if=pflash,format=raw,readonly=on,file={self.firmware[0]}', '-drive', f'if=pflash,format=raw,file={vars_}',
               '-drive', f'format=raw,file=fat:rw:{self.esp}', '-device', 'isa-debug-exit,iobase=0xf4,iosize=4',
               '-blockdev', f'driver=nbd,node-name=stick,server.type=unix,server.path={sock},export=disk', '-device', 'usb-storage,bus=xhci.0,drive=stick',
               '-serial', 'stdio', '-display', 'none', '-no-reboot', '-net', 'none', '-monitor', 'none']
        return disk, subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL, text=True, errors='replace')

    def iteration(self, model):
        i = self.iterations
        base = self.work / 'base.img'
        clone(self.image, base)
        log_path = self.work / 'run.log'
        self.current_log = log_path
        log = nbddisk.Log(log_path)
        disk, qemu = self.boot(log)
        console = self.out / 'last-console.log'
        state = {'live': model.copy(), 'run': model.copy()}
        recovered_copy = self.work / 'recovered.img'
        recovered_copy.unlink(missing_ok=True)
        have = {}
        synced = threading.Event()
        problems = []
        tail = []

        def recovered():
            # What the guest found after recovery must be allowed, and the run goes on from it.
            seeds = {k: v[0] for k, v in have.items() if '/' not in k and k[0] == 'f'}
            for name, allowed in model.allowed.items():
                if seeds.get(name, 0) not in allowed:
                    problems.append(f'guest found {name}: seed {seeds.get(name, 0)}, allowed {sorted(allowed)[:6]}')
            for name, length in model.logs.items():
                if have.get(name, (0, 0))[1] < length:
                    problems.append(f'guest found {name}: {have.get(name, (0, 0))[1]} bytes < durable {length}')
            for name in model.allowed:
                model.allowed[name] = {seeds.get(name, 0)}
            state['live'] = model.copy()
            state['run'] = model.copy()
            # What fsd's own recovery left, as Linux sees it: the guest has just synced.
            with disk.lock:
                clone(self.image, recovered_copy)

        def read_console():
            with open(console, 'w') as f:
                for line in qemu.stdout:
                    f.write(line)
                    f.flush()
                    tail.append(line)
                    del tail[:-40]
                    # The kill cut it short, so it says nothing: a number in it may be missing its last digits.
                    if not line.endswith('\n'):
                        break
                    line = line.rstrip()
                    if 'CW ' in line:
                        log.add(nbddisk.LOG_LINE, 0, line.encode())
                        w = line[line.index('CW '):].split()
                        if w[1] == 'have':
                            have[w[2]] = (int(w[3]), int(w[4]))
                        elif w[1] == 'bad':
                            problems.append(line)
                        elif w[1] == 'synced':
                            recovered()
                            synced.set()
                        else:
                            state['live'].line(line)
                    elif 'panic' in line or 'checks FAILED' in line:
                        problems.append(line)
        def reader():
            try:
                read_console()
            except Exception:
                problems.append('serial reader failed: ' + traceback.format_exc())
        thread = threading.Thread(target=reader, daemon=True)
        thread.start()
        deadline = time.time() + self.args.boot_timeout
        while not synced.is_set() and time.time() < deadline and not problems and qemu.poll() is None:
            time.sleep(0.05)
        booted = synced.is_set()
        if booted and self.args.clean_ops:
            try:
                code = qemu.wait(timeout=self.args.boot_timeout)
            except subprocess.TimeoutExpired:
                problems.append('no reboot within the timeout')
            else:
                if code != 33:
                    problems.append(f'QEMU exit {code}: ' + ''.join(tail[-8:]))
        elif booted:
            time.sleep(self.rng.uniform(0.05, self.args.max_run))
        else:
            problems.append('no sync within the boot timeout: ' + ''.join(tail[-10:]))
        clean = self.args.clean_ops and qemu.poll() is not None
        qemu.kill()
        qemu.wait()
        thread.join(timeout=5)
        qemu.stdout.close()
        log.close()
        live_model, run_model = state['live'], state['run']
        mode = self.rng.choice(['none', 'all', 'random', 'random', 'prefix'])
        if clean:
            mode = 'none'
        pending = len(disk.pending)
        disk.crash(lambda p: subset(self.rng, p, mode))
        stats = (disk.writes, disk.flushes, disk.written)
        disk.close()
        self.kills[mode] = self.kills.get(mode, 0) + 1
        if problems:
            self.report('boot or guest', problems)
            shutil.copy(self.image, self.out / f'fail-{len(self.failures)}.img')
            shutil.copy(console, self.out / f'fail-{len(self.failures)}-console.log')
            shutil.copy(base, self.out / f'fail-{len(self.failures)}-before-boot.img')
            return False
        if recovered_copy.exists():
            problem = fsck(recovered_copy)
            if problem:
                keep = self.report('after fsd recovered', [problem])
                shutil.copy(recovered_copy, keep)
                shutil.copy(base, str(keep) + '.before-boot')
                shutil.copy(console, str(keep) + '.console')
                return False
            recovered_copy.unlink()
        if clean:
            # A clean reboot leaves nothing to replay, with nothing unflushed.
            header = subprocess.run([sbin / 'dumpe2fs', '-h', str(self.image)], capture_output=True, text=True, errors='replace').stdout
            problem = None
            if pending:
                problem = f'{pending} writes unflushed at the end'
            elif 'needs_recovery' in header or 'Filesystem state:         clean' not in header:
                problem = 'not marked clean:\n' + header[:600]
            else:
                r = subprocess.run([sbin / 'e2fsck', '-fn', str(self.image)], capture_output=True, text=True, errors='replace')
                if r.returncode and not (r.returncode == 4 and 'Optimize? no' in r.stdout):
                    problem = r.stdout
            if problem:
                keep = self.report('after a clean reboot', [problem])
                shutil.copy(self.image, keep)
                shutil.copy(console, str(keep) + '.console')
                return False
        # Linux's view of what the crash left, on a copy.
        copy = self.work / 'copy.img'
        clone(self.image, copy)
        bad, seeds = check_image(copy, live_model, self.work)
        if bad:
            keep = self.report(f'after kill, mode {mode}, {pending} writes unflushed', bad)
            shutil.copy(self.image, keep)
            shutil.copy(console, str(keep) + '.console')
            return False
        copy.unlink()
        if self.args.samples:
            checked, failed = sample_log(log_path, base, run_model, self.work, self.rng, self.args.samples, self.report, 60 if self.args.clean_ops else 0, self.out / f'prefix-{i}.json', self.stop)
            self.samples += checked
            if failed:
                base.unlink()
                return False
        base.unlink()
        for name in live_model.allowed:
            model.allowed[name] = live_model.allowed[name]
        model.logs = live_model.logs
        model.sectors = live_model.sectors
        self.iterations += 1
        with open(self.out / 'progress.txt', 'a') as f:
            f.write(f'{i} ok mode {mode} unflushed {pending} writes {stats[0]} flushes {stats[1]} MiB {stats[2] >> 20} durable-files {sum(1 for v in model.allowed.values() if len(v) == 1 and 0 not in v)}\n')
        return True

    def run(self):
        try:
            self.run_iterations()
        except Exception:
            keep = self.report('harness exception', [traceback.format_exc()])
            if self.image.exists():
                shutil.copy(self.image, keep)

    def run_iterations(self):
        subprocess.run([sbin / 'mkfs.ext4', '-q', '-b', '4096', '-O', self.args.features, '-L', 'crash', str(self.image), f'{self.args.image_mib}M'], check=True)
        if self.args.linux_journal:
            # What a Linux mount leaves: a journal with 64-bit tags and version 3 checksums, which e2fsck checks on replay.
            script = self.work / 'journal.cmd'
            script.write_text('journal_open -c -v 3\njournal_close\n')
            subprocess.run([sbin / 'debugfs', '-w', '-f', str(script), str(self.image)], check=True, capture_output=True)
        if self.args.new_uuid:
            # The stored checksum seed now differs from what the UUID would give, so only code using the seed gets it right.
            subprocess.run([sbin / 'tune2fs', '-U', 'random', str(self.image)], check=True, capture_output=True)
        if self.args.tune:
            subprocess.run([sbin / 'tune2fs', '-O', self.args.tune, str(self.image)], check=True, capture_output=True)
        model = Model()
        fails = 0
        while self.iterations < self.args.iterations and fails == 0 and not self.stop.is_set():
            if not self.iteration(model):
                fails += 1
        shutil.rmtree(self.work, ignore_errors=True)


def build_esp(out, mmap, root, ops=0):
    """Only what a crash boot needs: the kernel, init, the disk's drivers and the workload."""
    target = dross / 'target'
    subprocess.run(['zig', 'cc', '-target', 'x86_64-linux-musl', '-static', '-O2', str(here / 'crash-workload.c'), '-o', str(target / 'linux/crash-workload')], check=True)
    conf = out / 'init.conf'
    # With --root there is no boot archive: the disk is all there is at /.
    conf.write_text(f'''channel disk
channel rootup
native usbd @disk=block
native fsd @disk=block @rootfs=service @rootup=ready %writable=1 %epoch=$boot-epoch
root rootfs rootup 60000
check crash-workload 0 /w {'mmap' if mmap else ''} {f'ops={ops}' if ops else ''}
{'reboot' if ops else ''}
''' if root else f'''channel disk
mount root /disk
native usbd @disk=block
native fsd @disk=block @root=service %writable=1 %epoch=$boot-epoch
check crash-workload 0 /disk/w {'mmap' if mmap else ''} {f'ops={ops}' if ops else ''}
{'reboot' if ops else ''}
''')
    env = dict(os.environ, KERNEL_FEATURES='unix', PROFILE='release', INIT_CONF=str(conf))
    subprocess.run([dross / 'build.sh'], cwd=dross, env=env, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    esp = out / 'esp'
    shutil.rmtree(esp, ignore_errors=True)
    (esp / 'EFI/BOOT').mkdir(parents=True)
    (esp / 'modules').mkdir()
    source = target / 'esp'
    shutil.copy(source / 'EFI/BOOT/BOOTX64.EFI', esp / 'EFI/BOOT/BOOTX64.EFI')
    shutil.copy(source / 'dross.elf', esp / 'dross.elf')
    for m in ['init', 'pcid', 'serviced', 'unixd', 'usbd', 'fsd', 'crash-workload', 'init.conf']:
        shutil.copy(source / 'modules' / m, esp / 'modules' / m)
    return esp


def firmware():
    for d in ['/opt/homebrew/share/qemu', '/usr/local/share/qemu', '/usr/share/qemu', '/usr/share/OVMF']:
        if os.path.isfile(f'{d}/edk2-x86_64-code.fd'):
            return f'{d}/edk2-x86_64-code.fd', f'{d}/edk2-i386-vars.fd'
        if os.path.isfile(f'{d}/OVMF_CODE_4M.fd'):
            return f'{d}/OVMF_CODE_4M.fd', f'{d}/OVMF_VARS_4M.fd'
    raise SystemExit('no OVMF firmware found')


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('out')
    ap.add_argument('--iterations', type=int, default=20, help='kills per worker, each on the image the last one left')
    ap.add_argument('--workers', type=int, default=6)
    ap.add_argument('--samples', type=int, default=8, help='extra crash points per run, checked without booting')
    ap.add_argument('--smp', type=int, default=2)
    ap.add_argument('--image-mib', type=int, default=128)
    ap.add_argument('--max-run', type=float, default=12.0, help='longest time to let the workload run before the kill')
    ap.add_argument('--boot-timeout', type=int, default=240)
    ap.add_argument('--mmap', action='store_true', help='also rewrite files through shared mappings')
    ap.add_argument('--root', action='store_true', help='the disk is the root, with no boot archive')
    ap.add_argument('--features', default='^orphan_file,^metadata_csum_seed', help='for mkfs.ext4 -O')
    ap.add_argument('--linux-journal', action='store_true', help='a journal as a Linux mount leaves it')
    ap.add_argument('--tune', default=None, help='for tune2fs -O, after mkfs')
    ap.add_argument('--new-uuid', action='store_true', help='change the UUID after mkfs (with metadata_csum_seed)')
    ap.add_argument('--clean-ops', type=int, default=0, help='instead of a kill, run this many operations and reboot cleanly; samples crash points during the unmount')
    ap.add_argument('--scratch', default=None)
    ap.add_argument('--seed', type=int, default=None)
    ap.add_argument('--esp', type=Path, help='reuse a retained ESP directory instead of building')
    args = ap.parse_args()
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    seed = args.seed if args.seed is not None else random.randrange(1 << 32)
    print('seed', seed, flush=True)
    esp = args.esp.resolve() if args.esp else build_esp(out, args.mmap, args.root, args.clean_ops)
    if args.esp:
        want = f"check crash-workload 0 {'/w' if args.root else '/disk/w'} {'mmap' if args.mmap else ''} {f'ops={args.clean_ops}' if args.clean_ops else ''}"
        if want.split() not in [line.split() for line in (esp / 'modules/init.conf').read_text().splitlines()]:
            ap.error('--esp workload arguments do not match --root/--mmap/--clean-ops')
    t0 = time.time()
    stop = threading.Event()
    workers = [Worker(i, args, esp, firmware(), out, seed + i, stop) for i in range(args.workers)]
    threads = [threading.Thread(target=w.run, daemon=True) for w in workers]
    for t in threads:
        t.start()
    while any(t.is_alive() for t in threads):
        time.sleep(5)
        done = sum(w.iterations for w in workers)
        print(f'{time.time() - t0:.0f} s: {done} kills, {sum(w.samples for w in workers)} samples, {sum(len(w.failures) for w in workers)} failures', flush=True)
    total = {'seed': seed, 'kills': sum(w.iterations for w in workers), 'samples': sum(w.samples for w in workers), 'failures': sum(len(w.failures) for w in workers), 'seconds': time.time() - t0,
             'sample oracle': 'complete nondecreasing guest-prefix consistency; actual acknowledgement timing is not established',
             'modes': {m: sum(w.kills.get(m, 0) for w in workers) for m in ['none', 'all', 'random', 'prefix']}, 'transactions to replay': REPLAYS}
    (out / 'result.json').write_text(json.dumps(total, indent=1))
    print(json.dumps(total))
    for w in workers:
        for f in w.failures:
            print(f)
    sys.exit(1 if total['failures'] or total['kills'] != args.iterations * args.workers else 0)


if __name__ == '__main__':
    main()
