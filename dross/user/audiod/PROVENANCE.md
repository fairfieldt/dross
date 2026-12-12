# Audio sources

The Rust driver and native protocol are new MIT-licensed code in this repository. No Linux or QEMU driver source is compiled or linked into audiod.

The controller registers, ring layouts, reset sequence, PCM format, codec verbs and widget parameters follow the [Intel High Definition Audio Specification 1.0a](https://www.intel.com/content/dam/www/public/us/en/documents/product-specifications/high-definition-audio-specification.pdf), especially sections 3 and 7.

The Cirrus board-specific register facts were checked against the upstream Linux Cirrus codec implementation (GPL-2.0-or-later), [sound/hda/codecs/cirrus/cs420x.c](https://github.com/torvalds/linux/blob/2b414a95b8f7307d42173ba9e580d6d3e2bcbfce/sound/hda/codecs/cirrus/cs420x.c): codec10134208, Mac Pro6,1 subsystem106b7800, GPIO 0 speaker enable, inverted headphone sense, and the CS4208 vendor node24 coefficient33=0001/coefficient34=1c01 processing setup. Audiod expresses these facts in its own small setup routine; it does not import Linux's parser, mixer or fixup framework. Input ADC volume corrections and unrelated Apple models are outside this implementation.

Intel controller1d20 traffic-class and coherent DMA setup (PCI0x44 bits2:0 cleared; PCI0x78 No Snoop bit11 cleared) was checked against upstream Linux [v6.12 hda_intel.c, azx_init_pci](https://github.com/torvalds/linux/blob/v6.12/sound/pci/hda/hda_intel.c). This adjustment is restricted to the supported Mac controller ID.

The QEMU emulator source [intel-hda.c](https://github.com/qemu/qemu/blob/master/hw/audio/intel-hda.c) was consulted to understand its CORB/RIRB response-counter behavior and WAV capture lifecycle. The driver uses standard response status and acknowledgement, with the controller interrupt bit masked while codec replies are polled. QEMU remains an external test tool.

Hardware identity evidence: `results/dross/hardware-20261103/final-memory-fs-netlog.txt` (PCI enumeration), and `results/dross/hardware-20261103/gpu3-netlog.txt` (the earlier Linux CS4208 probe, speaker pin12/headphone pin10). Results are archived outside the branch. Audible analogue route validation is still required.

Output completion follows Intel HDA 1.0a sections 3.3.36–3.3.37: output BCIS reports descriptor data fetched into the DMA FIFO, while LPIB reports link progress. The service checks LPIB independently and waits at most 1 ms between checks, retaining the original request deadline. On enlight, the last 12,000-frame IOC reported position 67,016 against target 67,200; a later timer observation reached 67,488 with BCIS clear. The 24,000-frame clip showed the same ordering. Physical before/after evidence, including clean timeout/reuse and DMA teardown, is archived in `results/dross/enlight-audio-20261103` and `results/dross/enlight-audio-fix-20261103`. These logs do not prove audible analogue output, and headphone switching was not tested.

Native RV64 Cedar HDA reuses the existing CORB/RIRB layout and finite command
contract through a shared transport. Linux's current HDA controller table lists
1002:aa68 as ATIHDMI with the normal snoop preset, not ATIHDMI_NS; it uses the
standard CORBRP reset handshake and avoids the Intel TCSEL quirk. Its digital
codec topology uses standard HDA getter verbs. Pre-rev3 ATI sink handling is
vendor-specific: GET_SPEAKER_ALLOCATION=0xf70 rather than standard ELD. These
facts were checked against [controllers/intel.c](https://github.com/torvalds/linux/blob/master/sound/hda/controllers/intel.c)
and [v6.12 hda_eld.c](https://github.com/torvalds/linux/blob/v6.12/sound/pci/hda/hda_eld.c).
The initial RV64 probe does not configure a digital stream or Radeon AFMT and
does not infer sink audio support from an unread EDID extension.

The ALi M5451 engine (`src/m5451.rs`) and the AC'97 codec layer (`src/ac97.rs`) are new code. The M5451's register
offsets, its AC-link reset through configuration register 0x44, the revision-02 command ports and bit 8 on writes, the
codec handshake (busy bit 15 and the stimer at 0xc8), the channel registers (CSO/ALPHA/FMS, LBA, ESO/DELTA, the
GVSEL/PAN/VOL/CTRL/EC word), channel 31 as PCM input with GLOBAL_CONTROL bit 31, the mid- and end-of-loop interrupt
enables, the delta for 48 kHz and the 31-bit DMA mask were read in upstream Linux (GPL-2.0-or-later)
[v6.12 sound/pci/ali5451/ali5451.c](https://github.com/torvalds/linux/blob/v6.12/sound/pci/ali5451/ali5451.c). No code was
copied; the behaviour is described in audiod's own terms and checked against its own model. Linux's south-bridge writes for
revision 02 (M1533 0x7c and 0x59, M7101 0xb8) are left out on purpose (README.md, The ALi M5451).

The AC'97 registers follow Intel's Audio Codec '97 revision 2.3 specification. The volume resolution probe and the ready
test through the record gain register follow the method of Linux's
[v6.12 sound/pci/ac97/ac97_codec.c](https://github.com/torvalds/linux/blob/v6.12/sound/pci/ac97/ac97_codec.c)
(check_volume_resolution, ac97_reset_wait), again without copying code. The Yamaha YMF753's ID (594d4803) is from
Linux's codec table in the same file.
