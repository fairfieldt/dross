# NVMe driver

`nvmed` drives one NVMe controller and serves its first active namespace on the block protocol `usbd` and `virtiod` serve,
so `fsd` mounts on it: INFO=0, READ=1, WRITE=2, FLUSH=3, through a shared 1 MiB window the controller reads and writes
directly. It runs one queue pair with one command outstanding, which is all a one-request-at-a-time protocol can use.

It is read-only unless started with `%writable=1`. Nothing starts it by itself. **Don't add it to the Deck's `init.conf`: the
Deck's NVMe drive holds SteamOS.**

```
channel disk
native nvmed @disk=block %writable=1
native fsd @disk=block @files=files %writable=1
```

It takes the first function of class 010802 from the `pci` channel.

| | x86 | RV64 |
| --- | --- | --- |
| PCI | `pcid` | `rv-nvme` or the desktop's function broker |
| DMA | IOMMU domain | explicit coherent physical DMA ([DMA.md](../../rv64/DMA.md)), no isolation |
| Completions | MSI-X, checked every 10 ms anyway | MSI-X through the shared FU740 receiver; polling when no route is available |

The FU740 broker programs entry 0 of the controller's MSI-X table with the address and data returned by
`PciBroker::msi_vector`. Other entries stay masked while the route is active. USB and the GPU can hold other routes in the
same receiver. QEMU virt does not provide this FU740 delivery path, so its RV64 tests use polling.

On the Intel 600p, two boots each read 512 MiB on the final driver code. Polling took 1.388 s and MSI-X took 1.422 s
(2.4% longer). Scheduler-accounted CPU during the read loop fell from 1.403 s to 0.120 s (91.5% less), with 4,114 completion
notifications in each interrupt boot. All four boots restored IRQ routes and returned the child account to zero. This measures
CPU work during the block-service workload, not power or idle interrupt cost. Source, exact image hashes and per-boot results:
`results/rv64-followup-1881/nvme-final-measurements.json`. Desktop IRQ delivery remains unproven; QEMU falls back to polling.

## Failure

Every wait has a deadline: 30 s for an I/O command, 10 s for an admin command, CAP.TO for the controller's ready bit, RTD3E
(10 s if unset, 60 s at most) for shutdown. Each wait also watches CSTS.

- A command that fails (status field non-zero): `-5` for that request. The controller stays up.
- A timeout, CSTS.CFS, all-ones registers or a completion for another command: the controller is disabled at once and stays
  failed. Every later request gets `-5`. There's no reset and retry, because a write it may still have been doing can't be
  told apart from one that never happened.
- Bad requests get `-22` and writes to a read-only namespace or client `-30`, before the controller sees them.

## Teardown

When the client goes, `nvmed` deletes the I/O queues, asks for a normal shutdown, clears CC.EN and waits for CSTS.RDY to fall,
then turns bus mastering off and reads it back. Only if RDY read back clear from a function that still answers, and bus mastering
read back off, does it reclaim DMA memory. Otherwise it leaves the memory with the kernel until reboot and exits non-zero.

Under `rv-nvme` the supervisor also clears the function's command bits after `nvmed` exits, then checks that the children's
account has emptied. The broker disables bus mastering, masks MSI-X, restores the saved table and control register,
and checks readback before releasing the shared route. Failed teardown retains the mapping and route rather than freeing
memory still reachable by interrupts.

## Limits

One namespace, no metadata, blocks of 512 to 4096 bytes, 4 KiB controller pages, no hotplug. On RV64 the supervisor's NVMe
function must already have a BAR from firmware (`pci enum` in U-Boot) or be on QEMU's unassigned host. `rv-nvme` runs as a
standalone image, and in the desktop under `rv-desktop`, which owns PCI through `rv-gpu`: see
[`rv64/DESKTOP.md`](../../rv64/DESKTOP.md).

## Tests

```sh
cargo test -p nvmed --lib --target aarch64-apple-darwin
cargo test -p pcid --lib port --target aarch64-apple-darwin
user/nvmed/test-qemu.py build target/nvme-test
rsync -a target/nvme-test user/nvmed/test-qemu.py voyage.tdf.sh:/storage/work/NAME/
ssh voyage.tdf.sh 'cd /storage/work/NAME && PATH=$PATH:/sbin ./test-qemu.py run nvme-test logs'
```

The host tests run the controller code against a simulated controller that follows the queues and PRPs through real memory and
fails on request. They cover what QEMU can't do: CFS during a command, a function that goes away, a controller that won't come
down, a controller that never becomes ready, a completion with the wrong identifier.

`test-qemu.py` boots x86 under KVM with an Intel IOMMU and RV64 virt under TCG, on QEMU's NVMe model:

| Case | What it shows |
| --- | --- |
| `files-write`, `files-verify` | ext4 through `fsd`: a 3 MiB file rewritten in place, a rename, sync; next boot it's all there, then removed; `e2fsck -fn` and `debugfs` from outside after each boot |
| `block` | transfer shapes for each PRP layout, MDTS splitting, refusals, a read and a write that fail once (blkdebug), contents checked from outside |
| `hang` | a throttled write outlasts the 30 s deadline; `-5`, stays failed, stop still proves quiescence |
| `files-fail` | every write fails: errors reach the client, no hang, clean stop |
| `read-only` | reads pass, writes refused, the disk's hash is unchanged |
| `raw` | shapes at both ends of the disk and timed transfers |
| `install`, `installed-*` (RV64) | what the board does, since nothing formats a drive there: a filesystem written from inside, then used through `fsd` |
| `absent` | no controller: `nvmed` says so and exits; `rv-nvme` reports PCI and passes |

## On the board

`./rv64/build.sh rv-nvme` builds `target/dross-rv64-rv-nvme.Image`, which only reads. It reports each PCI function and each
bridge's link and slot state whether or not a drive is present, and needs no drive to pass.
`DROSS_RV_NVME_MODE=raw|install|files` with `DROSS_RV_NVME_FIXTURE=EXT4IMAGE` for `install` build the ones that overwrite
the disk, as do `speed` and `files-speed`, which time transfers past and on the installed filesystem. `rv-nvme` refuses those on the FU740 for anything but `ERASABLE`, the one drive whose owner has said so, and refuses the
modes that need QEMU's failure injection.

Apple ANS2 is a separate transport. [The passive layer and native ownership design](ANS.md) do not activate a hardware executor.
