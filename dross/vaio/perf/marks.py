"""The kernel's trace marks (dross/abi/src/trace.rs) and what a run's scenarios make of them (vaio/perf/README.md).

A record is 32 bytes, little-endian: number, stage, process, id, arg, arg2 (u32 each) and the kernel's clock in ns
(u64). `chains` follows each scripted input from the injector to the display along the ids the marks share:

    INJECTED -> INPUT (the injector's next, as the seat's writer) -> SEAT (the window server's read; same kind and key)
    -> DELIVERED / APP_INPUT (the seat number is the packet's serial) -> APP_PRESENT (that process's next present)
    -> PRESENT (the client's serial) -> COMPOSE, COMPOSED, COPIED (the frame) -> SCANOUT (radeond's answer, with the
    line it was scanning) -> glass

Glass is when the scan reaches the frame's last damaged row: from SCANOUT's line and the MODE's timing where the
display driver reads a line (the machine); the copy's end where it reads none (QEMU's RV100 always reads 0). An
input that no client takes (the pointer, the launcher's hot key) goes from SEAT to the first frame composed after it.
Percentiles are the typing-latency branch's: sorted[ceil(n * p / 100) - 1]."""
import json
import math
import struct
from collections import defaultdict
from pathlib import Path

RECORD = struct.Struct('<6IQ')
STAGES = {1: 'INPUT', 2: 'INJECTED', 3: 'SEAT', 4: 'DELIVERED', 5: 'APP_INPUT', 6: 'APP_PRESENT', 7: 'PRESENT',
          8: 'COMPOSE', 9: 'COMPOSED', 10: 'COPIED', 11: 'SCANOUT', 12: 'MODE', 13: 'LINE', 14: 'CURSOR',
          20: 'SCENARIO'}
NUMBER = {name: number for number, name in STAGES.items()}
KIND_KEY, KIND_MOTION, KIND_BUTTON, KIND_WHEEL, KIND_POINTER, KIND_OTHER = 1, 2, 3, 4, 5, 15
RELEASE = 1 << 15
# The injector's step kinds (desktop/native/src/bin/oscar-seat-inject.rs).
STEP_KEY, STEP_POINTER, STEP_MOTION, STEP_WHEEL, STEP_MARK, STEP_END = 1, 2, 3, 4, 5, 6
# The seat kind each injected step makes.
STEP_SEAT_KIND = {STEP_KEY: KIND_KEY, STEP_POINTER: KIND_POINTER, STEP_MOTION: KIND_POINTER, STEP_WHEEL: KIND_WHEEL}
# What the analysis calls each stage of a chain, in order.
STAGE_NAMES = ['driver_to_seat', 'seat_to_app', 'app', 'app_to_server', 'server_wait', 'compose', 'copy', 'to_glass']
# A burst of frames has settled after this long without one.
QUIET_NS = 250_000_000
# An app has finished starting once its window goes this long without a present.
LAUNCH_QUIET_NS = 400_000_000


class Mark:
    __slots__ = ('number', 'stage', 'process', 'id', 'arg', 'arg2', 'time')

    def __init__(self, number, stage, process, id, arg, arg2, time):
        self.number, self.stage, self.process, self.id, self.arg, self.arg2, self.time = (
            number, stage, process, id, arg, arg2, time)

    def __repr__(self):
        return (f'{self.number} {STAGES.get(self.stage, self.stage)} pid {self.process} id {self.id} '
                f'arg {self.arg:#x} arg2 {self.arg2:#x} {self.time / 1e9:.6f}')


def decode(data):
    """The marks in a stretch of /dev/trace, in order, once each (a reread overlaps)."""
    seen, out = set(), []
    for at in range(0, len(data) - len(data) % RECORD.size, RECORD.size):
        mark = Mark(*RECORD.unpack_from(data, at))
        if mark.number not in seen:
            seen.add(mark.number)
            out.append(mark)
    out.sort(key=lambda m: m.number)
    return out


def gaps(marks, since=None):
    """Records lost between `since` (the first number asked for) and the marks, and inside them."""
    lost = 0
    previous = since - 1 if since is not None else None
    for mark in marks:
        if previous is not None and mark.number > previous + 1:
            lost += mark.number - previous - 1
        previous = mark.number
    return lost


def percentile(values, p):
    values = sorted(values)
    return values[max(0, math.ceil(len(values) * p / 100) - 1)]


def stats(values, scale=1e-6):
    """p50, p95 and max (and n) of values in ns, in ms."""
    values = [v for v in values if v is not None]
    if not values:
        return {'n': 0}
    return {'n': len(values), 'p50': round(percentile(values, 50) * scale, 3),
            'p95': round(percentile(values, 95) * scale, 3), 'max': round(max(values) * scale, 3)}


