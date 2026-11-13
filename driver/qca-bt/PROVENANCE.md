# Source provenance

This crate follows Linux v6.12, commit `adc218676eef25575469234709c2d87185ca223a`, under
GPL-2.0-only. `UPSTREAM.json` pins each file with its URL, size and SHA-256:

- [`drivers/bluetooth/btqca.c`](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/drivers/bluetooth/btqca.c)
- [`drivers/bluetooth/btqca.h`](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/drivers/bluetooth/btqca.h)
- [`drivers/bluetooth/hci_qca.c`](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/drivers/bluetooth/hci_qca.c)

The plan is `dross/phone/plans/bluetooth.md` (sections 4, 6, 7 and 11).

## Mapping

| Rust | Linux v6.12 |
|---|---|
| `h4::Receiver` | `h4_recv_buf` with `qca_recv_pkts`: ACL, SCO and event packets; `0xFE`, `0xFD`, `0xFC` as one-byte packets between packets |
| `ibs::Ibs::enqueue` | `qca_enqueue` with IBS enabled, and `qca_wq_awake_device` |
| `ibs::Ibs::received` | `device_want_to_wakeup` (with `qca_wq_awake_rx`), `device_want_to_sleep`, `device_woke_up` |
| `ibs::Ibs::poll` | `hci_ibs_wake_retrans_timeout` (100 ms), `hci_ibs_tx_idle_timeout` (2 s) |
| `link::Link` | `txq`, `tx_wait_q`, `qca_flush`; `set_ibs` is `QCA_IBS_DISABLED` |
| `startup` power pulses | `qca_regulator_init`, `qca_send_power_pulse` (with its `serdev_device_write_flush`: `Port::flush_tx`), `qca_port_reopen` |
| `vendor::SocVersion::parse` | `qca_read_soc_version` for SoCs before WCN3991 |
| `vendor::SocVersion::file_names` | `get_soc_ver` and the WCN3990 names in `qca_uart_setup` |
| `vendor::baud_frame`, `startup` baud states | `qca_set_baudrate`, `qca_set_speed(QCA_OPER_SPEED)`, `qca_recv_event` with `QCA_DROP_VENDOR_EVENT` |
| `tlv::PatchHeader::parse` | `qca_tlv_check_data`, `TLV_TYPE_PATCH` |
| `tlv::edit_nvm` | `qca_tlv_check_data`, `TLV_TYPE_NVM`, SoCs before WCN3991 |
| `tlv::segments`, `vendor::segment_params`, `vendor::parse_segment_reply` | `qca_download_firmware`, `qca_tlv_send_segment` |
| `startup::Startup` | `qca_setup` and `qca_uart_setup` for WCN3990 |
| `startup::Shutdown` | `qca_power_off`, `qca_send_pre_shutdown_cmd`, `qca_power_shutdown` |

## Where Dross differs

- A transmitter-empty wait that passes 100 ms is an error during start-up. Linux carries on after
  `serdev_device_wait_until_sent` times out. Shutdown carries on, as Linux does.
- `tlv::check_patch` checks the TLV type (1), the download mode (0-3), the product id, the ROM
  build against the controller's ROM version and, if configured, the patch version. Linux checks
  only the length and logs the rest.
- A segment reply with a non-zero result is an error. Linux logs it and carries on.
- Both files are checked, and the NVM file edited, before the baud switch. Linux checks each just
  before its own download, so a bad NVM file fails after the patch has been sent.
- Linux turns flow control back on right after each power pulse has left, before its wait
  (`qca_send_power_pulse`). The fixed line states have no 2400-with-flow state, so during the
  settle after `0xC0` Dross runs 115200 with flow (no byte is sent then; RTS asserted as in
  Linux). Shutdown's power-off pulse is still followed by no line change. For the baud switch
  Linux sets the new rate and then turns flow control on; Dross does both in one line change.
- Linux's waits of 1-10 ms are fixed here at the upper end: 10 ms after the power-off pulse and
  after the pre-shutdown command. The wait after the baud command has left is
  `Config::baud_settle_us`, 1000-10000 us, default 10000: Linux's `usleep_range` is an hrtimer
  programmed for its upper end, which ends earlier only if another interrupt runs the timer queue
  first (`kernel/time/timer.c:2802-2814`, `hrtimer.c:527`, `:1752`). The start-up reads the port
  during that wait, as Linux's receive path runs then with `QCA_DROP_VENDOR_EVENT` already set:
  a vendor event arriving before the line change completes the wait.
- Linux's three power-on retries, firmware fallbacks (`-ENOENT`, ROM firmware), the injected
  Command Complete after a download without replies, address checks and memory dumps are not
  here. The caller decides whether to retry.

## Source comparison

`tools/check-source.py` checks the pinned files against `UPSTREAM.json`, compiles `btqca.c`
whole with small kernel shims, and extracts from `hci_qca.c` the IBS state, the IBS functions,
`qca_get_baudrate_value` and the `qca_set_baudrate` frame. `tools/source_fixture.c` builds
synthetic patch and NVM files with the `btqca.h` structures and runs:

- `qca_uart_setup` for WCN3990 on ten file sets: download modes 0-3, a patch of exactly three
  segments, an NVM file needing all three edits and one already edited, an enclosing type 4 header,
  an inner type 3 set, a two-segment NVM file, the WCN3991 SoC id, ROM `0x0200`;
- the same with nine length errors (short patch, short NVM file, a tag past its set, a set
  shorter than a tag header, tags 2, 17 and 27 with the wrong size);
- `qca_read_soc_version` on seven replies; `qca_send_pre_shutdown_cmd`;
- the IBS functions on a script of packets and controller sleep bytes, with timers and an
  ordered work queue.

`examples/source-vectors.rs` recomputes every line: the file sets with this crate's builders, the
`qca_uart_setup` command stream with `tlv` and `vendor` in Linux's order, the same stream as the
fake controller heard it from `Startup`, the version results, the pre-shutdown command from
`Shutdown`, and the IBS trace through `Link`. All 273 lines match.

Not compared with Linux: the H4 receiver (`h4_recv_buf` lives in `hci_h4.c`, not pinned), the
power-pulse and baud-switch ordering (serdev calls; checked against the fake and read from
`hci_qca.c`), and timings.

## Unconfirmed

- What this phone's controller answers to the version query. The fake's SoC id `0x40010214` is a
  placeholder; product `0x0a`, ROM `0x0201` and patch `0x0002` come from the `crbtfw21.tlv` header
  the plan records. Whether the patch's ROM build always equals the controller's ROM version is
  inferred from the file names, not seen.
- The baud reply's contents (Linux only waits for any vendor event), whether the controller's
  answers during start-up come behind in-band sleep wakes, and the controller's sleep timing are
  the fake's choices.
- How the real patch's `type_len` length relates to the file size; the fake uses it to find the
  last segment, Dross does not check it.

## Validate

From the repository root:

```sh
python3 driver/qca-bt/tools/fetch-reference.py --out driver/qca-bt/target/linux
python3 driver/qca-bt/tools/check-source.py \
  --reference driver/qca-bt/target/linux --out driver/qca-bt/target/source-vectors
cargo run --manifest-path driver/qca-bt/Cargo.toml --offline --features fake \
  --example source-vectors -- driver/qca-bt/target/source-vectors/vectors.txt
cargo test --manifest-path driver/qca-bt/Cargo.toml --offline
cargo build --release --manifest-path driver/qca-bt/Cargo.toml --offline --target aarch64-unknown-none
```
