# OnePlus 6 read-only F12 discovery

Phase A uses the actual process-bound Cold5 lease and its retained controller,
masked IRQ389, rail, clock and pad owners. It does not configure reports, poll
contacts, activate a GPIO interrupt, calibrate, reset or load firmware.

`TOUCH_SESSION`125 accepts `(Cold5 PowerLease WRITE, DISCOVER0, output Memory
WRITE,0,0,0)`. Output must be exactly4096 bytes of mutable owned Pages or
Contiguous backing. This is a backing-kind check, not a universal proof that
ordinary RAM has never been aliased or DMA-mapped. Device/firmware/Normal-NC
pool/shared/COW/pager/view/slice backing is refused. No physical address,
I2C address, register, value, payload or deadline is a caller operand.

Handle rights, arguments, process, epoch, publication and grade are checked
before the fixed4s actual watchdog borrow. Pre-device guard contention returns
ShouldWait without poisoning. After a borrow, failed IO/layout/guard completion
quarantines the lease and retains all owners until reset. Healthy completion
returns only the short borrow; the independent18s boot watchdog remains armed.
The success record is copied only after healthy guard completion.

The initialized nonClone ControllerState moves from cold setup into SensorHeld.
A transient guarded IO session borrows that state without attach or setup.
Cold initialization emits its existing hardware transaction sequence. Discovery
permits only fixed page0 select/read pointers and bounded FIFO transfers; its
write gate denies clock, packing, pad, analog, DMA and firmware operations.

The actual cold PDT/product supplies F01/F12 metadata. The fixed profile accepts
S3706B, then reads Query0 and the query/control/data descriptor triples. Logical
register offsets count present packets. Each packet is at most512 bytes;
Ctrl8 geometry, optional Ctrl20 values and Data1/Data15 layout are checked before
success. At most10 contiguous8-byte objects are supported. No Data1/Data15 or
F01 attention/status-clear read is issued by discovery (F01 device status alone
is checked). Unsupported layouts never fall back to hardcoded OEM offsets.
Failure diagnostics contain cached stage, Query0, lengths and already-read raw
metadata; printing them performs no extra sensor reads.

The4096-byte little-endian record starts TCH1, version1 at4, epoch at8, maxX/Y at16,
object count/status/Query0/IRQ count at20, product at24 and retained F01/F12 tuples
at32/38. Ctrl8,Data1,Ctrl20,Data15 offset/size pairs are at44,48,52,56; absent
optional offsets areffff with size0. Ctrl8/20 raw values occupy60..78. Three
552-byte descriptor rows start at80: presence count at0, structure length at2,
presence35 bytes at4, structure512 bytes at40. Unused bytes are zero.

Source pins and physical Cold2/coexistence evidence are in
`results/oneplus-6/port-20261111/touch/ownership/` and the sibling physical
archives. `check-f12-descriptor.py` compiles the pinned Linux descriptor parser
unchanged and compares256 valid cases with Rust. Malformed/wire-failure and
state-move/poison tests run with `cargo test -p qcom-geni` in the driver workspace.
`check-f12-session.py` compiles actual lease/preflight/gate/codec branches against
explicit host boundaries. These tests are not physical F12/input acceptance.