def seat_kind(code):
    return code >> 16


class Trace:
    """A run's marks, indexed for following inputs."""

    def __init__(self, marks):
        self.marks = marks
        self.by_stage = defaultdict(list)
        for m in marks:
            self.by_stage[m.stage].append(m)
        # Frames by (window server, frame): COMPOSE, COMPOSED, COPIED.
        self.frames = {}
        for stage, key in ((NUMBER['COMPOSE'], 'compose'), (NUMBER['COMPOSED'], 'composed'),
                           (NUMBER['COPIED'], 'copied')):
            for m in self.by_stage[stage]:
                frame = self.frames.setdefault((m.process, m.id), {'server': m.process, 'frame': m.id})
                frame[key] = m.time
                if stage == NUMBER['COMPOSED']:
                    frame['composed_pixels'] = m.arg
                if stage == NUMBER['COPIED']:
                    frame['pixels'], frame['rows'] = m.arg, (m.arg2 >> 16, m.arg2 & 0xffff)
        self.copied = sorted((f for f in self.frames.values() if 'copied' in f and 'compose' in f),
                             key=lambda f: f['copied'])
        self.composes = sorted((f for f in self.frames.values() if 'compose' in f), key=lambda f: f['compose'])
        self.scanouts = self.by_stage[NUMBER['SCANOUT']]
        modes = self.by_stage[NUMBER['MODE']]
        self.mode = None
        if modes:
            m = modes[-1]
            self.mode = {'clock_khz': m.id, 'width': m.arg >> 16, 'height': m.arg & 0xffff,
                         'h_total': m.arg2 >> 16, 'v_total': m.arg2 & 0xffff}
            self.mode['refresh_hz'] = round(m.id * 1000 / (self.mode['h_total'] * self.mode['v_total']), 3)
        # A display driver that reads its line: any SCANOUT with a line other than 0.
        self.lines = any(m.arg for m in self.scanouts)
        for frame in self.copied:
            scan = self.after(self.scanouts, frame['copied'])
            if scan is not None and scan.time - frame['copied'] < 50_000_000:
                frame['scanout'] = scan.time
                frame['glass'] = self.glass(frame, scan)
            else:
                frame['glass'] = frame['copied']

    def period_ns(self):
        return 1e9 / self.mode['refresh_hz'] if self.mode else 1e9 / 60

    def glass(self, frame, scan):
        """When the scan reaches the frame's last damaged row, from the line the driver read as it answered."""
        if not self.lines or not self.mode:
            return frame['copied']
        line_ns = self.mode['h_total'] * 1e6 / self.mode['clock_khz']
        v_total = self.mode['v_total']
        last = frame['rows'][1]
        return scan.time + ((last - scan.arg) % v_total) * line_ns

    @staticmethod
    def after(marks, time, test=None):
        """The first mark at or after `time` (marks in time order) that passes `test`."""
        lo, hi = 0, len(marks)
        while lo < hi:
            mid = (lo + hi) // 2
            if marks[mid].time < time:
                lo = mid + 1
            else:
                hi = mid
        for m in marks[lo:]:
            if test is None or test(m):
                return m
        return None

    def frame_after(self, time):
        """The first frame composed at or after `time` that was copied."""
        for frame in self.composes:
            if frame['compose'] >= time and 'copied' in frame:
                return frame
        return None

    def settled(self, time, until):
        """The last frame of the burst that starts at `time`: frames copied after it until one comes QUIET_NS after
        the last, or `until`."""
        last = None
        for frame in self.copied:
            if frame['copied'] < time:
                continue
            if frame['copied'] > until or (last and frame['compose'] - last['copied'] > QUIET_NS):
                break
            last = frame
        return last

    def window(self, start, end):
        return [m for m in self.marks if start <= m.time <= end]


