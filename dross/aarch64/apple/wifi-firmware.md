# Host Wi-Fi candidate extraction

Run on pinkerton without hallow, a hardware lease or administrator access:

```sh
python3 dross/aarch64/apple/wifi-firmware.py \
  --work target/apple-m2/wifi-firmware/extract-N \
  --out /Users/fairfieldt/dev/dross/results/apple-m2/20261110-preflight/wifi-firmware-source/extract-N
```

Both directories must be new. The tool retrieves only the BaseSystem member
of Apple's public macOS 13.5 `22G74` IPSW, using HTTP byte ranges. It binds
the whole archive's size, exact BuildManifest SHA256, every J413 BaseSystem
identity, ZIP central/local sizes including ZIP64, ZIP CRC and Apple's
SHA384 of the complete 1,815,115,416-byte image. The compressed member is
651,410,105 bytes; the whole 12.9 GB IPSW is not downloaded. Decompression
has bounded chunks and a fixed admitted output size. Each ZIP metadata read
is capped at 64 MiB before the cache can accumulate blocks, with separate
128 MiB cumulative read and download budgets. These bounds exclude the
separate streamed BaseSystem payload.

The image is attached with `hdiutil -readonly -nobrowse -noautoopen` at a
task-owned mountpoint. The Wi-Fi source is `/usr/share/firmware/wifi`, the
same recovery-image location used by the pinned Asahi installer. The tool
records all BCM4387 source file lengths/hashes, then invokes the exact
`WiFiFWCollection` implementation from installer revision
`e93743d52178b3e26e428fa05174ef549abf30cb`. All seven fetched source files
have exact length caps before reading or hashing and fixed SHA256 checks
before import.

The upstream preprocessor normalizes NVRAM whitespace and prunes identical
variants. Output includes every generated BCM4387 candidate; it does not
select hallow's module, antenna or final filenames. Root must separately
admit the actual board/OTP, matching firmware/calibration/regulatory set and
transport safety before loading anything or allowing RF. Source pruning is
not hardware identification or firmware execution proof.

Every run records its source hash, public input, read-only attach command,
candidate provenance and cleanup in the primary results directory. Cleanup
uses only `hdiutil` entries belonging to the exact owned image. It detaches
without force, confirms the image is absent, then deletes its backing file
and downloaded installer code. If detach state is uncertain, the backing
file remains and the failure is recorded. A failed mount does not request
credentials or change disks. Rebuildable candidates stay under the task's
`target/` only while root actively consumes them.

The first actual run is recorded in
`results/apple-m2/20261110-preflight/wifi-firmware-source/extract-2/`.
It verified the Apple image, observed a successful read-only mount/detach,
inventoried 435 BCM4387 files, and generated 20 candidates totaling
8,103,859 bytes. The five board families each have code, NVRAM, CLM and
transmit-capability candidates. No firmware was selected, loaded or run.
The image and vendor source were deleted after detachment. The earlier
metadata-only attempt refused ZIP64 placeholders before downloading the
member; its evidence is retained separately.

`test-wifi-firmware.py` checks bounded decompression and every length/CRC/
digest failure, ZIP64/local-header identity, exact HTTP range admission,
J413 manifest consistency, output paths and owned-image detach selection.
It also rejects oversized source responses before hashing/writing and uses
the actual ZIP parser to prove that an oversized central-directory read
never reaches the cache backend. Cumulative budgets survive seeks. These
CPU tests do not download data, mount images or access hardware.
