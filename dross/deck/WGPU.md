# wgpu on the LCD Deck

Physical wgpu acceptance is pending. The 2026-11-07 finite boots returned to
SteamOS before the fixture could be observed over native SSH. An unmodified,
hash-identical boot99 control also failed, with camera evidence of AP startup
errors before graphics initialization. A fresh 7d8a619d platform image builds,
but has not yet been tested. These results establish a platform boot blocker,
not a Deck wgpu pass. The Deck is cleanly shut down with the charger on and
its original EFI settings restored; a physical Power press is needed before
the next finite test. See `results/wgpu-multigpu-20261107/deck/`.

The native wgpu fixture uses the existing Van Gogh gpud/RADV path, selects
PCI bus 4, and forwards `rotation=90` to GPU windowd. The window is in logical
landscape coordinates; windowd rotates only its final presentation into the
800x1280 firmware panel. Drawing and native Memory import use the same wgpu
implementation as the D700 prototype.

`build-wgpu.py` builds a finite, RAM-root check image. It accepts a retained
Deck desktop EFI and its manifest as the source of captured firmware, pinned
Mesa packages, native network service, and development SSH identity. It verifies
the image and every embedded component before use. It builds fresh native core
modules from the current source and accepts explicit matching wgpu, gpud,
windowd and preload artifacts. It does not stage USB, select a boot, mount the
Deck's internal storage, or install a normal desktop application.

```sh
python3 dross/deck/build-wgpu.py \
  --base-image /path/to/retained/DROSS.EFI \
  --base-manifest /path/to/retained/manifest.json \
  --wgpu-bin-dir /path/to/matching/wgpu/bin \
  --windowd /path/to/oscar-windowd-gpu \
  --gpud /path/to/gpud \
  --preload /path/to/libgpud_drm.so \
  --out /path/to/private/output
```

Keep the output private: its RAM root contains the dedicated development SSH
host key inherited from the base image. Supply a disk-free Ethernet check
image, with the dock's reserved address. Wi-Fi credentials, writable data mounts
and a resident desktop are unnecessary for this fixture.

The image starts the existing watchdog feeder with a finite 90-second lifetime,
then launches `oscar-wgpurun` with the real Mesa environment. Its checks cover
96 offscreen frames, three device lifetimes, native shared Memory, frame
acknowledgements, odd-width/portrait resize, close and firmware display restore.
It leaves logs reachable over the base image's development SSH for fifteen
seconds and then reboots to SteamOS. A missing or stopped feeder leaves the
loader's existing 120-second recovery timer to expire.

All physical work, including SteamOS identity checks and USB staging, requires
an exclusive gpuq `deck` controller lease and the existing `lockf /tmp/deck.lock`.
Follow [hardware and recovery](README.md#hardware-and-recovery): identify the
Cruzer by serial/UUID, use one-shot BootNext, preserve BootOrder and restore any
temporary EFI file/entry before release. Never write the internal NVMe or
unplug the dock while Oscar runs.

Exact source, input manifests, build logs and physical acceptance belong under
`results/wgpu-multigpu-20261107/deck/`, outside the branch. No performance or
suspend/resume claim follows from these correctness checks.
