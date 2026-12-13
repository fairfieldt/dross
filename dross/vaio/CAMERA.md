# The camera on the Sony VAIO PCG-C1MSX

The swivelling camera above the panel ("MOTION EYE") reaches the system through Fujitsu's MB86393, which Sony calls the
"MPEG2 R-Engine": PCI 00:0a.0, 10cf:2011, subsystem 104d:80ec. Dross drives it with `mb86393d` (`user/mb86393`), a
camera service in the platform model that speaks the same interface as hallow's `apple-isp`
(`user/camera/PROTOCOL.md`). So the catalog's Camera and Photobooth apps can use it unchanged.

**Resident capture verified.** On `49060bcb6`, `open camera` and `open photobooth` followed by
`close` after 24 s each produced 215 and 236 displayed frames (10.5 and 11.3 fps reported by the
apps during preview). Neither session lost a frame for lack of a buffer. The driver reported 264 and
39 frames not taken in time. See `results/vaio-dma-20261213/resident-camera.log`. Both previews were
4.1 fps before skipping redundant same-size area filtering. The physical comparison includes other
desktop changes; the matched application test is in `results/vaio-camera-preview-20261213/`.

- The library's model of the chip and its firmware passes 26 host tests (`cargo test -p mb86393`).
- On QEMU's pc machine, which has no camera, the driver finds no chip and stops cleanly when asked:
  `user/mb86393/test-qemu.conf`, under KVM on voyage.
- filedisk's read-only views bring the microcode: a `copyN` copies it whole. That works end to end in QEMU on a
  VAIO-shaped NTFS disk: `user/filedisk/test-qemu.py HOST DIR views`. One filedisk line serves D:'s boot.img and
  copies from C:, across filedisk's and atad's restarts, as the VAIO's line will.
