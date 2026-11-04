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

assert json.loads(json.dumps({"a": [1, 2.5, "x", None]})) == {"a": [1, 2.5, "x", None]}
assert re.match(r"(\w+)@(\w+)", "oscar@trash").group(2) == "trash"
assert struct.pack("<IH", 1, 2) == b"\x01\0\0\0\x02\0"
assert sys.platform == "oscar"

# Enough garbage to need collecting many times.
for _ in range(20000):
    garbage = [0] * 1000
gc.collect()
assert gc.mem_free() > 16 << 20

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