def chains(trace, start, end):
    """Each injected input between start and end followed to the display: a dict per input.

    Keys and wheel turns go the way a client answers them: SEAT's number is the serial of what the client takes
    (APP_INPUT), whose next present (APP_PRESENT, PRESENT by its serial) names the frame. The pointer, which the window
    server draws itself, and keys no client takes (the launcher's) go to the first frame composed after the seat read
    and before the next one. Where the display driver has a hardware cursor (CURSOR marks), a pointer also goes to the
    driver setting the cursor at its place: no frame carries a pointer that only moves. A release, which nothing shows,
    stops at the client."""
    injected = [m for m in trace.by_stage[NUMBER['INJECTED']] if start <= m.time <= end]
    inputs = trace.by_stage[NUMBER['INPUT']]
    seats = trace.by_stage[NUMBER['SEAT']]
    app_inputs = defaultdict(list)
    for m in trace.by_stage[NUMBER['APP_INPUT']]:
        app_inputs[m.id].append(m)
    app_presents = defaultdict(list)
    for m in trace.by_stage[NUMBER['APP_PRESENT']]:
        app_presents[m.process].append(m)
    presents = trace.by_stage[NUMBER['PRESENT']]
    cursors = trace.by_stage[NUMBER['CURSOR']]
    used_seats = set()
    out = []
    for inj in injected:
        step_kind = (inj.arg >> 16) & 0xff
        flags = (inj.arg >> 8) & 0xff
        usage = inj.arg & 0xff
        kind = STEP_SEAT_KIND.get(step_kind)
        if kind is None:
            continue
        c = {'step': inj.id, 'kind': {KIND_KEY: 'key', KIND_POINTER: 'pointer', KIND_WHEEL: 'wheel'}[kind],
             'injected': inj.time}
        if kind == KIND_KEY:
            c['release'] = not flags & 1
            c['usage'] = usage
            if 0xe0 <= usage <= 0xe7:
                c['kind'] = 'modifier'
        # The seat writer's mark: the injector's own next INPUT.
        mark = trace.after(inputs, inj.time, lambda m: m.process == inj.process)
        if mark is None or mark.time - inj.time > 50_000_000:
            out.append(c)
            continue
        c['input'] = mark.time
        code = mark.arg

        def same(m):
            if m.number in used_seats or seat_kind(m.arg) != kind:
                return False
            if kind == KIND_KEY:
                return m.arg == code
            if step_kind == STEP_POINTER:
                return m.arg == code and m.arg2 == inj.arg2
            return True
        # From the injection on: the window server can read the seat before the writer's own mark, on one CPU.
        seat = trace.after(seats, inj.time, same)
        if seat is None or seat.time - mark.time > 2_000_000_000:
            out.append(c)
            continue
        used_seats.add(seat.number)
        c['seat'] = seat.time
        c['seat_number'] = seat.id
        if kind == KIND_POINTER and cursors:
            # windowd's seat thread moves the cursor before its main loop reads the input (SEAT): from the writer's mark.
            moved = trace.after(cursors, c['input'], lambda m: m.id == seat.arg2)
            if moved is not None and moved.time - c['input'] < 1_000_000_000:
                c['cursor'] = moved.time
        taken = [m for m in app_inputs.get(seat.id, []) if m.time >= seat.time - 1_000_000]
        if taken:
            c['app_input'] = taken[0].time
            c['app'] = taken[0].process
        frame = None
        if kind == KIND_POINTER or not taken:
            following = trace.after(seats, seat.time + 1, lambda m: m.process == seat.process)
            frame = trace.frame_after(seat.time)
            if frame is not None and following is not None and frame['compose'] > following.time:
                frame = None
            c['by'] = 'next frame'
        elif not c.get('release'):
            app = taken[0]
            present = trace.after(app_presents[app.process], app.time)
            if present is not None and present.time - app.time < 2_000_000_000:
                c['app_present'] = present.time
                server = trace.after(presents, present.time, lambda m: m.arg2 == present.id)
                if server is not None and server.time - present.time < 1_000_000_000:
                    c['present'] = server.time
                    frame = trace.frames.get((server.process, server.id))
        if frame is not None and 'copied' in frame:
            c.update(frame=frame['frame'], compose=frame['compose'], composed=frame.get('composed'),
                     copied=frame['copied'], glass=frame['glass'], pixels=frame['pixels'])
        out.append(c)
    return out


def stage_times(c):
    """A chain's stages in ns (None where the chain doesn't have both ends)."""
    def d(a, b):
        return c[b] - c[a] if a in c and b in c else None
    stages = {'driver_to_seat': d('input', 'seat'), 'seat_to_app': d('seat', 'app_input'), 'app': d('app_input', 'app_present'),
              'app_to_server': d('app_present', 'present'), 'server_wait': d('present', 'compose'),
              'seat_to_compose': d('seat', 'compose') if c.get('by') == 'next frame' else None,
              'compose': d('compose', 'composed'), 'copy': d('composed', 'copied'), 'to_glass': d('copied', 'glass'),
              'input_to_copied': d('input', 'copied'), 'input_to_glass': d('input', 'glass'),
              'input_to_cursor': d('input', 'cursor')}
    return stages


def frame_stats(trace, start, end, active=None):
    """The frames copied between start and end: how many and how far apart; and, for a scenario whose input keeps the
    display changing (`active`, the stretch it does), how many refreshes went by without a new frame (a gap of n
    periods misses n - 1)."""
    frames = [f for f in trace.copied if start <= f['copied'] <= end]
    period = trace.period_ns()
    intervals = [b['copied'] - a['copied'] for a, b in zip(frames, frames[1:])]
    missed = None
    if active:
        busy = [f['copied'] for f in frames if active[0] <= f['copied'] <= active[1]]
        missed = sum(max(0, round((b - a) / period) - 1) for a, b in zip(busy, busy[1:]))
    return {'frames': len(frames), 'interval': stats(intervals), 'missed': missed,
            'compose': stats([f['composed'] - f['compose'] for f in frames if f.get('composed')]),
            'copy': stats([f['copied'] - f['composed'] for f in frames if f.get('composed')]),
            'pixels': stats([f['pixels'] for f in frames], scale=1),
            'refresh_hz': round(1e9 / period, 3)}


