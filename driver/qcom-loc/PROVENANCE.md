# Source provenance

`SOURCE.json` pins each file by URL, commit, size and SHA-256. `tools/check-source.py --target DIR`
downloads them into `DIR` and fails if any hash or any value in `src/source.rs` disagrees.

- [Qualcomm `location_service_v02.h`](https://android.googlesource.com/device/google/marlin/+/2c6bcddf4e837b61a0111b5aaf175787c90fec16/location/loc_api/loc_api_v02/location_service_v02.h),
  device/google/marlin commit `2c6bcddf4e837b61a0111b5aaf175787c90fec16`, IDL 2.52,
  BSD-3-Clause (The Linux Foundation): message IDs, enum values, event and NMEA masks, array limits.
  It is the authority wherever libqmi disagrees (plan section 11.4).
- [Qualcomm `location_service_v02.c`](https://android.googlesource.com/device/google/marlin/+/2c6bcddf4e837b61a0111b5aaf175787c90fec16/location/loc_api/loc_api_v02/location_service_v02.c),
  same commit and licence: the IDL tables that give each field's TLV ID, width, order and length
  prefix. The header alone does not state TLV IDs. The check encodes sample requests and
  indications from these tables and compares them with our encoders and decoders.
- [libqmi `qmi-service-loc.json`](https://gitlab.freedesktop.org/mobile-broadband/libqmi/-/blob/3454c2c619d516fd46a08fe16c6eebdee061857d/data/qmi-service-loc.json),
  commit `3454c2c619d516fd46a08fe16c6eebdee061857d`, part of libqmi-glib (LGPL-2.1-or-later; the
  file has no header of its own): message and TLV IDs, cross-checked, and the position-report
  "Satellites Used" TLV 0x2C, which IDL 2.52 lacks.
- [libqmi `qmi-enums-loc.h`](https://gitlab.freedesktop.org/mobile-broadband/libqmi/-/blob/3454c2c619d516fd46a08fe16c6eebdee061857d/src/libqmi-glib/qmi-enums-loc.h),
  same commit, LGPL-2.0-or-later per its header: the NMEA mask bits GNGGA, GNRMC and GBGSV, which
  IDL 2.52 lacks, and the libqmi side of each 11.4 disagreement. The check fails if a recorded
  disagreement disappears, so the list cannot go stale silently.

The code is written from these descriptions; no upstream code is copied. The QMI and QRTR framing
comes from `wcn3990::qmi` and `wcn3990::qrtr`.

Where the plan and the sources differ, the sources win:

- Plan 11.3 calls a satellite record 20 bytes. Its own field list, and the IDL table, add up to
  28 bytes (`u32 u32 u16 u8 u32 u8 f32 f32 f32`, packed). The decoder uses 28.
- Plan 11.1 lists NMEA bits GNGGA, GNRMC and GBGSV; they come from libqmi, not from IDL 2.52.
- Plan 11.2 lists TLV 0x2C (satellites used); it comes from libqmi, not from IDL 2.52.
