# ext4 on the Unmatched microSD, through fsd

The card is the board's boot medium. `rv-sd-fs` writes only the block range fixed at build, and `Card` refuses
that range unless it lies above the firmware partitions (`rv-storage`'s `gpt.rs`), wherever it was asked for.
Use unallocated space past the last partition.

Each boot is a separate build. `DROSS_RV_SD_RANGE=START:COUNT` is required.

| Variable | Effect |
| --- | --- |
| `DROSS_RV_FIXTURE` | ext4 image the size of the range, with 4096-byte blocks and `/storage-probe.txt` |
| `DROSS_RV_SD_INSTALL=1` | zero the range, write the fixture, read it back. Leave unset on later boots |
| `DROSS_RV_SD_EXPECT=N` | the count the client must find in `/boots.txt`; it stores N+1 |
| `DROSS_RV_SD_LARGE=BYTES` | write, sync and read back `/large.bin`, timing them. Without it, a boot that finds the last boot's `/large.bin` reads and checks it |

```sh
mkfs.ext4 -q -b 4096 -O ^orphan_file,^metadata_csum_seed -E lazy_itable_init=0,lazy_journal_init=0 -d TREE IMAGE 16M
DROSS_RV_FIXTURE=IMAGE DROSS_RV_SD_RANGE=20971520:32768 DROSS_RV_SD_INSTALL=1 DROSS_RV_SD_LARGE=4194304 ./rv64/build.sh rv-sd-fs
```

A pass needs `rv-sd-fs: filesystem read and write, children exited, SPI stopped PASS`: the client passed, fsd
exited 0 after unmounting, and the child account was reclaimed.
