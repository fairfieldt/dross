"""CPU-only read-plan proposal. No native mapping, hardware or DMA capability."""
from dataclasses import dataclass, field

PROFILE = 'j413-pcie-cold-link-v5'
WINDOWS = (
    ('port', 0x681000000, True), ('phy', 0x680084000, True),
    ('root', 0x690000000, True), ('wifi', 0x690100000, True),
    ('bluetooth', 0x690101000, False), ('bar0', 0x6c1000000, False),
    ('dart0', 0x681008000, False), ('dart1', 0x681009000, False),
)


class Rejected(Exception):
    pass


@dataclass(frozen=True)
class Guard:
    # Native integration must obtain these through the existing private
    # ConfigAccess/placement audit and PMGR ReadState; a host model is no proof.
    pmgr_raw: int
    pmgr_measured_ns: int
    pmgr_uncertain: bool
    port: tuple
    group: tuple


@dataclass
class Snapshot:
    values: list = field(default_factory=list)
    complete: bool = False
    error: str | None = None
    custody: str = 'retained'
    # There is deliberately no DMA/stop/reclaim authority in this receipt.


def geometry(params):
    p1, p2, p3, p4 = params
    if any(value == 0xffffffff for value in params):
        raise Rejected('all-ones DART parameters')
    decoded = {'page_shift': (p1 >> 24) & 15, 'version': p3 & 0xffff,
               'pa_width': (p3 >> 24) & 63, 'va_width': (p3 >> 16) & 63,
               'sids': p4 & 0x1ff, 'clients': (p4 >> 16) & 0x1ff,
               'ports': max((p2 >> 16) & 7, (p2 >> 20) & 7)}
    if decoded['page_shift'] != 14 or not 1 <= decoded['sids'] <= 256:
        raise Rejected('unsupported page/SID geometry')
    if not decoded['pa_width'] or not decoded['va_width']:
        raise Rejected('unsupported address widths')
    # Source changes the error bank at2.2. The proposed two pages do not grant
    # that bank; stop with the four raw parameters, rather than reading it.
    if decoded['version'] >= 0x0202:
        raise Rejected('version requires a separately reviewed error-bank grant')
    return decoded


def read_plan(decoded):
    # These are read addresses, never a sequence to reset/reprogram a DART.
    plan = [('dart', offset) for offset in (0x200, 0x208, 0x80, 0x170, 0x174, 0x104, 0x100)]
    plan += [('dart', 0xc00 + word * 4) for word in range((decoded['sids'] + 31) // 32)]
    plan += [('dart', 0x1000 + sid * 4) for sid in range(decoded['sids'])]
    plan += [('dart', 0x1400 + sid * 4) for sid in range(decoded['sids'])]
    if 1 <= decoded['ports'] <= 4:
        plan += [('dart', 0x230 + port * 4) for port in range(decoded['ports'])]
    # Native PCIe counters are retained raw. The pinned idle predicate names a
    # tunnel stop path; this proposal does not promote it to native stop proof.
    plan += [('port', offset) for offset in (0x100, 0x104, 0x124, 0x128, 0x168)]
    plan += [('port', 0x828 + index * 4) for index in range(64)]
    plan += [('port', offset) for offset in (0x284, 0x288, 0x28c, 0x290, 0x980, 0x984)]
    return plan


class Observer:
    """One CPU-model collection, kept isolated until native source qualification.

    The eventual adapter must share Engine's original ClockGuard/deadline and
    private group proof. This model's caller-supplied baseline is not a native
    capability and must never become a public driver admission API.
    """
    def __init__(self, profile, version, windows, started_ns, last_ns, deadline, baseline):
        if profile != PROFILE or version != 5 or tuple(windows) != WINDOWS:
            raise Rejected('exact profile/ordered capability set required')
        if not 0 < started_ns <= last_ns < deadline or deadline - started_ns > 2_000_000_000:
            raise Rejected('original bounded monotonic interval required')
        self.last = last_ns
        self.deadline = deadline
        self.baseline = baseline
        self.used = False
        self.failed = False

    def clock(self, now):
        if self.failed or not self.last <= now < self.deadline:
            self.failed = True
            raise Rejected('sticky clock/deadline failure')
        self.last = now

    def guard(self, hardware):
        self.clock(hardware.now())
        lower = self.last
        observed = hardware.guard(self.deadline)
        self.clock(hardware.now())
        # Same force-on raw mask as PMGR's recheck. No EnsureOn/Off call.
        blocked = (1 << 31) | (1 << 28) | (1 << 11) | (1 << 10)
        if (observed.pmgr_uncertain or observed.pmgr_raw & (blocked | 255) != 255
                or not lower <= observed.pmgr_measured_ns <= self.last):
            raise Rejected('PMGR is not freshly observed active')
        if len(observed.port) != 4 or any(value == 0xffffffff for value in observed.port):
            raise Rejected('port guard unavailable')
        appclk, status, reset, link = observed.port
        if appclk & 1 != 1 or status & 1 != 1 or reset & 1 != 1 or link & 5 != 1:
            raise Rejected('clock/reset/link guard failed')
        group = observed.group
        if (group != self.baseline or len(group) != 113
                or [group[i] for i in (0, 16, 32)] != [0x100c106b, 0x443314e4, 0x5f7114e4]
                or [group[i] & 0xffff for i in (1, 17, 33)] != [2, 2, 0]
                or group[48] == 0xffffffff or group[48] & 1
                or any(route & 0x80000000 for route in group[49:])):
            raise Rejected('shared function state/routing changed')

    def read(self, hardware, snapshot, area, offset):
        if area not in ('dart', 'port') or offset & 3 or not 0 <= offset <= (0x1ffc if area == 'dart' else 0xffc):
            raise Rejected('read outside admitted two-page/port aperture')
        self.guard(hardware)
        self.clock(hardware.now())
        value = hardware.read32(area, offset)
        # Preserve a value even if the clock or post-load guard then fails.
        snapshot.values.append((area, offset, value))
        self.clock(hardware.now())
        self.guard(hardware)
        return value

    def collect(self, hardware):
        snapshot = Snapshot()
        if self.used:
            snapshot.error = 'one-shot observer already consumed'
            return snapshot
        self.used = True
        try:
            params = [self.read(hardware, snapshot, 'dart', offset) for offset in (0, 4, 8, 12)]
            decoded = geometry(params)
            for area, offset in read_plan(decoded):
                value = self.read(hardware, snapshot, area, offset)
                if area == 'dart' and offset == 0x80 and value & 0x80000000:
                    raise Rejected('inherited TLB command busy; no polling or flush')
                if area == 'dart' and offset == 0x100 and value & 0x80000000:
                    raise Rejected('DART fault retained without acknowledgement')
            final = [self.read(hardware, snapshot, 'dart', offset) for offset in (0, 4, 8, 12)]
            if final != params:
                raise Rejected('DART geometry changed during collection')
            self.guard(hardware)
            snapshot.complete = True
        except (Rejected, OSError) as error:
            self.failed = True
            snapshot.error = str(error)
        return snapshot

    def owner_lost(self):
        # The model has no controller stop, resource-release or frame-free API.
        # Native integration must keep the real group/backing in custody.
        self.used = True
        self.failed = True
        return 'retained; no stop/reclaim proof'
