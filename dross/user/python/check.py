# Checks oscar-python from inside: the language, the library, its floats and its capabilities. Importing this runs them,
# and a failure raises. test-qemu.py --python puts this and helper.py on the disk, in the directory given as `files`.
import gc
import json
import math
import re
import struct
import sys

import oscar

assert 2 ** 200 == 1606938044258990275541962092341162602522202993782792835301376
# Across a machine word: a small int has 31 bits on a 32-bit machine and 63 on a 64-bit one.
for width in (30, 31, 32, 62, 63, 64):
    edge = 1 << width
    assert edge - 1 + 1 == edge and -edge + 1 - 1 == -edge and (edge * edge) >> width == edge
assert (2 ** 64 - 1) // 3 == 6148914691236517205 and (-7) // 2 == -4 and (-7) % 3 == 2
assert int("123456789012345678901234567890") % 97 == 123456789012345678901234567890 % 97 == 52
assert int.from_bytes(b"\xff" * 8, "little") == 2 ** 64 - 1
assert sum(i * i for i in range(1000)) == 332833500
assert [x for x in "oscar" if x > "c"] == ["o", "s", "r"]


class Trash:
    def __init__(self, amount):
        self.amount = amount

    def __add__(self, other):
        return Trash(self.amount + other.amount)


assert (Trash(2) + Trash(3)).amount == 5

try:
    1 / 0
except ZeroDivisionError as e:
    assert "divide" in str(e)
else:
    raise AssertionError("no exception")


# Through many frames, each with a handler of its own.
trail = []


def unwind(depth):
    if depth == 0:
        raise KeyError("bottom")
    try:
        return unwind(depth - 1)
    finally:
        trail.append(depth)


try:
    unwind(50)
except KeyError as e:
    assert e.args == ("bottom",)
assert trail == list(range(1, 51))


def recurse(depth):
    return recurse(depth + 1)


# The stack check stops this, instead of a fault.
try:
    recurse(0)
except RuntimeError:
    pass
else:
    raise AssertionError("no recursion limit")

# Floats, which are hardware doubles in C here.
assert 0.1 + 0.2 != 0.3 and abs(0.1 + 0.2 - 0.3) < 1e-15
assert abs(math.sqrt(2) - 1.4142135623730951) < 1e-15
assert abs(math.sin(math.pi / 6) - 0.5) < 1e-15
assert abs(math.log(math.e) - 1) < 1e-15
assert abs(math.log2(1024) - 10) < 1e-12
assert abs(math.pow(2, 0.5) - math.sqrt(2)) < 1e-15
assert str(1.5) == "1.5" and "%.3f" % 2.0 == "2.000" and float("2.5e3") == 2500.0


# Exact doubles, by their bits: each result rounded once, to 53 bits. Rounded first to the x87's 64, then to 53, these
# products and quotients come out one bit off.
def double(bits):
    return struct.unpack("<d", struct.pack("<Q", bits))[0]


def bits(value):
    return struct.unpack("<Q", struct.pack("<d", value))[0]


assert bits(double(0x3FF606040B76F84E) * double(0x3FFF0F7E912309DA)) == 0x4005607DD893ED25
assert bits(double(0x3FF463FF50B73799) / double(0x3FF7C9D9CCCBA2B0)) == 0x3FEB6DE1FB3F6A39
assert bits(math.sqrt(2.0)) == 0x3FF6A09E667F3BCD
assert math.floor(2.5) == 2 and math.ceil(-2.5) == -2 and math.trunc(-2.7) == -2
assert round(2.5) == 2 and round(3.5) == 4 and round(-0.5) == 0
assert math.isinf(1e308 * 10) and math.isnan(math.inf - math.inf)

assert json.loads(json.dumps({"a": [1, 2.5, "x", None]})) == {"a": [1, 2.5, "x", None]}
assert re.match(r"(\w+)@(\w+)", "oscar@trash").group(2) == "trash"
assert struct.pack("<IH", 1, 2) == b"\x01\0\0\0\x02\0"
assert sys.platform == "oscar"

# Enough garbage to need collecting many times, with what is kept meanwhile intact after it.
kept = {}
for i in range(20000):
    garbage = [i] * 1000
    if i % 100 == 0:
        kept[i] = str(i) * 10
assert len(kept) == 200 and all(value == str(key) * 10 for key, value in kept.items())


def hold(pieces):
    held = [bytearray(64 << 10) for _ in range(pieces)]
    return sum(len(piece) for piece in held)


# More at once than a 32-bit machine's heap starts with (1 MiB), which grows for it, and again each time it is free: 16
# MiB in all, as much as that heap may grow to. Then more than any heap here holds.
for _ in range(4):
    assert hold(64) == 4 << 20
try:
    bytearray(64 << 20)
except MemoryError:
    pass
else:
    raise AssertionError("64 MiB in one piece")
gc.collect()

# Module oscar, and what it can't reach.
oscar.mkdir("made")
oscar.write("made/note.txt", b"written from Python\n")
assert oscar.read("made/note.txt") == b"written from Python\n"
names = dict(oscar.listdir())
assert names["made"] is True and names["check.py"] is False
oscar.remove("made/note.txt")
oscar.remove("made")
for path, why in [("../secret.txt", "bad name"), ("up/secret.txt", "not allowed"), ("link", "not allowed"), ("/../secret.txt", "bad name")]:
    try:
        oscar.read(path)
    except OSError as e:
        assert why in str(e), str(e)
    else:
        raise AssertionError("read " + path)

start = oscar.ticks_ms()
oscar.sleep_ms(20)
assert oscar.ticks_ms() - start >= 20

import helper

assert helper.double(21) == 42

oscar.write("result.txt", json.dumps({"ok": True, "big": 2 ** 100, "root": math.sqrt(16)}))
print("python check: ok")
