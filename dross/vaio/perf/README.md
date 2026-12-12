# Responsiveness on the VAIO: measurements

Branch `port/vaio-perf`. The goal is a desktop that feels immediate on the PCG-C1MSX (TM5800 at 867 MHz, 112 MB,
Mobility M6 on PCI, PIO disk). These tools measure first; the optimisation lanes (radeon-accel, pixels16, reclaim,
shared-toolkit, era, slim) are judged by them.

## 1. The damage copy's cost (`copy_cost.py`)

windowd composes each frame on the CPU into a canvas in RAM and then copies every damaged pixel into the display with
`write_volatile` (`Display::present_damage`). `oscar-copy-cost` runs that same function (`windowd::cost::copy`) for
four damage shapes: the whole 1280x600 screen, one text line (1280x16), one row (1280x1) and one cell (8x16), and the
same rows with `copy_nonoverlapping` beside it, so the memory's cost and the loop's cost separate. Targets:

| target | what it is |
|---|---|
| `vram` | the RV100/M6's video memory, 4 MiB in, through pcid, mapped as radeond maps the surface windowd draws into on the VAIO's desktop: device memory, so PCD\|PWT, uncached (the TM5800 has no MTRRs or PAT) |
| `scanout` | radeond's surface itself, taken over the scanout channel as windowd takes it (vaio-vm kit only), plus the PRESENT round trip windowd waits for after each frame |
| `display` | the firmware's framebuffer as the kernel hands it to a session: `Kind::Display`, which i586 paging maps **cacheable** |
| `memory` | ordinary RAM: the CPU's own copy speed |

On vaio-vm (KVM on voyage):

```sh
python3 vaio/perf/copy_cost.py vm      # builds on this Mac, boots on voyage, writes ~/dev/dross/results/vaio-perf-SHA-copy-cost-vm/
```

On the machine (nobody needs to be there; the camera reads the summary off the console):

```sh
python3 vaio/perf/copy_cost.py build
python3 vaio/xp.py boot target/i586/copy-cost.kernel target/i586/copy-cost.bundle --args end-hold=120 --watchdog-minutes 5
python3 vaio/screen.py snap            # within 120 s of the run's end: the six summary lines
```

The summary is one line per target and damage: windowd's loop (median ms), row copies (median ms), the loop's MB/s
and its first round (ms; Code Morphing translates code the first times it runs). `copy_cost.py parse LOG --out DIR`
makes the same tables from any log with `copy-cost:` lines.

vaio-vm results at c7245c6c2 (`results/vaio-perf-c7245c6c267c-copy-cost-vm`, the same kit booted by GRUB:
`results/vaio-perf-c7245c6c267c-copy-cost-machine-kit-qemu`), medians:

| target | whole screen 1280x600 | one text line 1280x16 | one cell 8x16 |
|---|---:|---:|---:|
| scanout / vram (uncached), windowd's loop | 90.8 ms (33 MB/s) | 2.34 ms | 0.013 ms |
| scanout / vram (uncached), row copies | 87.4 ms | 2.23 ms | 0.013 ms |
| memory, windowd's loop | 0.92 ms | 0.025 ms | 0.001 ms |
| memory, row copies | 0.17 ms | 0.005 ms | 0.000 ms |
| PRESENT round trip to radeond | 0.005 ms | | |

What these say, and what they don't: under KVM on voyage, the guest's uncached mapping stays uncached on host memory,
so each 4-byte store into the display costs about 115 ns, 100 times the cached copy, whichever loop does it. That is
the VM, not the machine: the M6 sits behind 33 MHz PCI, and only the machine's run gives its number. The cacheable
`display` mapping runs at memory speed in the VM; on the machine it would show what a cacheable mapping of video memory
gives, which is not what the desktop uses.