def cpu_busy(before, after):
    """The share of CPU time not idle between two /proc/stat readings (`cpu` line)."""
    if not before or not after:
        return None
    b, a = before['cpu'], after['cpu']
    total = sum(a) - sum(b)
    idle = (a[3] + a[4]) - (b[3] + b[4])
    return round(100 * (total - idle) / total, 1) if total > 0 else None


def parse_proc(text):
    """A sample of /proc/stat's cpu line, /proc/meminfo and each process's /proc/PID/stat (its CPU time in 10 ms
    ticks: user and system), as `cat /proc/stat /proc/meminfo /proc/[0-9]*/stat` prints them."""
    out = {'cpu': None, 'memory_kb': {}, 'processes': {}}
    for line in text.splitlines():
        words = line.split()
        if ') ' in line and words and words[0].isdigit():
            pid, rest = line.split(' (', 1)
            name, fields = rest.rsplit(') ', 1)
            fields = fields.split()
            if len(fields) > 12 and fields[11].isdigit() and fields[12].isdigit():
                out['processes'][pid] = {'name': name, 'ticks': int(fields[11]) + int(fields[12])}
                if len(fields) > 21 and all(field.isdigit() for field in fields[19:22]):
                    out['processes'][pid].update(start_ticks=int(fields[19]), virtual_bytes=int(fields[20]),
                                                 mapped_kb=int(fields[21]) * 4)
        elif words and words[0] == 'cpu':
            out['cpu'] = [int(w) for w in words[1:]]
        elif len(words) >= 2 and words[0].endswith(':') and words[1].isdigit():
            out['memory_kb'][words[0][:-1]] = int(words[1])
    return out


def cpu_by_process(before, after, top=10):
    """Each process's CPU time between two samples (ms, and as a share of all CPUs' time between them, which /proc/stat's
    cpu line counts), most first; a process that started meanwhile counts from 0. /proc's ticks are 10 ms, so a share
    under 0.1% over 30 s is noise."""
    if not before or not after or 'processes' not in after or not before.get('cpu') or not after.get('cpu'):
        return None
    wall_ms = (sum(after['cpu']) - sum(before['cpu'])) * 10
    rows = []
    for pid, p in after['processes'].items():
        was = before.get('processes', {}).get(pid)
        same = was and (was['name'], was.get('start_ticks')) == (p['name'], p.get('start_ticks'))
        used = p['ticks'] - (was['ticks'] if same else 0)
        if used > 0:
            rows.append({'pid': int(pid), 'name': p['name'], 'ms': used * 10,
                         'percent': round(used * 10 / wall_ms * 100, 2) if wall_ms > 0 else None})
    rows.sort(key=lambda r: -r['ms'])
    busy_ms = ((after['cpu'][0] - before['cpu'][0]) + (after['cpu'][2] - before['cpu'][2])) * 10
    rest = busy_ms - sum(r['ms'] for r in rows)
    out = rows[:top]
    if rest > 0:
        # Busy time no process was charged with: the kernel's own (interrupts, switches) plus each process's tick
        # rounding, up to 10 ms each.
        out.append({'pid': None, 'name': 'no process', 'ms': rest,
                    'percent': round(rest / wall_ms * 100, 2) if wall_ms > 0 else None})
    return out


def memory(sample):
    m = sample.get('memory_kb', {}) if sample else {}
    return {k: m.get(k) for k in ('MemFree', 'MemAvailable', 'MemTotal') if k in m}


def scenario_marks(trace, first=0):
    """The scenarios' start and end marks: {scenario: {'start': t, 'end': t}}, from the injector's MARK and END steps
    and the runner's writes to /dev/trace (SCENARIO, id the scenario's number, arg2 1 at its start and 2 at its end),
    among records from number `first` on (an earlier run in the same session has the same numbers)."""
    out = defaultdict(dict)
    for m in trace.by_stage[NUMBER['SCENARIO']]:
        phase = {1: 'start', 2: 'end'}.get(m.arg2)
        if phase and m.number >= first:
            out[m.id].setdefault(phase, m.time)
    return out


def first_record(trace, meta):
    """Where this run's records start: run.json says, or (a run from before it did) the latest start of its first
    scenario."""
    if meta.get('first_record') is not None:
        return meta['first_record']
    number = meta['scenarios'][0]['number'] if meta.get('scenarios') else 1
    starts = [m.number for m in trace.by_stage[NUMBER['SCENARIO']] if m.id == number and m.arg2 == 1]
    return starts[-1] if starts else 0


