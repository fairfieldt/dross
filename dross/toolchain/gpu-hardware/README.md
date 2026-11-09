# Native gpud hardware acceptance

Experimental, isolated from the desktop launcher. The client/supervisor launches the native gpud ELF, prints its exact loaded-image hash and source identity, connects through the existing native channel contract, and checks 32 Tahiti SDMA writes through mapped Memory buffers and fences. It unmaps/frees the buffers, closes its client connection, requests a drained shutdown and requires a normal driver exit.

Native shutdown joins the interrupt worker, runs IP hardware teardown, disables and reads back PCI bus mastering, waits for PCIe Transactions Pending to clear, then releases the remaining C DMA allocations. A failed gate retains the epoch and backing. The fixture never calls process-kill on the driver. Only a successful fixture requests the normal system return after an 80-second controller observation window. Errors remain parked with `GPU_CUSTODY_RETAINED`; the prepared controller must retain custody on uncertainty rather than resetting or retrying blindly.

`--cpu-control` builds a separate finite CPU control through the same image/launch path. It runs the imported GMC checks and the actual C firmware-loader callback against delegated Memory, without opening PCI/GPU hardware. This control must pass before the first serving run.

The image is built through `cargo xtask image native-gpu --out RESULTS -- ...`. Builder arguments are `--runtime-image EFI --runtime-sha256 SHA256 --firmware DIRECTORY`, optionally `--cpu-control`. It hash-checks the retained production runtime, reuses its unchanged Ethernet/network/SSH components, rebuilds this checkout's kernel/init/pcid/unixd and the native test binaries, and records the imported runtime identity. Firmware and VFCT are explicit native Memory grants. unixd supplies only the existing SSH controller path; gpud is a native process and its firmware callback does not use unixd files.

The builder targets Enlight's audited Mac PCI layout and existing `192.168.0.252` test address. Prepare and run with the existing `enlight-boot-current` profile through `stability/run_manifest.py` and `run_prepared.py`, using required log markers for the chosen CPU or GPU gate. That workflow owns gpuq, temporary staging, finite observation and exact return/restoration. This script does not install, reboot, write firmware or replace user data.

A built image, successful CPU control or a shader compiler check is not hardware serving or native Mesa rendering. Physical gates and measurements belong in the retained results, separately for each milestone.
