# apple-isp: the M2 Air's camera

The built-in camera (Sony IMX558 on J413) sits behind the ISP coprocessor. This program owns it and is the
backend of the [camera service](../camera/PROTOCOL.md). References: Asahi Linux's `apple-isp` driver
(`drivers/media/platform/apple/isp`, asahi-wip) and m1n1 cf37927d (`src/isp.c`, `proxyclient/m1n1/fw/isp`).

## Who does what

- **iBoot** loads the ISP firmware (the 13.5 cohort the installer chose) and leaves the coprocessor stopped.
- **m1n1** allocates the firmware's heap at the top of memory, lists the firmware's text and data segments and
  that heap in `/reserved-memory` with the device address of each, and sets up the ISP DART's address filter.
  It does this when the device tree has an `isp` alias: `aarch64/apple/j413-input.dtsi` adds the ISP and its
  three DARTs.
- **The kernel** (`isp_resources` in `kernel/src/platform/aarch64/devices.rs`) grants the coprocessor block, the
  page with its mailbox and GPIO words, the PMGR page of the ISP's own power domains, its interrupt, and the
  three DARTs as one DMA group on one table. When this program takes the group the kernel raises `isp_sys`
  (the one PMGR word the kernel writes; `apple-pmgr`'s page does not include it in its domains), programs the
  DARTs and maps the firmware memory at device address 0. Drivers cannot unmap that memory.
- **This program** does the rest, one session at a time.

## A session

1. Raise the ISP's thirteen power domains (`isp_set0` ... `isp_set12`, lowest first).
2. Reset the coprocessor's fabric and interrupt masks, wait for it to idle, start it.
3. Three handshakes through the firmware's GPIO words: it reports its channel count and how much extra memory
   it wants; it is given the IPC buffer (at the top of its heap), that memory and the platform ID; it returns
   the table of its seven message channels.
4. Commands go on the `IO` channel as packed structures in the IPC buffer. The firmware asks for more memory
   on `SHAREDMALLOC`, logs on `TERMINAL` and returns buffers on `BUF_T2H`; this program polls those every
   millisecond while a session is on.
5. Load the sensor's calibration file, select firmware configuration 0 (the whole 1920x1920 sensor), crop and
   scale to the mode asked for, hand over sixteen metadata buffers and four frame buffers, start the channel.
6. Frames come back as NV12. The newest finished frame waits for the client; older ones go straight back.
7. Stop: stop the channel, suspend the firmware, stop the coprocessor, and unmap the session's frame buffers
   from the DARTs. The thirteen domains and `isp_sys` stay on until reboot: `isp_set1` and `isp_set2` do not
   come back once turned off (Asahi marks them `apple,force-reset`), and the coprocessor reset needs them.

Each session's frame buffers are new memory, so a client that keeps its mapping after stopping sees nothing
of a later session. Memory the firmware asked for is kept and reused, zeroed, by the next session.

## Modes

Asahi found that only configuration 0 works without a noise-reduction feature the driver does not support,
so every mode is a crop of the square sensor: 1920x1080 and 1280x720 from the middle 1080 rows, 640x480 from
the middle 1440. Nominal rate is 30 frames a second; the firmware's auto-exposure may go down to 15.

## Calibration

macOS keeps the sensor's calibration ("set file") inside `/usr/sbin/appleh13camerad`.
`aarch64/apple/camera_calibration.py` finds the IMX558's (magic `0x19210106`, 44,352 bytes) and `desktop.py`
puts it in the image at `/usr/lib/dross/firmware/isp-imx558.dat`; the image manifest records the daemon's and
the file's SHA-256. The file is never in git. Without it the firmware still runs, uncalibrated.

## Building and trying

```sh
# The camera service, the Camera program in the launcher, and a check of the service:
cargo xtask image hallow --out DIR --quake-data DIR_WITH_PAK0 -- \
  --address 192.168.0.206/24 --gateway 192.168.0.1 --camera --camera-check '%frames=60'
# The driver alone: two sessions of eight frames, statistics in the log.
cargo xtask image hallow ... -- ... --camera-test '%frames=8 %sessions=2 %firmware-log=1'
```

`cargo test -p apple-isp` checks the wire formats against the Linux structure sizes. The service, its rules
and the Camera program run against a fake camera in a VM: `user/camera/test-service.py` and
`user/camera/test-desktop.py`.

Logs describe frames by statistics (size, mean and range of luma, mean chroma, timing), never by content.

## Not done

- Interrupts: the firmware's mailbox interrupt is granted but unused; the program polls.
- Exposure, white balance, zoom and face-detection controls; the firmware's defaults apply.
- Reading the firmware's per-frame metadata (exposure time, gain).
- `isp_sys` through `apple-pmgr` rather than the kernel, and turning it off between sessions.
- Suspend and resume.
