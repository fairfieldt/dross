# First owned compute fixture

`fill-pack.py` invokes `fill-pack.c` with the real pinned Mesa packing headers.
It extracts `libagx_fill_0_g13g` from the qualified Mesa 26.1.6 compiler output.
The source is MIT `src/asahi/libagx/copy.cl`: one fixed 32-thread workgroup
stores the supplied u32 value at each output index. There are no atomics,
samplers, scratch, helper or user timestamps. This tool performs CPU work only.
The owner must retain its normal firmware queue/event/stamp, memory visibility,
VM permissions, pin and fault custody requirements.

The 80-byte compiler blob consists of 44 bytes of CPU metadata and 36 bytes of
shader ISA. Upload only the shader section. Metadata is checked with Mesa's
actual `agx_precompiled_kernel_info` layout: main offset0/size36, four 16-bit
GPRs, six 16-bit uniforms, local size32x1x1 and no preamble/rodata/shared memory.
The packed argument block is GPU u64 output address at0 and u32 pattern at8.

The USC recipe follows `agx_bg_eot.c::agx_get_precompiled_locked`, prefixed by
`agx_usc_words_precomp`'s uniform binding. CDM launch/global/local sizes,
barrier and terminate use `libagx_dgc.h`, as called by `hk_cmd_dispatch.c` and
`hk_cmd_buffer.c`. Both shader PC and pipeline pointer are relative to the
same USC execution base. `hk_queue.c` sets CDM end to the first byte after the
complete emitted stream. G14G uses the compiler's g13g library map; the fill
program is identical in both compiler maps because it has no atomics.

Generate with actual allocated addresses; addresses do not establish mappings:

```sh
python3 dross/toolchain/mesa/zink/fill-pack.py \
  --mesa-root target/apple-m2/mesa-integration \
  --generated target/apple-m2/native-zink/fill-pack \
  --usc-base 0x1100000000 --shader-va 0x1100010000 \
  --pipeline-va 0x1100018000 --args-va 0x1500008000 \
  --output-buffer-va 0x1500000000 --cdm-va 0x1500010000 \
  --value 0xa17e42c5 --out /absolute/primary/results/new-evidence-directory
```

These addresses include Arena's unmapped 16 KiB gap after every allocation.
The owner allocates the shader then pipeline in execution space; data-space
order is output, args, CDM. Each backing allocation rounds to16KiB. Initialize
the output's logical160-byte span to0x6b. The shader writes128 bytes starting
at output base+16: require all32 u32 words to equal0xa17e42c5, and both16-byte
guards to remain0x6b, only after genuine event plus stamp completion. This is a
hardware acceptance condition, not a result of running the pack helper.

`agx-fill.payload` is a bounded400-byte module. All integers are little endian:

| Offset | Type | Meaning |
|---:|---|---|
|0|8 bytes|`AGXFILL1`|
|8,12|u32,u32|header256, total400|
|16,20|u32,u32|pattern, word count32|
|24,28|u32,u32|guard bytes16, initial byte0x6b|
|32|u64|USC execution base|
|40,48|u64,u64|output buffer VA, logical span160|
|56|u64|shader output VA = output base+16|
|64|u64|CDM end, exclusive|
|72|u64|reserved0|
|80..207|4x32-byte entries|shader, pipeline, args, CDM|
|208..239|32 bytes|source identity SHA256|
|240..255|16 bytes|reserved0|

Each entry contains GPU VA:u64 at+0, allocation bytes:u32 at+8 (16384), payload
offset:u32 at+12, payload length:u32 at+16, kind:u32 at+20 (1..4), reserved:u64
at+24 (0). Entries point to `(offset,length)` = shader(256,36), USC(304,24),
args(336,12), CDM(352,44). Padding is zero. The example CDM extent is
`[0x1500010000,0x150001002c)`. The owner validates header size, whole module
size, bounds/non-overlap, kinds, reserved bytes, allocated VAs/lengths and the
output/USC contract before copying or publication. It cannot rebase these bytes
by merely changing the header; regenerate from actual addresses.

The accompanying result JSON records every address/length, artifact/source
hash and the exact commands. Source identity hashes canonical sorted compact
JSON of stable relative source names and SHA256 values; the module also has
its own whole-file SHA256. `fill-pack-3/result.json` is the initial guarded
example evidence under primary `results/apple-m2/20261110-preflight/native-zink/`.
Shader SHA256 is
`814b780409fcb6383f0dc1b57337ec9578f0f00cd206d30295ec16d3e33067f5`.
No shader ISA or packet encoding is supplied by the firmware orchestrator.
