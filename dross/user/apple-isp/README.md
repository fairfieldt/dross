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
  DARTs and maps the firmware memory at device address 0. Drivers cannot unmap that memory. When the group
  is given back with the inner domains off, the kernel turns `isp_sys` off.
- **This program** does the rest, one session at a time.

## A session

1. Take the DMA group: the kernel raises `isp_sys`, programs the three DARTs and maps the firmware.
2. Raise the ISP's thirteen power domains (`isp_set0` ... `isp_set12`, lowest first).
3. Reset the coprocessor's fabric and interrupt masks, wait for it to idle, start it.
4. Three handshakes through the firmware's GPIO words: it reports its channel count and how much extra memory
   it wants; it is given the IPC buffer (at the top of its heap), that memory and the platform ID; it returns
   the table of its seven message channels.
5. Commands go on the `IO` channel as packed structures in the IPC buffer. The firmware asks for more memory
   on `SHAREDMALLOC`, logs on `TERMINAL` and returns buffers on `BUF_T2H`; this program polls those every
   millisecond while a session is on.
6. Load the sensor's calibration file, select firmware configuration 0 (the whole 1920x1920 sensor), crop and
   scale to the mode asked for, hand over sixteen metadata buffers and four frame buffers, start the channel.
7. Frames come back as NV12. The newest finished frame waits for the client; older ones go straight back.
8. Stop: stop the channel, suspend the firmware, stop the coprocessor, turn the thirteen domains off, unmap
   the session's frame buffers and free everything the firmware was given, and give the DMA group back. The
   kernel then turns `isp_sys` off, as Linux does between sessions. With `isp_sys` left on, `isp_set1` and
   `isp_set2` did not come back on and a second session could not start (results/apple-m2/m2-camera/run-277*).

Each session takes the DMA group afresh, so every session's memory, frame buffers included, is new: a
client that keeps its mapping after stopping sees nothing of a later session.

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
# Every hallow image has the camera service and the Camera program; this adds a check of the service:
cargo xtask image hallow --out DIR --quake-data DIR_WITH_PAK0 -- \
  --address 192.168.0.206/24 --gateway 192.168.0.1 --camera-check '%frames=60'
```

`camera-check` waits until it is restarted, so on the running machine each `initctl restart camera-check` runs one
check: a session of 60 frames, then a second start. Statistics go to the kernel log.

`cargo test -p apple-isp` checks the wire formats against the Linux structure sizes. The service, its rules
and the Camera program run against a fake camera in a VM: `user/camera/test-service.py` and
`user/camera/test-desktop.py`.

Logs describe frames by statistics (size, mean and range of luma, mean chroma, timing), never by content.

## Not done

- Manual exposure and white-balance values: the firmware's commands for them are not known. The service offers
  the known ones (auto-exposure on and off, scene white balance, the low-light frame-rate floor and the lights'
  mains frequency); zoom and face detection are not offered.
- Interrupts: the firmware's mailbox interrupt is granted but unused; the program polls. With the interrupt
  enabled and waited on (branch `m2/camera-irq`), streams stopped after about 31 frames on hallow
  (results/apple-m2/m2-camera/run-280-93e95f472).
- Reading the firmware's per-frame metadata (exposure time, gain).
- `isp_sys` through `apple-pmgr` rather than the kernel.
- Suspend and resume.
