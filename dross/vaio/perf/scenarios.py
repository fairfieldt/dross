"""The scenarios' scripts for the test injector (desktop/native/src/bin/oscar-seat-inject.rs): 32-byte records of
keys, pointer moves, clicks and wheel turns at set times, between a MARK step (the scenario's start) and an END step.

Places on the screen are vaio-vm's and the VAIO's 1280x600 desktop just after boot, with the Terminal where the
launcher first opens it (its title bar at y 52 from x 80 to 842, its text from y 100): README.md, "Scenarios"."""
import math
import struct

STEP = struct.Struct('<4sIBBBBiiII4x')
KEY, POINTER, MOTION, WHEEL, MARK, END = 1, 2, 3, 4, 5, 6
START_PHASE, END_PHASE = 1, 2
SHIFT, CTRL, SUPER = 0xe1, 0xe0, 0xe3
ENTER, ESCAPE, BACKSPACE, TAB, SPACE = 0x28, 0x29, 0x2a, 0x2b, 0x2c
# A US keyboard: character -> (HID usage, shifted).
KEYS = {**{chr(ord('a') + i): (4 + i, False) for i in range(26)},
        **{chr(ord('A') + i): (4 + i, True) for i in range(26)},
        **{str(i): (0x1e + i - 1, False) for i in range(1, 10)}, '0': (0x27, False),
        '\n': (ENTER, False), '\t': (TAB, False), ' ': (SPACE, False),
        '-': (0x2d, False), '=': (0x2e, False), '[': (0x2f, False), ']': (0x30, False), '\\': (0x31, False),
        ';': (0x33, False), "'": (0x34, False), '`': (0x35, False), ',': (0x36, False), '.': (0x37, False),
        '/': (0x38, False),
        '!': (0x1e, True), '@': (0x1f, True), '#': (0x20, True), '$': (0x21, True), '%': (0x22, True),
        '^': (0x23, True), '&': (0x24, True), '*': (0x25, True), '(': (0x26, True), ')': (0x27, True),
        '_': (0x2d, True), '+': (0x2e, True), '{': (0x2f, True), '}': (0x30, True), '|': (0x31, True),
        ':': (0x33, True), '"': (0x34, True), '~': (0x35, True), '<': (0x36, True), '>': (0x37, True),
        '?': (0x38, True)}
# The Terminal's text, where a click focuses it and the wheel scrolls it; its title bar, where a drag moves it.
TEXT = (460, 330)
TITLE = (500, 52)
CENTER = (640, 300)
PERIOD = 1 / 60


class Script:
    def __init__(self, number):
        self.number = number
        self.steps = []
        self.t = 0.0
        self.next_id = 1
        self.mark(START_PHASE)

    def add(self, kind, flags=0, usage=0, x=0, y=0, arg=0, at=None, id=None):
        at = self.t if at is None else at
        if id is None:
            id, self.next_id = self.next_id, self.next_id + 1
        self.steps.append((at, kind, flags, usage, int(x), int(y), id, arg))

    def wait(self, seconds):
        self.t += seconds

    def mark(self, phase):
        self.add(MARK if phase == START_PHASE else END, arg=phase, id=self.number)

    def key(self, usage, hold=0.04, gap=0.0):
        self.add(KEY, 1, usage)
        self.wait(hold)
        self.add(KEY, 0, usage)
        self.wait(gap)

    def chord(self, modifier, usage, hold=0.04):
        self.add(KEY, 1, modifier)
        self.wait(0.02)
        self.key(usage, hold)
        self.add(KEY, 0, modifier)

    def type(self, text, every=0.1, hold=0.04):
        """Each character `every` seconds, its key held `hold` (shift around it where it needs one)."""
        for c in text:
            usage, shifted = KEYS[c]
            start = self.t
            if shifted:
                self.add(KEY, 1, SHIFT)
                self.wait(0.01)
            self.key(usage, hold)
            if shifted:
                self.add(KEY, 0, SHIFT)
            self.t = max(self.t, start + every)

    def pointer(self, x, y, buttons=0):
        self.add(POINTER, buttons, 0, x, y)

    def click(self, x, y):
        self.pointer(x, y)
        self.wait(0.05)
        self.pointer(x, y, 1)
        self.wait(0.06)
        self.pointer(x, y, 0)

    def glide(self, a, b, seconds, buttons=0):
        """The pointer from a to b at 60 moves a second."""
        n = max(1, round(seconds / PERIOD))
        for i in range(1, n + 1):
            self.wait(PERIOD)
            self.pointer(a[0] + (b[0] - a[0]) * i / n, a[1] + (b[1] - a[1]) * i / n, buttons)

    def wheel(self, delta):
        self.add(WHEEL, 0, 0, delta)

    def finish(self, settle=1.0):
        self.wait(settle)
        self.mark(END_PHASE)
        return self

    def bytes(self):
        return b''.join(STEP.pack(b'SIJ1', round(at * 1e6), kind, flags, usage, 0, x, y, id, arg)
                        for at, kind, flags, usage, x, y, id, arg in sorted(self.steps, key=lambda s: s[0]))

    def seconds(self):
        return max(s[0] for s in self.steps)


