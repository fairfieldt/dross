# Deck firmware descriptions

Captured on the owner's Steam Deck LCD, BIOS F7A0131, GPU `1002:163f`, while
SteamOS kernel `6.11.11-valve24-2-neptune-611` owned the GPU, 2026-11-03.

`steamdeck-lcd-discovery.bin` is the cached `amdgpu_discovery` description,
trimmed from its 10 KiB debugfs allocation to the header's 1,068-byte binary
length. It contains IP versions, register bases and hardware metadata; it is
not a VBIOS or executable microcode image. The text oracle independently
records Linux's `ip_discovery/die/*/*/*/{major,minor,revision,base_addr}` values
as `die hw_id instance major minor revision bases...`. All 36 instances match.

`dross/deck/collect-hardware.py` records both sources in one read-only capture.