def analyze(run):
    """A run directory's summary (summary.json's): per scenario, per-stage p50/p95/max, frames and missed frames,
    launches, CPU busy and memory before, during and after."""
    run = Path(run)
    meta = json.loads((run/'run.json').read_text())
    trace = Trace(decode((run/'trace.bin').read_bytes()))
    first = first_record(trace, meta)
    marks = scenario_marks(trace, first)
    summary = {'source': meta.get('source'), 'target': meta.get('target'), 'label': meta.get('label'),
               'mode': trace.mode, 'scan_line_read': trace.lines,
               'glass': ('the scan reaching the last damaged row (SCANOUT line and MODE)' if trace.lines else
                         'the copy into video memory ending (the display driver reads no scan line here)'),
               'records': len(trace.marks), 'records_lost': meta.get('records_lost', 0), 'scenarios': {}}
    for scenario in meta['scenarios']:
        number, name = scenario['number'], scenario['name']
        span = marks.get(number, {})
        start, end = span.get('start'), span.get('end')
        result = {'complete': start is not None and end is not None}
        if start is None:
            summary['scenarios'][name] = result
            continue
        end = end if end is not None else trace.marks[-1].time
        samples = scenario.get('samples', {})
        result['cpu_busy_percent'] = cpu_busy(samples.get('before'), samples.get('after'))
        result['memory_kb'] = {when: memory(samples.get(when)) for when in ('before', 'during', 'after')}
        result['seconds'] = round((end - start) / 1e9, 3)
        result['cpu_by_process'] = cpu_by_process(samples.get('before'), samples.get('after'))
        all_chains = chains(trace, start, end)
        groups = defaultdict(list)
        for c in all_chains:
            key = c['kind'] + (' release' if c.get('release') else ' press' if c['kind'] == 'key' else '')
            groups[key].append(c)
        result['inputs'] = {}
        for key, cs in sorted(groups.items()):
            times = [stage_times(c) for c in cs]
            result['inputs'][key] = {
                'injected': len(cs), 'reached_seat': sum('seat' in c for c in cs),
                'reached_glass': sum('glass' in c for c in cs),
                'stages_ms': {name: stats([t[name] for t in times]) for name in
                              ['driver_to_seat', 'seat_to_app', 'app', 'app_to_server', 'server_wait', 'seat_to_compose',
                               'compose', 'copy', 'to_glass', 'input_to_copied', 'input_to_glass', 'input_to_cursor']}}
            if key == 'pointer':
                # Moves the window server read but drew no frame for before the next: a later frame shows them.
                result['inputs'][key]['superseded'] = sum('seat' in c and 'glass' not in c and 'cursor' not in c
                                                          for c in cs)
            if scenario.get('bursts') and key in ('key press', 'modifier'):
                # A key that opens or closes a window answers with a burst of frames (settled_ms), and the window it
                # closes presents next when it opens again: a present is no answer to one key here.
                for stage in ('app', 'app_to_server', 'server_wait', 'compose', 'copy', 'to_glass', 'input_to_copied',
                              'input_to_glass', 'seat_to_compose'):
                    result['inputs'][key]['stages_ms'][stage] = {'n': 0}
                result['inputs'][key]['reached_glass'] = None
        active = None
        moving = [c for c in all_chains if c['kind'] in ('pointer', 'wheel') and 'seat' in c]
        if scenario.get('continuous') == 'inputs' and moving:
            active = (moving[0]['seat'], moving[-1]['seat'])
        elif scenario.get('continuous') == 'burst':
            # From the last key (Enter) to the last frame of what it set off.
            last = [c for c in all_chains if c['kind'] == 'key' and not c.get('release') and 'seat' in c]
            settled = last and trace.settled(last[-1]['seat'], end)
            if settled:
                active = (last[-1]['seat'], settled['copied'])
                result['burst_ms'] = round((settled['glass'] - last[-1]['input']) / 1e6, 1)
        result['frames'] = frame_stats(trace, start, end + QUIET_NS, active)
        # Steps that answer with a burst of frames (the launcher): from the input to the burst's last frame.
        bursts = []
        for c in all_chains:
            if c['kind'] == 'key' and not c.get('release') and 'seat' in c and scenario.get('bursts'):
                last = trace.settled(c['seat'], c['seat'] + 5_000_000_000)
                if last:
                    bursts.append(last['glass'] - c['input'])
        if bursts:
            result['settled_ms'] = stats(bursts)
        result['lines_shut'] = lines_shut(trace, start, end)
        names = {**(samples.get('before') or {}).get('processes', {}), **(samples.get('after') or {}).get('processes', {})}
        for line in result['lines_shut'].values():
            line['answered_by'] = [f'{names[str(p)]["name"]} ({p})' if str(p) in names else str(p)
                                   for p in line['answered_by']]
        launches = scenario.get('launches')
        if launches:
            result['launches'] = [launch_result(trace, l, first) for l in launches]
        summary['scenarios'][name] = result
    return summary


