# OnePlus F12 discovery

`rmi4::discovery`, run by qcom-touchd after `identify` on a sensor fresh from reset. It does not configure reports,
poll contacts, calibrate, reset or load firmware: only page 0 select and read pointers are written.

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

Source pins and physical evidence are in `results/oneplus-6/port-20261111/touch/ownership/` and the sibling
physical archives (the kernel's session ran this code on both phones before it moved to qcom-touchd).
`check-f12-descriptor.py` compiles the pinned Linux descriptor parser unchanged and compares 256 valid cases with
Rust. Malformed/wire-failure tests run with `cargo test -p qcom-geni` in the driver workspace. These tests are not
physical F12/input acceptance.
