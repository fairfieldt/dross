# J413 speaker transport plan

Source: Asahi Linux `6ba0637d` `sound/soc/apple/{mca,macaudio}.c`,
`drivers/dma/apple-admac.c`, `drivers/clk/clk-apple-nco.c`, `t8112.dtsi`,
`t8112-pmgr.dtsi`, `t8112-j413.dts`. Bring the transport up with AP88 **low**:
every amplifier is in hardware shutdown, so clocks and DMA carry no acoustic
risk and can be verified by ADMAC period reports alone. Then combine it with
the [muted-init window](PROTECTION.md#muted-init-window).

## Speaker route

| Piece | Binding |
| --- | --- |
| FE | MCA cluster 1 (`0x238404000`), secondary FE, bclk ratio 256 = 8 slots × 32 bits |
| Clock | NCO channel 1 (`0x23b048000`), 48 kHz × 256 = 12.288 MHz |
| BE | ports of clusters 0 and 1: `PORT_DATA_SEL`(0x608) = TXA(1) = `1 << 2`, `PORT_CLOCK_SEL`(0x604) = `2 << 8`, `PORT_ENABLES`(0x600) |= clocks `0x6` and TX data `0x8` |
| TDM masks | cluster-0 port: left amps, cluster-1 port: right amps; amp idle masks `0xf0f0`/`0x0f0f` |
| DMA | ADMAC channel 4 (`tx1a`), 32-bit words, frame window 4 words, SRAM carveout 2048 bytes |
| DMA adapter | switch `0x238300000 + 0x8000 × 1`: NCHANS min(ch,4)<<20, TX/RX NCHANS 2, pad 0 |
| IOMMU | SIO DART `0x235004000` stream 2, fault IRQ 769; ADMAC IRQ output 1 = AIC 760 |
| Power | `audio_p` 0x218, `sio_adma` 0x2a8 (parents spi_p, audio_p), `mca1` 0x2c8 (externally clocked: enable NCO first) |

## Start order (Linux)

1. NCO channel 1 rate (`nco.rs`), then enable.
2. Power `mca1`; `SYNCGEN_MCLK_SEL`(0x104) = 2, `SYNCGEN_STATUS`(0x100) |= 1,
   `STATUS`(0x0) |= MCLK_EN; `SYNCGEN_HI/LO_PERIOD` = 127/127, `MCLK_CONF` = 1<<8.
3. TX SERDES (cluster+0x300): CONF(+4) NCHANS 7, WIDTH 32 (0x100), SYNC_SEL 2,
   UNK1-3; SLOTMASK (+0xc..+0x18) = ffffffff, ~crop(mask), ffffffff, ~mask.
4. BE port routing on clusters 0 and 1 (table above).
5. ADMAC: carveout, BUS_WIDTH, FIFOCTL limit 0xc0/threshold 0x60, reset
   rings, up to four descriptors (addr lo, addr hi, length, NOTIFY 1<<16).
6. Early trigger: SYNC_SEL 0→7, SERDES RST, 50 µs, SYNC_SEL 0→2, 100 µs.
7. `TX_START` = 1 << (4/2); SERDES EN. Reports: four words per period from
   `REPORT_READ`. Stop: SERDES EN clear, `TX_STOP`, keep clocks until codecs mute.

## Kernel authority still needed

- A playback capsule issued only when the boot's init.conf asks for it:
  writable ADMAC/MCA/switch/NCO windows, the ADMAC IRQ and a SocDma group for
  SIO DART stream 2. It must be created before the SID2 deny capsule, which
  otherwise reserves the whole SIO DART on every J413 boot.
- PMGR selectors for the `sio_adma` and `mca1` closures for the audio client.