TEXT_200 = ('# ' + 'The quick brown fox jumps over the lazy dog, 0123456789 times. ' * 4)[:200]


def typing(number, slow=1.0):
    """200 characters typed into the Terminal at 10 a second (a fast typist), each key held 40 ms, then Enter."""
    s = Script(number)
    s.click(*TEXT)
    s.wait(0.5)
    s.type(TEXT_200)
    s.key(ENTER)
    return s.finish(1.0 * slow)


def output(number, slow=1.0):
    """A long output: `seq 1 3000` in the Terminal, typed quickly; the Terminal scrolls through 3000 lines."""
    s = Script(number)
    s.click(*TEXT)
    s.wait(0.3)
    s.type('seq 1 3000', every=0.05)
    s.key(ENTER)
    return s.finish(6.0 * slow)


def scroll(number, slow=1.0):
    """The wheel over the Terminal's text: 30 notches back through its output and 30 forward, at 12 a second."""
    s = Script(number)
    s.pointer(*TEXT)
    s.wait(0.3)
    for delta in (1, -1):
        for _ in range(30):
            s.wheel(delta)
            s.wait(1 / 12)
        s.wait(0.5)
    s.finish(0.5 * slow)
    return s


def clear(number, slow=1.0):
    """Not measured: clears the Terminal for what follows."""
    s = Script(number)
    s.click(*TEXT)
    s.wait(0.3)
    s.type('clear\n', every=0.05)
    return s.finish(1.0 * slow)


def drag(number, slow=1.0):
    """The Terminal dragged by its title bar 300 right and 200 down over a second and back, twice, at 60 moves a
    second."""
    s = Script(number)
    s.pointer(*TITLE)
    s.wait(0.3)
    far = (TITLE[0] + 300, TITLE[1] + 200)
    for _ in range(2):
        s.pointer(*TITLE, 1)
        s.wait(0.1)
        s.glide(TITLE, far, 1.0, 1)
        s.glide(far, TITLE, 1.0, 1)
        s.wait(0.1)
        s.pointer(*TITLE, 0)
        s.wait(0.5)
    return s.finish(0.5 * slow)


def pointer(number, slow=1.0):
    """The pointer in circles of radius 150 around the middle of the screen, once a second for 4 s, at 60 moves a
    second, over the Terminal and the desktop."""
    s = Script(number)
    s.pointer(CENTER[0] + 150, CENTER[1])
    s.wait(0.3)
    n = round(4 / PERIOD)
    for i in range(1, n + 1):
        s.wait(PERIOD)
        a = 2 * math.pi * i * PERIOD
        s.pointer(CENTER[0] + 150 * math.cos(a), CENTER[1] + 150 * math.sin(a))
    return s.finish(0.5 * slow)


def launcher(number, slow=1.0):
    """The launcher opened (Super-Space) and closed (Escape) five times, 1.5 s apart."""
    s = Script(number)
    s.wait(0.2)
    for _ in range(5):
        s.chord(SUPER, SPACE)
        s.wait(1.5 * slow)
        s.key(ESCAPE)
        s.wait(1.5 * slow)
    return s.finish(0.5 * slow)


def camera(number, slow=1.0):
    """The camera check's flips (camera.py; README.md, "Camera check"): flip.sh in the Terminal, then 40 keys that
    turn it bright (w) and dark (b) in turn, 0.8 to 1.6 s apart (the same every run), then q."""
    import random
    pick = random.Random(922)
    s = Script(number)
    s.click(*TEXT)
    s.wait(0.3)
    s.type('sh /tmp/flip.sh\n', every=0.05)
    s.wait(2.0 * slow)
    for i in range(40):
        s.key(KEYS['wb'[i % 2]][0])
        s.wait(pick.uniform(0.8, 1.6) * slow)
    s.key(KEYS['q'][0])
    return s.finish(1.0 * slow)


def idle(number, slow=1.0):
    """Nothing for 30 s: what the desktop does by itself (frames, CPU busy, interrupt lines shut long)."""
    s = Script(number)
    s.wait(30.0 * slow)
    return s.finish(0.0)


# name -> (script, what the analysis does with it).
SCENARIOS = {'idle': (idle, {'quiet': True}), 'typing': (typing, {}), 'output': (output, {'continuous': 'burst'}), 'scroll': (scroll, {}),
             'clear': (clear, {'skip': True}), 'drag': (drag, {'continuous': 'inputs'}),
             'pointer': (pointer, {'continuous': 'inputs'}), 'launcher': (launcher, {'bursts': True}),
             # Not in a default run: the camera check's (camera.py), with flip.sh copied to /tmp first.
             'camera': (camera, {'setup': {'/tmp/flip.sh': 'flip.sh'}})}
# The order a run takes them in: the apps last, as they change what has the focus.
DEFAULT = ['idle', 'typing', 'output', 'scroll', 'clear', 'drag', 'pointer', 'launcher', 'apps']