def lines_shut(trace, start, end):
    """The interrupt lines the kernel marked shut 4 ms or more (LINE) between start and end: per line, how many times,
    the longest, and which processes answered (their ids)."""
    out = {}
    for m in trace.by_stage[NUMBER['LINE']]:
        if start <= m.time <= end:
            line = out.setdefault(str(m.id), {'count': 0, 'longest_ms': 0.0, 'answered_by': []})
            line['count'] += 1
            line['longest_ms'] = max(line['longest_ms'], round(m.arg / 1000, 2))
            if m.process not in line['answered_by']:
                line['answered_by'].append(m.process)
    return out


def launch_result(trace, launch, first=0):
    """An app's start: from the runner's mark (just before `open APP`) to the first frame with a present from a
    connection newer than any the window server had before it, and to the last frame of that connection's first
    burst."""
    mark = next((m for m in trace.by_stage[NUMBER['SCENARIO']]
                 if m.id == launch['mark'] and m.arg2 == 3 and m.number >= first), None)
    out = {'app': launch['app'], 'pass': launch['pass']}
    if mark is None:
        out['error'] = 'no mark'
        return out
    presents = trace.by_stage[NUMBER['PRESENT']]
    known = max((m.arg for m in presents if m.time < mark.time), default=0)
    known = max([known] + [m.arg for m in trace.by_stage[NUMBER['DELIVERED']] if m.time < mark.time])
    limit = mark.time + launch.get('limit_s', 60) * 1e9
    first = next((m for m in presents if m.time > mark.time and m.arg > known and m.time < limit), None)
    if first is None:
        out['error'] = 'no new window presented'
        return out
    frame = trace.frames.get((first.process, first.id))
    if not frame or 'copied' not in frame:
        out['error'] = 'its frame was not copied'
        return out
    out['first_frame_ms'] = round((frame['glass'] - mark.time) / 1e6, 1)
    connection = first.arg
    mine = [m for m in presents if m.arg == connection and m.time >= first.time and m.time < limit]
    last = mine[0]
    for m in mine[1:]:
        # A caret's blink (every half second or so) isn't the start still going.
        if m.time - last.time > LAUNCH_QUIET_NS:
            break
        last = m
    frame = trace.frames.get((last.process, last.id))
    if frame and 'copied' in frame:
        out['settled_ms'] = round((frame['glass'] - mark.time) / 1e6, 1)
    out['presents'] = len(mine)
    return out


# ---- the report -----------------------------------------------------------------------------------------------

# Draft budgets (README.md, "Budgets"): metric path -> (limit, why).
BUDGETS = [
    ('typing', 'inputs', 'key press', 'input_to_glass', 'p95', 50,
     'a key shows within 50 ms at the 95th percentile: past about 50 ms typists notice the lag'),
    ('drag', 'inputs', 'pointer', 'input_to_glass', 'p95', 33,
     'a dragged window keeps within two refreshes of the pointer (33 ms at 60 Hz)'),
    ('pointer', 'inputs', 'pointer', 'input_to_glass', 'p95', 33, 'the pointer within two refreshes of the hand'),
    ('scroll', 'inputs', 'wheel', 'input_to_glass', 'p95', 50, 'a wheel notch scrolls within 50 ms, as a key types'),
    ('launcher', 'settled_ms', None, None, 'p95', 300, 'the launcher fully open or closed within 300 ms of the key'),
    ('idle', 'cpu', None, 'CPU busy %', None, 5,
     'an idle desktop costs the caret and the clock, not a steady load: 5% at LongRun\'s lowest 367 MHz is about 18 MHz, '
     'and every wake keeps the TM5800 out of its deep halt (the machine showed 13-14% after start-up)'),
]
# For every scenario: no line an input driver answers shut longer than one refresh. The disk's own line (answered by
# atad alone) stays shut as long as a command takes, which delays only the disk; the report lists it, unbudgeted.
LINE_BUDGET_MS = (16.7, 'an interrupt line held shut longer than a refresh holds the key or stick behind it at least as '
                        'long (on the VAIO the shared line 9 carries USB and ACPI); the disk\'s own line, answered by '
                        'atad alone, is left out')
DISK_DRIVERS = ('atad',)
LAUNCH_BUDGETS = {'warm': (500, 'a warm start of the Terminal within 0.5 s'),
                  'cold': (2000, 'a cold start within 2 s, which the user sees as a wait but not a hang')}


