# Native FU740 microSD storage

`rv-storage` drives the Unmatched microSD slot through FU740 QSPI2 at
`0x10050000`. It does not access the QSPI flash controllers. It uses polled,
single-byte PIO with no DMA or PLIC binding. `Spi` owns and unmaps its MMIO;
`Card::stop` disables interrupts, deselects the card, drains the one possible
in-flight byte under a deadline, and restores the saved controller registers.
There is no unbounded response, token, card-busy, or controller-FIFO wait.
An error faults the card until teardown instead of retrying an uncertain write.

The platform supplies these bootstrap entries:

```
resource/spi0   exclusive MMIO resource handle
spi0           0x10050000 0x1000
spi0-hz        current SPI input/bus clock in Hz, decimal
```

The clock must describe the current PRCI configuration; the driver does not
change PRCI. Initialization clocks the card at at most 400 kHz, enables command
and data CRC checks, decodes CSD v1/v2 capacity, and then uses at most the DT's
20 MHz. It supports SD/SDSC and SDHC/SDXC cards in SPI mode. MMC, SDIO, SDUC,
bit-shifted response recovery and hotplug are absent. A block request of more than
one block is one CMD18 or CMD25, always ended under its deadline.

Without a `block` channel, the binary reports geometry, reads block zero, prints
its CRC/signature, and stops. With `block`, it serves the existing fsd block
protocol: INFO=0, READ=1, WRITE=2, FLUSH=3. INFO transfers a 64 KiB shared CPU
buffer and 512-byte block geometry. READ/WRITE have a u64 LBA and u32 count;
all requests must fit that buffer and the delegated range. Each write waits for
card programming and checks CMD13 before success; FLUSH checks status again.

Storage is read-only by default. `write-start` and `write-count` explicitly allow
writes only inside that physical block interval. Optional `block-start` and
`block-count` independently restrict the range visible through the channel;
requests use LBAs relative to that view. Both pairs must be supplied together.
The driver never discovers or accesses host disks.

The card holds the board's SPL, U-Boot and DTB, so `Card` also enforces a boundary
it reads from the card itself (`gpt.rs`). No write can be enabled until the GPT has
checked out, with its CRCs, and partitions 1, 2 and 3 (`mmc 0:3`) exist. A range or
write is then refused unless it is wholly above partition 3 and below the backup
table. A write range cannot widen this. LBA 62000000..62199999 is refused too: it holds
the network boot's chainloaded U-Boot, which that agent writes by its own path.

`block::Device` and `native::BlockService` are independent of the card: any driver
with whole-block read, write and flush can serve fsd with them. BlockService answers
through the shared block server (dross_rt::protocol::block): GENERATION numbered with
the run (`BlockService::of_run`, Service::generation), RESET, and ESTALE until INFO.

A platform launcher can wire `rv-storage @disk=block` to the existing
`fsd @disk=block @files=files` and pass a file capability to a client. fsd remains
read-only unless explicitly started with `writable=1`. The kernel/platform
launcher owns grants and service process startup; this crate does not add a
kernel block or filesystem implementation.

Build and protocol checks:

```
cargo build --release --target riscv64gc-unknown-none-elf -p rv-storage -p fsd
cargo test -p rv-storage --lib --no-default-features --target aarch64-apple-darwin
```

The scripted bus tests cover initialization and geometry, published CRC vectors,
read CRC failure, permission/range checks before I/O, firmware refusal, missing
responses/tokens, post-error transport exclusion, write busy/status completion,
multiblock stops and clean stop.

`rv-sd-dump` (`DROSS_RV_SD_DUMP`) reads the table and firmware over UART and never
enables a write; `rv64/sd-archive.py` rebuilds images from its transcripts and compares
CRCs. `rv-sd-bench` (`DROSS_RV_SD_BENCH=START:COUNT`) proves refusal on the real card
and times raw transfers. [`rv-sd-fs`](../rv-sd-fs/README.md) is the filesystem acceptance.

Register and protocol references:

- SiFive FU740-C000 manual, chapter 19 (SPI instances, registers and CS behavior).
- [Linux SiFive SPI driver](https://github.com/torvalds/linux/blob/master/drivers/spi/spi-sifive.c).
- [Linux MMC SPI driver](https://github.com/torvalds/linux/blob/master/drivers/mmc/host/mmc_spi.c).
- [SD Association simplified specifications](https://www.sdcard.org/downloads/pls/).

`rv-file-probe` is a native acceptance client. Install `/storage-probe.txt` in a
disposable ext4 volume with exact contents `Dross native storage\n` (one trailing
newline). It reads the file through `dross_rt::protocol::filesystem`, checks size
and content, and reports `PASS` through its `report` channel.

`probe::FileProbe::launch(account, fsd_elf, probe_elf, partition)` spawns read-only
fsd and that client. The returned `block()` endpoint must be bound and serviced
by the caller's USB or SD driver. `poll()` returns `Waiting` or `Passed`; mount
and client failures are errors. After success, call `request_stop()` and keep
servicing block requests until `poll_stopped()` returns true. Then
`finish_nonblocking()` releases its channels and process handles. The caller
must put an overall deadline around both loops. Do not wait synchronously for
fsd while leaving its block channel unserved. The helper supplies no PCI, MMIO,
DMA, or interrupt capabilities to either child.