- Stage 1 (`vaio/camera-1.conf`, built from e2c271ac2) passed on the VAIO; the screen recording is in
  `~/dev/dross/results/vaio-c1msx-camera-20261212/camera-1-screen/`. What it showed:
  - The chip at 00:0a.0 with the C1MSX's subsystem, ports 0x2000, window 0xe8200000, line 9. The BIOS leaves its
    command register 0x0000. Power management is at 0x40, and the chip is in D0.
  - Held in reset: status 0, enable 0, DMA 0x00000701, GPIO 0, inputs 0x000000fb.
  - After the reset: GPIO 0xc8e7beba, the value XP writes, and DMA still 0x00000701. The aperture read 0xfd2aa3e5
    (partly legible): memory nothing has written yet.
  - 70 s on line 9: none of the line's wakes were the chip's (205 were other devices'). Line 9 was shut for
    12.24 ms at most, by acpid's answer.
  - The stop was clean: the chip held in reset, bus mastering off, and pcid released the function.
- Stage 2 (`vaio/camera-2.conf`, fee855b07) ran on the VAIO:
  - The microcode came from C: through filedisk while D:'s data.img (256 MiB, one piece) was served.
  - The firmware started within 100 ms: the aperture read 0xb2bdc7c9, the doorbell and busy read 0, and enable was
    0x11.
  - The first command, idle or a setting, found busy (0xe0880) set for 3 s, and so did the decoder's: "camera input
    settings: Err(MailboxBusy)", "decoder at 0x42: Err(MailboxBusy)". 0 messages unasked, 1 window retry. The stop
    was clean.
  - XP differs from that driver in two places. Its message DPC (0x17300) takes and acknowledges a message whenever
    one comes, while a command waits for busy too. And when its command timer ends (0x16af1) it writes busy zero
    and sends the next command (0x16a75); its senders never look at the outcome. The driver now does both.
    `vaio/camera-2b.conf` traces the mailbox to show which of these, if either, is what stage 2 met.
- Stage 2b (`vaio/camera-2b.conf`, f7ea30d56) ran on the VAIO. Neither difference was it: nothing was sent.
  - The start was as in stage 2: busy read 0 in the start's line, the aperture 0xed68a1e4 after the reset, 1 window
    retry. boot.img (268435456 bytes, 2 pieces) was served alongside.
  - Busy read 1 at the watch's first look and at every read after it, with no message, doorbell 0 and status 0
    throughout. Each of the 4 commands it tried waited 3 s and was dropped; busy written zero read back 0, then 1
    again within 0.2 ms at the next command's first read. 0 answered, 0 unasked, "camera input: 0 of 3 sent taken".
  - XP reads busy only to send (0x16b8f: zero, and it sends) and writes it only to let the next command go
    (0x16a75); nothing else in the driver touches it. When a read of busy fails (status bit 6), XP doesn't read it
    again as it does every other word: it counts the mailbox as taken (0x18ba8). Both fit busy being a flag that a
    read takes: the read returns the old value and leaves it set, and the host's zero frees it. Then 2b's own reads
    (the start's line, every look, the read after the zero) took the mailbox before each command could. That is a
    reading of XP's code, not yet a measurement; the other reading is that the firmware holds busy itself.
  - Stage 2c (`vaio/camera-2c.conf`) measures it. Its first window reads after the start are two of busy back to
    back, then busy written zero, and the same 50 ms later. After that the driver reads busy only as XP does, once
    per try to send, and runs 2b's trace. It also counts the line's wakes with and without the chip's status.
- Stage 2c (b6634370e; `results/vaio-c1msx-camera-20261212/camera-2c-text-*.jpg`) passed. The first two
  reads of busy returned 0 then 1, 41 µs apart; 50 ms after writing zero, 0 then 1 again, 33 µs apart.
  A read takes the mailbox. Idle and all 21 settings were accepted. At address 0x42 the decoder returned
  `1f7115d0e`: **SAA7115**, not the SAA7114 reported on a sibling. All 40 exchanges were answered in
  1–22 ms, with no timeout, unsolicited message or stray. The line woke the driver 29 times with the
  chip's status pending and 116 without; there were 40 doorbells. The driver stopped cleanly (`Ok(0)`).
- Physical resident desktop (`7d54815ee`, `results/vaio-c1msx-takeover-20261212/physical-camera-7d54815ee-1`):
  `open camera` captured at 320×240; the Camera app reported 89 frames shown (4.1 fps). After closing it,
  `initctl restart mb86393d` restarted the driver without rebooting. `open photobooth` then captured at 640×480;
  Photobooth reported 92 frames shown (4.1 fps). In both sessions the capture service stopped without a
  capture-stop error. Most frames weren't taken in time. These counters verify the capture-to-app path,
  not colour fidelity or a saved and reloaded strip. The separate stage-3/4 kits were not used for this test.

## Where the facts come from

Nobody published the chip's registers. Fujitsu gave them out only under NDA [R1][K1], and the r-engine project
stopped before it got a picture [R2]. Almost everything below comes from reading Sony's own Windows XP driver as it
is installed on this machine. Function addresses are SONYMCAP.sys virtual addresses (image base 0x10000). The driver
files are Sony's and stay out of the repository.

- **[X]** `SONYMCAP.sys` 2.1.9.4181, Sony's XP driver, from `C:\WINDOWS\system32\drivers` on this machine. Read with
  Ghidra; notes and decompiler output are in `results/vaio-c1msx-camera-20261212/re/` on pinkerton.
- **[XD]** `SONYMCAP.DAT`, the same folder: the chip's microcode, 171,392 bytes, SHA-256
  `89ef299a…7cefa3ae` (in full in `user/mb86393/src/lib.rs`).
- **[XI]** `oem8.inf`, the machine's installed INF for that driver (DriverVer 04/18/2002, 2.1.9.04181). It installs
  `SONYMCAP.DAT` beside the driver and registers Windows' UYVY and YUY2 decoders (`msyuv.dll`).
- **[XP]** `SonyPI.sys`, Sony's SPIC driver. SONYMCAP.sys sends it the camera module's commands as IOCTLs.
- **[I]** Sony's earlier `SonyMCap.inf` (capture 1.0.11) for the same IDs: default module settings Brightness,
  Contrast, Hue, Color, Sharpness 32, MutePictureExposureWhitebalance 48, AGCShutter 0.
  https://contents.driverguide.com/content.php?id=652110&path=capture1.0.11.0202010%2FSonyMCap.inf
- **[L1]** Linux `drivers/char/sonypi.c` and `drivers/platform/x86/sony-laptop.c` (v5.10): the SPIC's call1, call2
  and call3 port protocol, and the camera commands 0x8f to 0x93.
- **[L2]** Linux `drivers/media/i2c/saa7115.c` (v6.6): the chip-ID method for SAA711x (write register 0, read it
  back), the same one XP uses.
- **[D]** Philips SAA7114 datasheet (Rev 03): pin RTCO strapped low gives I2C address 42h/43h, high gives 40h/41h.
  https://docs.ampnuts.ru/nxp.com.datasheet/SAA7114.pdf
- **[R1]** The r-engine project's list, from 2003 to 2005, https://sourceforge.net/p/r-engine/mailman/r-engine-developers/ :
  - 142088: the NDA.
  - 142243 and its attachment: owners' PCI configuration dumps.
  - 142092: BAR 1 reads all ones.
  - 142094, 142228, 142247: the GPIO and I2C attempts.
  - forum threads 64f43b98 (the microcode is `SONYMCAP.DAT`; a SAA7114H in a C1MT) and 135cddfe (the decoder
    can't be reached through the chip's GPIO pins).
- **[R2]** The same project's pages: "Planning" status, no releases. https://sourceforge.net/p/r-engine/
- **[F]** Fujitsu's press release, 2001-11-20 (https://pr.fujitsu.com/jp/news/2001/11/20.html). The MB86393 is an
  MPEG-2 encoder with PCI, a 32-bit RISC controller and 64 Mbit of FCRAM in one 288-pin FLGA package. It takes video
  over an 8-bit "D1" parallel input and is controlled "through serial or PCI".
- **[K1]** Linux `Documentation/media/v4l-drivers/meye.rst`: the C1M camera (10cf:2011) "is not supported", and its
  specs are under NDA.
- **[H]** `vaio/HARDWARE.md`: the inventory, 00:0a.0 on LNK3 and line 9 (given by acpid after a cold start), and
  quirk 7 (the BIOS leaves its decoding off).

## What the hardware is

- **The chip.** 00:0a.0, class 0480, I/O BAR 0 at 0x2000 (256 bytes), memory BAR 1 at 0xe8200000 (1 MB), pin A
  [H][R1 142243].
  - The BIOS leaves both decodings off [H].
  - Under Windows the command register reads 0x0007 [R1 142243].
  - The owners' dumps show PCI power management, version 2, at 0x40 [R1 142243].
  - Its interrupt is line 9, shared with the SCI, both OHCI controllers, audio, the modem and CardBus [H].
- **Inside the chip** [F]: a 32-bit RISC core that runs the microcode, 8 MB of FCRAM, an MPEG-2 encoder and a DMA
  engine that writes to host memory. The microcode isn't in the chip. Every driver start loads it from
  `SONYMCAP.DAT` through the memory window [X 0x13bd0][R1 64f43b98].
- **The camera module** is a separate part. Its power and its picture settings (brightness, contrast, hue, colour,
  sharpness, exposure and AGC) go through Sony's SPIC, not through the chip [X 0x1d78a][XP][L1]. Its video goes to
  the chip's video input. On this model the decoder isn't in that path (below).
- **The video decoder**, a Philips SAA7115, sits on the chip's own I2C bus at 0x42. The chip's firmware reaches it
  for the host with a command [X 0x219aa, 0x21ac0]. Its outputs aren't the camera's:
  - XP programs it only for input 1, which looks like external video. For that input on this subsystem (0x80ec),
    XP first waits for the camera module to be off [X 0x1d28a].
  - The camera is input 0. XP's path for it never writes the decoder [X 0x1ca64, 0x1cb68, 0x1d2f2].
  - XP still reads the decoder's identity once at start, with its power on [X 0x14325].
  - r-engine found that bit-banging the chip's GPIO pins doesn't reach it [R1 135cddfe]. Through the firmware's
    command at 0x42, stage 2c did. The built-in camera path uses no SAA7114 register table or strap assumption.

## What a driver has to do, in order

Each step is XP's [X]. `user/mb86393` follows them and names the function in its comments.

1. **PCI.** Set the function to D0 if it isn't (Windows does that for XP's driver), and turn I/O and memory
   decoding on. Leave bus mastering off until the chip has been reset.
2. **Reset** [X 0x13e36, 0x1dede].
   - Interrupt enable (I/O 0x04) to 0.
   - GPIO (I/O 0x80) through 0x00ff0100, 0x08ff0100, 0x48ff0100 and 0xc8ff01ff, a millisecond after the second and
     third. The top byte holds the chip's resets.
   - Twice: 0x80000000 to I/O 0x14, and the status error bits (0xc0) written back.
   - DMA control (I/O 0x40) to 0, 8, then 0x709.
   - The outputs' first state: `GPIO = (GPIO >> 16 & 0xffe7) << 16 | 0xbeba`, which turns off the decoder's power
     (bit 2) and the tuner's (bit 7 set means off).
   - An earlier owner's "magic 0xC8FFFFCF" [R1 142094] has the same top byte.
3. **The window.** BAR 1 holds three things:
   - a 256 KB aperture at 0x80000 onto the chip's address space, moved by a base register at 0xd0000;
   - the command (0x80100), answer (0x80200) and debug (0x80500) mailboxes;
   - the doorbells: 0xe0820 from the firmware, 0xe0840 to it, and 0xe0880 busy.

   Every window access is followed by a status read. Bit 6 set means it failed: write 0x40 back and retry, up to
   five times [X 0x18b50, 0x18ba8]. Under r-engine's code the whole window read all ones [R1 142092]. XP never
   reads it while the chip is held in reset, and neither does the driver.
4. **Load the microcode** [X 0x13bd0, 0x13fa7].
   - For each 32-bit word at byte offset i: set the base to 0x08000000 + i, then write the word big-endian at
     `0x80000 | (0x08000000 + i) & 0x3ffff`.
   - The first word must read back "MB86" (0x4d423836). Up to five tries, each with a fresh reset.
   - Then base 0, ring 0xe0840 = 1, and wait up to 10 s, every 100 ms, for the first word to turn into its
     complement (0xb2bdc7c9).
   - Clear whatever was raised meanwhile. Enable interrupts 0x11: message (bit 0) and DMA done (bit 4).
5. **Interrupts** [X 0x15dc2]. `pending = status & enable`.
   - DMA done: OR 8 into I/O 0x40.
   - Message: read 0xe0820, then write it zero.
   - Errors 0xc0: write them back.
6. **Commands** [X 0x166d0, 0x17300, 0x16b8f, 0x16e5a].
   - A packet is bytes written as big-endian dwords: kind, sub, has-body, sequence. A body adds the sequence again,
     a 16-bit length and the bytes.
   - To send: wait for busy (0xe0880) to read zero, every 10 ms for up to 3 s. Write the packet. Ring 0xe0840. If
     busy stays set, XP drops the command, writes busy zero and sends the next [X 0x16b8f, 0x16af1, 0x16a75].
   - Busy is read nowhere else. A failed read of it counts as zero, where other words are read again [X 0x18ba8].
   - Messages are taken whenever they come, while a command waits for busy too [X 0x15dc2, 0x17300].
   - Allow 1 s for the answer; read it again up to ten times, 300 µs apart, while its kind reads 0. Write busy back
     to zero after each answer, and after a timeout too.
   - Kinds 0x01, 0x11-0x13, 0x16, 0x21, 0x31 and 0xf1 answer the command. 0xf2 refuses it, with a 16-bit error.
   - 0x14, 0x15, 0x22 and 0x32 come unasked and are acknowledged with `[f1 00]` and their sequence number.
   - The commands the driver uses:
     - `[01 01]`: idle.
     - `[04 00]` with `[name16, value32]`: set a parameter.
     - `[03 00]` with `[00 66 42 reg]`: read an I2C register (device 0x42).
     - `[04 00]` with `[00 66 42 reg val]`: write one.
     - `[90 00]`: start a raw capture.
7. **The decoder's identity** [X 0x1e054]. With the decoder's power on (GPIO bit 2, then 10 ms), for i = 0 to 8:
   write register 0 = i and read register 0's low nibble. 0x1f7114d0e is a SAA7114; 0x1f7115d0e is a SAA7115
   (the C1MHP's photos show one [R1 142244]). The same method is in Linux [L2].
8. **The camera input** [X 0x14173, 0x1d2f2, 0x1ca64]. After an idle command, 21 parameters in XP's order (the table
   in `user/mb86393/src/capture.rs`):
   - input 0 and its picture size of 640x480 (0x0227, 0x0228);
   - the MPEG rates XP sets (0x0621, 0x061f), and the rest of 0x1ca64's common settings.
9. **The camera module** [X 0x1d78a, 0x1d3ca, 0x1c0c6, 0x1c682][XP][L1].
   - SPIC call2(0x91, 1) powers it. Poll call2(0x92, 0) bit 0 every 100 ms, up to 50 times; XP carries on anyway.
   - Ready means call2(0x8f, 7) & 0xfa == 2. Poll up to 400 times, 25 ms apart, then wait 25 ms more.
   - call3(0x90, 0x10, 0x5a), retried while it answers 1.
   - Then the settings, each retried up to three times 25 ms apart: registers 0-4 = 32, 5 = 48 & 0xbf, and 6 =
     (current & 0xc0) | (0 & 0x37). XP takes these values from the registry; these are the INF's defaults [I].
   - Off: call2(0x91, 0) [X 0x1d3fc].
   - Linux powers it differently: call2(0x91, 1) until it answers 0, then call1(0x93) [L1].
   - acpid sends exactly these commands and no others (`spic::camera`, user/acpid).
10. **A raw capture** [X 0x1d959, 0x1ccf1, 0x17a65, 0x17d2b].
    - Five parameters: 0x040b = raw mode (5 is 320x240, 4 is 640x480), 0x0151 = 1, 0x0116 = 0xf2, 0x022d = 4 and
      0x0117 = 0x750. Then `[90 00]`.
    - XP keeps one 64 KB DMA transfer running: address at I/O 0x44, length at 0x48, then 0x30701 and 0x30703 to
      0x40. Each one ends with a DMA-done interrupt; 5 s without one is a failure.
    - The stream is 4:2:2, two bytes a pixel, frames back to back from the first byte. XP copies frames of
      width x height x 2 out of it and hands them on unchanged as YUY2. Its INF also installs Windows' UYVY decoder
      [XI].
    - XP waits at least 0.5 s after a stop before the next start.
11. **Stop** [X 0x206c7, 0x1502c].
    - Idle. Reset the DMA engine: 0, 4, 8, then 0x700 to I/O 0x40 (bits 0 and 1 clear means stopped).
    - Turn the module off.
    - Power down: the reset's quiet steps, then the GPIO's top byte cleared, which holds the chip in reset.

## The driver

`mb86393d` is one process.

- **What it is given:**
  - pcid's function, with a wired interrupt on line 9;
  - two 64 KB DMA chunks of physical memory (`@resource/dma-physical`; this machine has no IOMMU);
  - `microcode`, a channel to a `copyN` on filedisk's line: a read-only view of
    `/WINDOWS/system32/drivers/SONYMCAP.DAT` on XP's C: (partition 1), copied whole. It comes from the same filedisk
    that serves Dross's own files of D: (`user/filedisk/README.md`, "Read-only views");
  - `spic`, a channel to acpid's `camera`;
  - `services`, the broker's admin connection, where it registers `camera` and `camera/status`.
- **Nothing is powered until a client starts the camera.** Each session:
  1. Reads the microcode and checks its SHA-256. A different file isn't loaded; its hash is logged.
  2. Boots the chip and sets the camera input up.
  3. Powers the module.
  4. Starts the capture.
  5. Turns the stream into NV12 in three frame buffers that the client maps read-only.

  Stopping reverses this. The DMA memory goes back only after the chip is held in reset and bus mastering reads
  back off.
- **The shared line.** Every wait in the driver is `Chip::wait_once`: wake, handle the chip's status, answer the
  line. So line 9 is never kept shut while the driver waits for the firmware, the SPIC or filedisk.
- **Modes:** 320x240 (index 0) and 640x480 (index 1), NV12, nominally 30 Hz. The Camera app picks index 0, since
  there's no 16:9 mode. The Photobooth app picks the smallest mode that is big enough.
- **Controls:** none. `CONTROLS` answers the defaults and `SET_CONTROLS` answers `UNSUPPORTED`, as PROTOCOL.md
  allows. The module's AGC and shutter bits could become `low_light` once their meaning is measured.
- **Memory.**
  - Idle: the 113 KB program, a 64 KB stack and a few pages.
  - A 320x240 session adds 348 KB of frames and 128 KB of DMA.
  - A 640x480 session adds 1.3 MiB of frames and 128 KB of DMA.
  - The microcode copy (168 KB) is held only while it loads.
- **Kits.** Without `services` it runs as a kit and prints what it found.
  - `%stage=0`: the microcode only.
  - `%stage=1`: the chip found, reset and on the line.
  - `%stage=2`: adds the firmware, the input settings and the decoder's identity.
  - `%stage=3`: adds `%frames` frames at `%size`, with each byte lane's statistics and the last frame drawn in
    characters.

## Measuring on the machine

Each kit is a run of Dross with nobody at the machine (`vaio/xp.py boot`, from XP; with Dross from D: running,
`vaio/xp.py from-dross` gets there first), read off the screen by the Mac's camera (`vaio/screen.py`). A kit runs
from C:\dross\kit.kernel and kit.bundle, beside the installed system. It ends whether or not it passes. Run them in
order; each header says what to read and what each line means.

```
cd ~/.local/state/dross/worktrees/vaio-camera/dross     # or main, once merged
sh vaio/xp-restart/build.sh     # once per tree: `xp.py boot` loads target/i586/xp-restart/drossrst.sys
```

1. **Stage 1, the chip on the line** (`vaio/camera-1.conf`): find, power state, decoding, the reset, 70 s on line 9
   with the SCI and both USB controllers.
   ```
   i586/build.sh bundle camera-1 vaio/camera-1.conf pcid usbd acpid mb86393=mb86393d service-check=log-pages
   vaio/screen.py record ~/dev/dross/results/vaio-c1msx-camera-20261212/camera-1-screen --minutes 12 &
   vaio/xp.py boot target/i586/camera-1.kernel target/i586/camera-1.bundle --watchdog-minutes 6
   ```
2. **Stage 2, the microcode and the decoder** (`vaio/camera-2.conf`): filedisk's read-only view of `SONYMCAP.DAT`,
   the firmware started, the 21 input settings, the SAA7115's identity over the chip's I2C. The module stays off.
   ```
   FEATURES=filedisk/native i586/build.sh bundle camera-2 vaio/camera-2.conf pcid usbd acpid atad filedisk mb86393=mb86393d service-check=log-pages
   vaio/screen.py record ~/dev/dross/results/vaio-c1msx-camera-20261212/camera-2-screen --minutes 12 &
   vaio/xp.py boot target/i586/camera-2.kernel target/i586/camera-2.bundle --watchdog-minutes 6
   ```
   **Stage 2b, the mailbox traced** (`vaio/camera-2b.conf`): stage 2 with `%trace=1 %watch-ms=300`. It watches the
   mailbox for 300 ms after the start without sending, then sends idle, the 21 settings and the decoder's commands
   whatever each before did, as XP does. It prints every exchange's events and every change of busy, the doorbell,
   the status and the answer word, with times. Its header says how to read the trace.
   ```
   FEATURES=filedisk/native i586/build.sh bundle camera-2b vaio/camera-2b.conf pcid usbd acpid atad filedisk mb86393=mb86393d service-check=log-pages
   vaio/screen.py record ~/dev/dross/results/vaio-c1msx-camera-20261212/camera-2b-screen --minutes 14 &
   vaio/xp.py boot target/i586/camera-2b.kernel target/i586/camera-2b.bundle --watchdog-minutes 8
   ```
   **Stage 2c, what a read of busy does** (`vaio/camera-2c.conf`): stage 2b with `%probe=1`, and busy read only to
   take the mailbox. First two reads of busy back to back, then busy written zero, and again 50 ms later; then 2b's
   trace, and the line's wakes. Its header says what each result means.
   ```
   FEATURES=filedisk/native i586/build.sh bundle camera-2c vaio/camera-2c.conf pcid usbd acpid atad filedisk mb86393=mb86393d service-check=log-pages
   vaio/screen.py record ~/dev/dross/results/vaio-c1msx-camera-20261212/camera-2c-screen --minutes 14 &
   vaio/xp.py boot target/i586/camera-2c.kernel target/i586/camera-2c.bundle --watchdog-minutes 8
   ```
3. **Stage 3, frames** (`vaio/camera-3.conf`): the module on, 30 frames at 320x240 and 30 at 640x480, with the
   picture drawn in characters. Point the camera at something with light and dark parts.
   ```
   FEATURES=filedisk/native i586/build.sh bundle camera-3 vaio/camera-3.conf pcid usbd acpid atad filedisk mb86393=mb86393d service-check=log-pages
   vaio/screen.py record ~/dev/dross/results/vaio-c1msx-camera-20261212/camera-3-screen --minutes 14 &
   vaio/xp.py boot target/i586/camera-3.kernel target/i586/camera-3.bundle --watchdog-minutes 8
   ```
4. **Stage 4, the camera service** (`vaio/camera-4.conf`): mb86393d behind the broker, checked by camera-check as
   the fake camera is in `user/camera/test-service.py`, at both sizes.
   ```
   FEATURES="filedisk/native oscar-camera/native" i586/build.sh bundle camera-4 vaio/camera-4.conf pcid usbd acpid atad filedisk mb86393=mb86393d oscar-camera=camera-check service-check=log-pages
   vaio/screen.py record ~/dev/dross/results/vaio-c1msx-camera-20261212/camera-4-screen --minutes 14 &
   vaio/xp.py boot target/i586/camera-4.kernel target/i586/camera-4.bundle --watchdog-minutes 8
   ```
5. **The resident desktop.** Use the usual `cargo xtask build vaio`, `cargo xtask install vaio` and
   `cargo xtask run vaio`. On an installed D: system this stages the ordinary boot image as a trial;
   it does not need an XP boot to use the camera. `SONYMCAP.DAT` stays on this machine's C:.
   In the launcher, open Camera. Check that the preview follows a change in the scene, the tray shows
   camera activity, and closing the app switches it off. Reopen it, then close it and run
   `initctl restart mb86393d`; opening Camera again must give a new live picture. Photobooth uses the
   same service. These are the end-to-end picture and restart checks, not claims of hardware passes.

Stages 2 to 4 have filedisk's line as the desktop's will be: D:'s data.img and boot.img served (partition 5) and
`C:\WINDOWS\system32\drivers\SONYMCAP.DAT` copied (partition 1), all through atad and filedisk without
`%writable`, so nothing is written. filedisk refuses to read anything from a volume Windows left hibernated or dirty,
and says so.

### The resident camera service

The VAIO image includes `mb86393d`; the VM does not. In `desktop/oscar/platforms/vaio.toml`, `copy3` gives
only the microcode to the driver, while `view4` still serves the paged boot image. acpid alone owns the SPIC
ports. The launcher brokers `camera` and `camera/status`, the tray only `camera/status`; neither gets PCI,
SPIC or a C: handle. Only a client starting capture powers the camera module. A missing, dirty or differently
versioned C: file cannot authorize a substitute image: the driver refuses to start the stream.

## Risks and what isn't known

- **No capture proven on the hardware yet.** Every register value is XP's, but the order of the driver's own waits and its
  reading of XP's code could be wrong somewhere. The kits go one step at a time for that reason.
- **The byte order** (YUY2 or UYVY) isn't proven. Stage 3 measures each byte lane and says which looks like luma;
  `%order=uyvy` swaps them.
- **Rate and size.** 30 Hz is nominal. The raw modes' sizes (320x240 and 640x480) come from XP's tables, not from a
  stream.
- **Line 9 load.** At 30 frames a second, a 320x240 capture finishes a 64 KB transfer about 70 times a second, and
  640x480 about 280 times a second. Each is an interrupt on the line every PCI function shares. The 640x480
  conversion to NV12 costs the TM5800 time too. Stage 3 and the vitals line measure both.
- **The DMA engine's bits.** XP's values are copied exactly; what each bit means is a guess. Like XP, the driver
  keeps one transfer under way at a time, but it alternates two chunks so that one is converted while the other
  fills.
- **The busy flag (0xe0880)** is handled as XP handles it, including a failed read counting as zero, and it is read
  only to take the mailbox. Stage 2c confirmed that a read takes it. The command path is shared by the kits and the service; only stage 2c does the extra two-read probe.
- **The module.** It may be slow to say ready (XP allows 10 s). The Camera app gives a start 8 s, and the whole start
  (microcode, firmware, module) is measured in stage 3 (`capturing ... after N ms`).
- **The microcode** is pinned by SHA-256 to 2.1.9.4181's. Another driver version's file is refused, and its hash is
  logged.
- **The disk.** filedisk must find XP's volume clean. A hibernated or dirty C: means no camera until Windows has
  been shut down properly, and filedisk's line says so.
- **A warm start from XP.** XP's driver may leave the chip running. Every run of mb86393d first holds it in reset
  with bus mastering off.
- **External video** was not tested. The SAA7115 responded to the XP ID procedure at 0x42; do not infer its other registers from the SAA7114 datasheet [D].
- **Not measured from XP.** A read-only DrossProbe pass over the chip's registers while XP streams was considered
  and left out: reading the status register may clear it under XP's own driver. The kits measure the same things
  from Dross.