def budget_rows(summary):
    rows = []
    for scenario, section, group, metric, p, limit, why in BUDGETS:
        s = summary['scenarios'].get(scenario, {})
        value = None
        if section == 'inputs':
            stages = s.get('inputs', {}).get(group, {}).get('stages_ms', {})
            if scenario == 'pointer' and (stages.get('input_to_cursor') or {}).get(p) is not None:
                metric = 'input_to_cursor'   # a hardware cursor: the pointer moves without a frame
            value = stages.get(metric, {}).get(p)
        elif section == 'settled_ms':
            value = s.get('settled_ms', {}).get(p)
        elif section == 'cpu':
            value = s.get('cpu_busy_percent')
        name = f'{scenario}: {group + " " if group else ""}{metric or section}{" " + p if p else ""}'
        rows.append((name, value, limit, why))
    shut = [(l['longest_ms'], f'{scenario}: line {n}') for scenario, s in summary['scenarios'].items()
            for n, l in (s.get('lines_shut') or {}).items()
            if not all(a.split(' ')[0] in DISK_DRIVERS for a in l['answered_by'])]
    if summary['scenarios']:
        longest = max(shut, default=(0.0, 'any scenario: input lines'))
        rows.append((f'{longest[1]} longest shut (ms)', longest[0], LINE_BUDGET_MS[0], LINE_BUDGET_MS[1]))
    for launch in summary['scenarios'].get('apps', {}).get('launches', []):
        if launch['app'] == 'terminal' and launch['pass'] in LAUNCH_BUDGETS:
            limit, why = LAUNCH_BUDGETS[launch['pass']]
            rows.append((f'apps: terminal {launch["pass"]} first frame', launch.get('first_frame_ms'), limit, why))
    return rows


def markdown(summary):
    lines = [f'# vaio perf: {summary.get("label") or ""} {str(summary.get("source"))[:12]} on {summary.get("target")}', '']
    mode = summary.get('mode')
    if mode:
        lines.append(f'Display {mode["width"]}x{mode["height"]} at {mode["refresh_hz"]} Hz. Glass: {summary["glass"]}.')
    lines.append(f'{summary["records"]} trace records; {summary["records_lost"]} lost.')
    lines.append('')
    lines += ['## Budgets (draft)', '', '| metric | measured | budget | | why |', '|---|---:|---:|---|---|']
    for name, value, limit, why in budget_rows(summary):
        verdict = '' if value is None else ('ok' if value <= limit else 'over')
        lines.append(f'| {name} | {"" if value is None else value} | {limit} | {verdict} | {why} |')
    for name, s in summary['scenarios'].items():
        lines += ['', f'## {name}', '']
        if not s.get('complete'):
            lines.append('Incomplete: the scenario\'s start or end mark is missing.')
        mem = s.get('memory_kb', {})
        free = ' / '.join(str((mem.get(w) or {}).get('MemFree', '-')) for w in ('before', 'during', 'after'))
        lines.append(f'{s.get("seconds")} s; CPU busy {s.get("cpu_busy_percent")}%; free KiB before / during / after: {free}.')
        f = s.get('frames')
        if f:
            i = f['interval']
            lines.append(f'Frames: {f["frames"]}; interval p50/p95/max {i.get("p50")}/{i.get("p95")}/{i.get("max")} ms; '
                         + (f'missed refreshes while moving {f["missed"]}; ' if f.get('missed') is not None else '')
                         + f'compose p50/p95 {f["compose"].get("p50")}/{f["compose"].get("p95")} ms; '
                         f'copy p50/p95/max {f["copy"].get("p50")}/{f["copy"].get("p95")}/{f["copy"].get("max")} ms; '
                         f'pixels copied p50/max {f["pixels"].get("p50")}/{f["pixels"].get("max")}.')
        if s.get('cpu_by_process'):
            lines.append('CPU by process (ms, and % of the time between the samples around the scenario; the samples '
                         'themselves count for dropbear and unixd): ' + ', '.join(r['name'] + (f' ({r["pid"]})' if r['pid'] is not None else '') + f' {r["ms"]} ms {r["percent"]}%'
                                               for r in s['cpu_by_process']) + '.')
        if s.get('lines_shut'):
            lines.append('Interrupt lines shut 4 ms or more: ' + '; '.join(
                f'line {n} {l["count"]} times, longest {l["longest_ms"]} ms (answered by {", ".join(l["answered_by"])})'
                for n, l in sorted(s['lines_shut'].items(), key=lambda kv: int(kv[0]))) + '.')
        elif 'lines_shut' in s:
            lines.append('No interrupt line shut 4 ms or more.')
        if s.get('burst_ms') is not None:
            lines.append(f'From the last key to the last frame it set off: {s["burst_ms"]} ms.')
        if s.get('settled_ms'):
            t = s['settled_ms']
            lines.append(f'Settled (last frame of the burst) p50/p95/max: {t["p50"]}/{t["p95"]}/{t["max"]} ms over {t["n"]}.')
        for group, g in s.get('inputs', {}).items():
            glass = (f', {g["reached_glass"]} reached glass' if g['reached_glass'] is not None else
                     ' (see settled for when the screen did)')
            superseded = (f', {g["superseded"]} drew no frame of their own (a later frame shows a move; a click in place draws none)' if 'superseded' in g else '')
            lines += ['', f'{group}: {g["injected"]} injected, {g["reached_seat"]} reached the seat{glass}{superseded}.', '',
                      '| stage | n | p50 ms | p95 ms | max ms |', '|---|---:|---:|---:|---:|']
            for stage, st in g['stages_ms'].items():
                if st.get('n'):
                    lines.append(f'| {stage} | {st["n"]} | {st["p50"]} | {st["p95"]} | {st["max"]} |')
        if s.get('launches'):
            lines += ['', '| app | pass | first frame ms | settled ms | presents | |', '|---|---|---:|---:|---:|---|']
            for l in s['launches']:
                lines.append(f'| {l["app"]} | {l["pass"]} | {l.get("first_frame_ms", "")} | {l.get("settled_ms", "")} | '
                             f'{l.get("presents", "")} | {l.get("error", "")} |')
    return '\n'.join(lines) + '\n'


def flatten(summary):
    """metric name -> value, for comparing two runs."""
    out = {}
    for name, s in summary['scenarios'].items():
        for group, g in s.get('inputs', {}).items():
            for stage, st in g['stages_ms'].items():
                for p in ('p50', 'p95', 'max'):
                    if p in st:
                        out[f'{name}: {group} {stage} {p}'] = st[p]
        f = s.get('frames') or {}
        for p in ('p50', 'p95', 'max'):
            if p in f.get('interval', {}):
                out[f'{name}: frame interval {p}'] = f['interval'][p]
            if p in f.get('copy', {}):
                out[f'{name}: frame copy {p}'] = f['copy'][p]
        if f.get('missed') is not None:
            out[f'{name}: missed refreshes'] = f['missed']
        if s.get('burst_ms') is not None:
            out[f'{name}: burst ms'] = s['burst_ms']
        if s.get('settled_ms'):
            for p in ('p50', 'p95', 'max'):
                out[f'{name}: settled {p}'] = s['settled_ms'][p]
        if s.get('cpu_busy_percent') is not None:
            out[f'{name}: CPU busy %'] = s['cpu_busy_percent']
        for r in s.get('cpu_by_process') or []:
            out[f'{name}: CPU ms {r["name"]}'] = r['ms']
        for n, l in (s.get('lines_shut') or {}).items():
            out[f'{name}: line {n} longest shut ms'] = l['longest_ms']
        after = (s.get('memory_kb', {}).get('after') or {}).get('MemFree')
        if after is not None:
            out[f'{name}: free KiB after'] = after
        for l in s.get('launches', []):
            for k in ('first_frame_ms', 'settled_ms'):
                if k in l:
                    out[f'{name}: {l["app"]} {l["pass"]} {k.removesuffix("_ms").replace("_", " ")}'] = l[k]
    return out


def compare(base, head):
    """Each metric both runs have: base, head, the change and the ratio."""
    a, b = flatten(base), flatten(head)
    rows = []
    for key in a:
        if key in b:
            delta = b[key] - a[key]
            ratio = (b[key] / a[key]) if a[key] else None
            rows.append({'metric': key, 'base': a[key], 'head': b[key], 'change': round(delta, 3),
                         'ratio': None if ratio is None else round(ratio, 3)})
    return {'base': {'source': base.get('source'), 'label': base.get('label')},
            'head': {'source': head.get('source'), 'label': head.get('label')}, 'metrics': rows}


def compare_markdown(result, only_p95=True):
    base, head = result['base'], result['head']
    lines = [f'# vaio perf: {head.get("label") or str(head["source"])[:12]} against {base.get("label") or str(base["source"])[:12]}',
             '', f'Base {base["source"]}, head {head["source"]}. Lower is better except free KiB.', '',
             '| metric | base | head | change | ratio |', '|---|---:|---:|---:|---:|']
    for r in result['metrics']:
        if only_p95 and (r['metric'].endswith(' p50') or r['metric'].endswith(' max')):
            continue
        lines.append(f'| {r["metric"]} | {r["base"]} | {r["head"]} | {r["change"]:+} | {r["ratio"] if r["ratio"] is not None else ""} |')
    lines.append('')
    lines.append('p50 and max are in compare.json.')
    return '\n'.join(lines) + '\n'
