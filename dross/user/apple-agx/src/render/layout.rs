// SPDX-License-Identifier: GPL-2.0-or-later
//! G14/13.5 field offsets compiled from pinned Aurora fc0a0695 source.
//! Checked by tools/check-render.py; no native Rust struct is overlaid on firmware RAM.
#![allow(dead_code)]
pub(super) mod job_job_meta {
    pub const BYTES: usize = 0x2c;
    pub const UNK_0: usize = 0x0;
    pub const UNK_2: usize = 0x2;
    pub const NO_PREEMPTION: usize = 0x3;
    pub const STAMP: usize = 0x4;
    pub const FW_STAMP: usize = 0xc;
    pub const STAMP_VALUE: usize = 0x14;
    pub const STAMP_SLOT: usize = 0x18;
    pub const EVCTL_INDEX: usize = 0x1c;
    pub const FLUSH_STAMPS: usize = 0x20;
    pub const UUID: usize = 0x24;
    pub const EVENT_SEQ: usize = 0x28;
}
pub(super) mod job_encoder_params {
    pub const BYTES: usize = 0x28;
    pub const UNK_8: usize = 0x0;
    pub const SYNC_GROW: usize = 0x4;
    pub const UNK_10: usize = 0x8;
    pub const ENCODER_ID: usize = 0xc;
    pub const UNK_18: usize = 0x10;
    pub const UNK_MASK: usize = 0x14;
    pub const SAMPLER_ARRAY: usize = 0x18;
    pub const SAMPLER_COUNT: usize = 0x20;
    pub const SAMPLER_MAX: usize = 0x24;
}
pub(super) mod job_timestamp_pointers {
    pub const BYTES: usize = 0x10;
    pub const START_ADDR: usize = 0x0;
    pub const END_ADDR: usize = 0x8;
}
pub(super) mod buffer_block_control {
    pub const BYTES: usize = 0x40;
    pub const TOTAL: usize = 0x0;
    pub const WPTR: usize = 0x4;
    pub const UNK: usize = 0x8;
    pub const PAD: usize = 0xc;
}
pub(super) mod buffer_counter {
    pub const BYTES: usize = 0x40;
    pub const COUNT: usize = 0x0;
}
pub(super) mod buffer_stats {
    pub const BYTES: usize = 0x40;
    pub const MAX_PAGES: usize = 0x0;
    pub const MAX_B: usize = 0x4;
    pub const OVERFLOW_COUNT: usize = 0x8;
    pub const GPU_C: usize = 0xc;
    pub const __PAD0: usize = 0x10;
    pub const RESET: usize = 0x20;
    pub const __PAD1: usize = 0x24;
}
pub(super) mod buffer_info {
    pub const BYTES: usize = 0xbc;
    pub const GPU_COUNTER: usize = 0x0;
    pub const UNK_4: usize = 0x4;
    pub const LAST_ID: usize = 0x8;
    pub const CUR_ID: usize = 0xc;
    pub const UNK_10: usize = 0x10;
    pub const GPU_COUNTER2: usize = 0x14;
    pub const UNK_18: usize = 0x18;
    pub const PAGE_LIST: usize = 0x1c;
    pub const PAGE_LIST_SIZE: usize = 0x24;
    pub const PAGE_COUNT: usize = 0x28;
    pub const MAX_BLOCKS: usize = 0x2c;
    pub const BLOCK_COUNT: usize = 0x30;
    pub const UNK_38: usize = 0x34;
    pub const BLOCK_LIST: usize = 0x38;
    pub const BLOCK_CTL: usize = 0x40;
    pub const LAST_PAGE: usize = 0x48;
    pub const GPU_PAGE_PTR1: usize = 0x4c;
    pub const GPU_PAGE_PTR2: usize = 0x50;
    pub const UNK_58: usize = 0x54;
    pub const BLOCK_SIZE: usize = 0x58;
    pub const UNK_60: usize = 0x5c;
    pub const COUNTER: usize = 0x64;
    pub const UNK_70: usize = 0x6c;
    pub const UNK_74: usize = 0x70;
    pub const UNK_78: usize = 0x74;
    pub const UNK_7C: usize = 0x78;
    pub const UNK_80: usize = 0x7c;
    pub const MAX_PAGES: usize = 0x80;
    pub const MAX_PAGES_NOMEMLESS: usize = 0x84;
    pub const UNK_8C: usize = 0x88;
    pub const UNK_90: usize = 0x8c;
}
pub(super) mod buffer_scene {
    pub const BYTES: usize = 0x48;
    pub const PASS_PAGE_COUNT: usize = 0x0;
    pub const UNK_4: usize = 0x4;
    pub const UNK_8: usize = 0x8;
    pub const UNK_10: usize = 0x10;
    pub const USER_BUFFER: usize = 0x18;
    pub const UNK_20: usize = 0x20;
    pub const UNK_28: usize = 0x24;
    pub const STATS: usize = 0x2c;
    pub const TOTAL_PAGE_COUNT: usize = 0x34;
    pub const UNK_30: usize = 0x38;
    pub const UNK_38: usize = 0x40;
}
pub(super) mod buffer_init_buffer {
    pub const BYTES: usize = 0x20;
    pub const TAG: usize = 0x0;
    pub const VM_SLOT: usize = 0x4;
    pub const BUFFER_SLOT: usize = 0x8;
    pub const UNK_C: usize = 0xc;
    pub const BLOCK_COUNT: usize = 0x10;
    pub const BUFFER: usize = 0x14;
    pub const STAMP_VALUE: usize = 0x1c;
}
pub(super) mod vertex_tiling_parameters {
    pub const BYTES: usize = 0xa0;
    pub const RGN_SIZE: usize = 0x0;
    pub const UNK_4: usize = 0x4;
    pub const PPP_CTRL: usize = 0x8;
    pub const X_MAX: usize = 0xc;
    pub const Y_MAX: usize = 0xe;
    pub const TE_SCREEN: usize = 0x10;
    pub const TE_MTILE1: usize = 0x14;
    pub const TE_MTILE2: usize = 0x18;
    pub const TILES_PER_MTILE: usize = 0x1c;
    pub const TPC_STRIDE: usize = 0x20;
    pub const UNK_24: usize = 0x24;
    pub const UNK_28: usize = 0x28;
    pub const HELPER_CFG: usize = 0x2c;
    pub const __PAD: usize = 0x30;
}
pub(super) mod vertex_job_parameters1 {
    pub const BYTES: usize = 0x384;
    pub const UNK_0: usize = 0x0;
    pub const UNK_8: usize = 0x8;
    pub const UNK_C: usize = 0xc;
    pub const TVB_TILEMAP: usize = 0x10;
    pub const TPC: usize = 0x18;
    pub const TVB_HEAPMETA: usize = 0x20;
    pub const IOGPU_UNK_54: usize = 0x28;
    pub const IOGPU_UNK_56: usize = 0x30;
    pub const UTILE_CONFIG: usize = 0x38;
    pub const UNK_4C: usize = 0x3c;
    pub const PPP_MULTISAMPLECTL: usize = 0x40;
    pub const TVB_LAYERMETA: usize = 0x48;
    pub const PREEMPT_BUF1: usize = 0x50;
    pub const PREEMPT_BUF2: usize = 0x58;
    pub const UNK_80: usize = 0x60;
    pub const PREEMPT_BUF3: usize = 0x68;
    pub const VDM_CTRL_STREAM_BASE: usize = 0x70;
    pub const UNK_B0: usize = 0x78;
    pub const USC_EXEC_BASE_TA: usize = 0xa8;
    pub const UNK_F8: usize = 0xb0;
    pub const HELPER_PROGRAM: usize = 0xb8;
    pub const UNK_104: usize = 0xbc;
    pub const HELPER_ARG: usize = 0xc0;
    pub const UNK_110: usize = 0xc8;
    pub const UNK_118: usize = 0xd0;
    pub const __PAD: usize = 0xd4;
}
pub(super) mod vertex_job_parameters2 {
    pub const BYTES: usize = 0xa0;
    pub const UNK_480: usize = 0x0;
    pub const UNK_498: usize = 0x10;
    pub const UNK_4A0: usize = 0x18;
    pub const PREEMPT_BUF1: usize = 0x1c;
    pub const UNK_4AC: usize = 0x24;
    pub const UNK_4B0: usize = 0x28;
    pub const UNK_4B8: usize = 0x30;
    pub const UNK_4BC: usize = 0x34;
    pub const UNK_4C4_PADDING: usize = 0x3c;
    pub const UNK_50C: usize = 0x84;
    pub const UNK_510: usize = 0x88;
    pub const UNK_518: usize = 0x90;
    pub const UNK_520: usize = 0x98;
}
pub(super) mod vertex_run_vertex {
    pub const BYTES: usize = 0x608;
    pub const TAG: usize = 0x0;
    pub const COUNTER: usize = 0x4;
    pub const VM_SLOT: usize = 0xc;
    pub const UNK_8: usize = 0x10;
    pub const NOTIFIER: usize = 0x14;
    pub const BUFFER_SLOT: usize = 0x1c;
    pub const UNK_1C: usize = 0x20;
    pub const BUFFER: usize = 0x24;
    pub const SCENE: usize = 0x2c;
    pub const UNK_BUFFER_BUF: usize = 0x34;
    pub const UNK_34: usize = 0x3c;
    pub const JOB_PARAMS1: usize = 0x40;
    pub const TILING_PARAMS: usize = 0x3c4;
    pub const TPC: usize = 0x464;
    pub const TPC_SIZE: usize = 0x46c;
    pub const MICROSEQUENCE: usize = 0x474;
    pub const MICROSEQUENCE_SIZE: usize = 0x47c;
    pub const FRAGMENT_STAMP_SLOT: usize = 0x480;
    pub const FRAGMENT_STAMP_VALUE: usize = 0x484;
    pub const UNK_POINTEE: usize = 0x488;
    pub const UNK_PAD: usize = 0x48c;
    pub const JOB_PARAMS2: usize = 0x490;
    pub const ENCODER_PARAMS: usize = 0x530;
    pub const UNK_55C: usize = 0x558;
    pub const UNK_560: usize = 0x55c;
    pub const SYNC_GROW: usize = 0x560;
    pub const UNK_568: usize = 0x564;
    pub const USES_SCRATCH: usize = 0x568;
    pub const META: usize = 0x56c;
    pub const UNK_AFTER_META: usize = 0x598;
    pub const UNK_BUF_0: usize = 0x59c;
    pub const UNK_BUF_8: usize = 0x5a4;
    pub const UNK_BUF_10: usize = 0x5ac;
    pub const COMMAND_TIME: usize = 0x5b4;
    pub const TIMESTAMP_POINTERS: usize = 0x5bc;
    pub const USER_TIMESTAMP_POINTERS: usize = 0x5cc;
    pub const CLIENT_SEQUENCE: usize = 0x5dc;
    pub const PAD_5D5: usize = 0x5dd;
    pub const UNK_5D8: usize = 0x5e0;
    pub const UNK_5DC: usize = 0x5e4;
    pub const UNK_TS: usize = 0x5e5;
    pub const UNK_5DD_8: usize = 0x5ed;
}
pub(super) mod fragment_background_program {
    pub const BYTES: usize = 0x10;
    pub const RSRC_SPEC: usize = 0x0;
    pub const ADDRESS: usize = 0x8;
}
pub(super) mod fragment_eot_program {
    pub const BYTES: usize = 0x20;
    pub const UNK_0: usize = 0x0;
    pub const UNK_8: usize = 0x8;
    pub const RSRC_SPEC: usize = 0xc;
    pub const UNK_10: usize = 0x10;
    pub const ADDRESS: usize = 0x14;
    pub const UNK_18: usize = 0x18;
    pub const UNK_1C_PADDING: usize = 0x1c;
}
pub(super) mod fragment_array_addr {
    pub const BYTES: usize = 0x10;
    pub const PTR: usize = 0x0;
    pub const UNK_PADDING: usize = 0x8;
}
pub(super) mod fragment_aux_f_b_info {
    pub const BYTES: usize = 0x18;
    pub const ISP_CTL: usize = 0x0;
    pub const UNK2: usize = 0x4;
    pub const WIDTH: usize = 0x8;
    pub const HEIGHT: usize = 0xc;
    pub const UNK3: usize = 0x10;
}
pub(super) mod fragment_job_parameters1 {
    pub const BYTES: usize = 0x348;
    pub const UTILE_CONFIG: usize = 0x0;
    pub const UNK_4: usize = 0x4;
    pub const BG: usize = 0x8;
    pub const PPP_MULTISAMPLECTL: usize = 0x18;
    pub const ISP_SCISSOR_BASE: usize = 0x20;
    pub const ISP_DBIAS_BASE: usize = 0x28;
    pub const AUX_FB_INFO: usize = 0x30;
    pub const ISP_ZLS_PIXELS: usize = 0x48;
    pub const ISP_OCLQRY_BASE: usize = 0x50;
    pub const ZLS_CTRL: usize = 0x58;
    pub const UNK_58_G14_0: usize = 0x60;
    pub const UNK_58_G14_8: usize = 0x68;
    pub const Z_LOAD: usize = 0x70;
    pub const Z_STORE: usize = 0x78;
    pub const S_LOAD: usize = 0x80;
    pub const S_STORE: usize = 0x88;
    pub const UNK_68_G14_0: usize = 0x90;
    pub const Z_LOAD_STRIDE: usize = 0xb0;
    pub const Z_STORE_STRIDE: usize = 0xb8;
    pub const S_LOAD_STRIDE: usize = 0xc0;
    pub const S_STORE_STRIDE: usize = 0xc8;
    pub const Z_LOAD_COMP: usize = 0xd0;
    pub const Z_LOAD_COMP_STRIDE: usize = 0xd8;
    pub const Z_STORE_COMP: usize = 0xe0;
    pub const Z_STORE_COMP_STRIDE: usize = 0xe8;
    pub const S_LOAD_COMP: usize = 0xf0;
    pub const S_LOAD_COMP_STRIDE: usize = 0xf8;
    pub const S_STORE_COMP: usize = 0x100;
    pub const S_STORE_COMP_STRIDE: usize = 0x108;
    pub const TVB_TILEMAP: usize = 0x110;
    pub const TVB_LAYERMETA: usize = 0x118;
    pub const MTILE_STRIDE_DWORDS: usize = 0x120;
    pub const TVB_HEAPMETA: usize = 0x128;
    pub const TILE_CONFIG: usize = 0x130;
    pub const AUX_FB: usize = 0x138;
    pub const UNK_108: usize = 0x140;
    pub const USC_EXEC_BASE_ISP: usize = 0x170;
    pub const UNK_140: usize = 0x178;
    pub const HELPER_PROGRAM: usize = 0x180;
    pub const UNK_14C: usize = 0x184;
    pub const HELPER_ARG: usize = 0x188;
    pub const UNK_158: usize = 0x190;
    pub const UNK_160: usize = 0x198;
    pub const __PAD: usize = 0x1a0;
}
pub(super) mod fragment_job_parameters2 {
    pub const BYTES: usize = 0xf0;
    pub const EOT_RSRC_SPEC: usize = 0x0;
    pub const EOT_USC: usize = 0x4;
    pub const UNK_8: usize = 0x8;
    pub const UNK_C: usize = 0xc;
    pub const ISP_MERGE_UPPER_X: usize = 0x10;
    pub const ISP_MERGE_UPPER_Y: usize = 0x14;
    pub const UNK_18: usize = 0x18;
    pub const UTILES_PER_MTILE_Y: usize = 0x20;
    pub const UTILES_PER_MTILE_X: usize = 0x22;
    pub const UNK_24: usize = 0x24;
    pub const TILE_COUNTS: usize = 0x28;
    pub const TIB_BLOCKS: usize = 0x2c;
    pub const ISP_BGOBJDEPTH: usize = 0x30;
    pub const ISP_BGOBJVALS: usize = 0x34;
    pub const UNK_38: usize = 0x38;
    pub const UNK_3C: usize = 0x3c;
    pub const HELPER_CFG: usize = 0x40;
    pub const __PAD: usize = 0x44;
}
pub(super) mod fragment_job_parameters3 {
    pub const BYTES: usize = 0x2b8;
    pub const ISP_DBIAS_BASE: usize = 0x0;
    pub const ISP_SCISSOR_BASE: usize = 0x10;
    pub const ISP_OCLQRY_BASE: usize = 0x20;
    pub const UNK_118: usize = 0x28;
    pub const UNK_120: usize = 0x30;
    pub const UNK_PARTIAL_BG: usize = 0x158;
    pub const UNK_258: usize = 0x168;
    pub const UNK_260: usize = 0x170;
    pub const UNK_268: usize = 0x178;
    pub const UNK_270: usize = 0x180;
    pub const PARTIAL_BG: usize = 0x188;
    pub const ZLS_CTRL: usize = 0x198;
    pub const UNK_290: usize = 0x1a0;
    pub const Z_LOAD: usize = 0x1a8;
    pub const Z_PARTIAL_STRIDE: usize = 0x1b0;
    pub const Z_PARTIAL_COMP_STRIDE: usize = 0x1b8;
    pub const Z_STORE: usize = 0x1c0;
    pub const Z_PARTIAL: usize = 0x1c8;
    pub const Z_PARTIAL_COMP: usize = 0x1d0;
    pub const S_LOAD: usize = 0x1d8;
    pub const S_PARTIAL_STRIDE: usize = 0x1e0;
    pub const S_PARTIAL_COMP_STRIDE: usize = 0x1e8;
    pub const S_STORE: usize = 0x1f0;
    pub const S_PARTIAL: usize = 0x1f8;
    pub const S_PARTIAL_COMP: usize = 0x200;
    pub const UNK_2F8: usize = 0x208;
    pub const TIB_BLOCKS: usize = 0x218;
    pub const UNK_30C: usize = 0x21c;
    pub const AUX_FB_INFO: usize = 0x220;
    pub const TILE_CONFIG: usize = 0x238;
    pub const UNK_328_PADDING: usize = 0x240;
    pub const UNK_PARTIAL_EOT: usize = 0x248;
    pub const PARTIAL_EOT: usize = 0x268;
    pub const ISP_BGOBJDEPTH: usize = 0x288;
    pub const ISP_BGOBJVALS: usize = 0x28c;
    pub const SAMPLE_SIZE: usize = 0x290;
    pub const UNK_37C: usize = 0x294;
    pub const UNK_380: usize = 0x298;
    pub const UNK_388: usize = 0x2a0;
    pub const UNK_390_0: usize = 0x2a8;
    pub const ISP_ZLS_PIXELS: usize = 0x2b0;
}
pub(super) mod fragment_run_fragment {
    pub const BYTES: usize = 0x96c;
    pub const TAG: usize = 0x0;
    pub const COUNTER: usize = 0x4;
    pub const VM_SLOT: usize = 0xc;
    pub const UNK_8: usize = 0x10;
    pub const MICROSEQUENCE: usize = 0x14;
    pub const MICROSEQUENCE_SIZE: usize = 0x1c;
    pub const NOTIFIER: usize = 0x20;
    pub const BUFFER: usize = 0x28;
    pub const SCENE: usize = 0x30;
    pub const UNK_BUFFER_BUF: usize = 0x38;
    pub const TVB_TILEMAP: usize = 0x40;
    pub const PPP_MULTISAMPLECTL: usize = 0x48;
    pub const SAMPLES: usize = 0x50;
    pub const TILES_PER_MTILE_Y: usize = 0x54;
    pub const TILES_PER_MTILE_X: usize = 0x56;
    pub const UNK_50: usize = 0x58;
    pub const UNK_58: usize = 0x60;
    pub const ISP_MERGE_UPPER_X: usize = 0x68;
    pub const ISP_MERGE_UPPER_Y: usize = 0x6c;
    pub const UNK_68: usize = 0x70;
    pub const TILE_COUNT: usize = 0x78;
    pub const JOB_PARAMS1: usize = 0x80;
    pub const JOB_PARAMS2: usize = 0x3c8;
    pub const JOB_PARAMS3: usize = 0x4b8;
    pub const UNK_758_FLAG: usize = 0x770;
    pub const UNK_75C_FLAG: usize = 0x774;
    pub const UNK_BUF: usize = 0x778;
    pub const BUSY_FLAG: usize = 0x888;
    pub const TVB_OVERFLOW_COUNT: usize = 0x88c;
    pub const UNK_878: usize = 0x890;
    pub const ENCODER_PARAMS: usize = 0x894;
    pub const PROCESS_EMPTY_TILES: usize = 0x8bc;
    pub const NO_CLEAR_PIPELINE_TEXTURES: usize = 0x8c0;
    pub const MSAA_ZS: usize = 0x8c4;
    pub const UNK_POINTEE: usize = 0x8c8;
    pub const UNK_V13_3: usize = 0x8cc;
    pub const META: usize = 0x8d0;
    pub const UNK_AFTER_META: usize = 0x8fc;
    pub const UNK_BUF_0: usize = 0x900;
    pub const UNK_BUF_8: usize = 0x908;
    pub const UNK_BUF_10: usize = 0x910;
    pub const COMMAND_TIME: usize = 0x918;
    pub const TIMESTAMP_POINTERS: usize = 0x920;
    pub const USER_TIMESTAMP_POINTERS: usize = 0x930;
    pub const CLIENT_SEQUENCE: usize = 0x940;
    pub const PAD_925: usize = 0x941;
    pub const UNK_928: usize = 0x944;
    pub const UNK_92C: usize = 0x948;
    pub const UNK_TS: usize = 0x949;
    pub const UNK_92D_8: usize = 0x951;
}
pub(super) mod microseq_attachment {
    pub const BYTES: usize = 0x10;
    pub const ADDRESS: usize = 0x0;
    pub const SIZE: usize = 0x8;
    pub const UNK_C: usize = 0xc;
    pub const UNK_E: usize = 0xe;
}
pub(super) mod microseq_attachments {
    pub const BYTES: usize = 0x104;
    pub const LIST: usize = 0x0;
    pub const COUNT: usize = 0x100;
}
pub(super) mod microseq_start_vertex {
    pub const BYTES: usize = 0x18c;
    pub const HEADER: usize = 0x0;
    pub const TILING_PARAMS: usize = 0x4;
    pub const JOB_PARAMS1: usize = 0xc;
    pub const BUFFER: usize = 0x14;
    pub const SCENE: usize = 0x1c;
    pub const STATS: usize = 0x24;
    pub const WORK_QUEUE: usize = 0x2c;
    pub const VM_SLOT: usize = 0x34;
    pub const UNK_38: usize = 0x38;
    pub const EVENT_GENERATION: usize = 0x3c;
    pub const BUFFER_SLOT: usize = 0x40;
    pub const UNK_44: usize = 0x44;
    pub const EVENT_SEQ: usize = 0x48;
    pub const UNK_50: usize = 0x50;
    pub const UNK_POINTER: usize = 0x54;
    pub const UNK_JOB_BUF: usize = 0x5c;
    pub const UNK_64: usize = 0x64;
    pub const UNK_68: usize = 0x68;
    pub const UUID: usize = 0x6c;
    pub const ATTACHMENTS: usize = 0x70;
    pub const PADDING: usize = 0x174;
    pub const COUNTER: usize = 0x178;
    pub const NOTIFIER_BUF: usize = 0x180;
    pub const UNK_178: usize = 0x188;
}
pub(super) mod microseq_finalize_vertex {
    pub const BYTES: usize = 0x84;
    pub const HEADER: usize = 0x0;
    pub const SCENE: usize = 0x4;
    pub const BUFFER: usize = 0xc;
    pub const STATS: usize = 0x14;
    pub const WORK_QUEUE: usize = 0x1c;
    pub const VM_SLOT: usize = 0x24;
    pub const UNK_28: usize = 0x28;
    pub const UNK_POINTER: usize = 0x2c;
    pub const UNK_34: usize = 0x34;
    pub const UUID: usize = 0x38;
    pub const FW_STAMP: usize = 0x3c;
    pub const STAMP_VALUE: usize = 0x44;
    pub const UNK_48: usize = 0x48;
    pub const UNK_50: usize = 0x50;
    pub const UNK_54: usize = 0x54;
    pub const UNK_58: usize = 0x58;
    pub const UNK_60: usize = 0x60;
    pub const UNK_64: usize = 0x64;
    pub const UNK_68: usize = 0x68;
    pub const RESTART_BRANCH_OFFSET: usize = 0x6c;
    pub const HAS_ATTACHMENTS: usize = 0x70;
    pub const UNK_74: usize = 0x74;
}
pub(super) mod microseq_start_fragment {
    pub const BYTES: usize = 0x1ac;
    pub const HEADER: usize = 0x0;
    pub const JOB_PARAMS2: usize = 0x4;
    pub const JOB_PARAMS1: usize = 0xc;
    pub const SCENE: usize = 0x14;
    pub const STATS: usize = 0x1c;
    pub const BUSY_FLAG: usize = 0x24;
    pub const TVB_OVERFLOW_COUNT: usize = 0x2c;
    pub const UNK_POINTER: usize = 0x34;
    pub const WORK_QUEUE: usize = 0x3c;
    pub const WORK_ITEM: usize = 0x44;
    pub const VM_SLOT: usize = 0x4c;
    pub const UNK_50: usize = 0x50;
    pub const EVENT_GENERATION: usize = 0x54;
    pub const BUFFER_SLOT: usize = 0x58;
    pub const SYNC_GROW: usize = 0x5c;
    pub const EVENT_SEQ: usize = 0x60;
    pub const UNK_68: usize = 0x68;
    pub const UNK_758_FLAG: usize = 0x6c;
    pub const UNK_JOB_BUF: usize = 0x74;
    pub const UNK_7C_0: usize = 0x7c;
    pub const UNK_7C: usize = 0x84;
    pub const UNK_80: usize = 0x88;
    pub const UNK_84: usize = 0x8c;
    pub const UUID: usize = 0x90;
    pub const ATTACHMENTS: usize = 0x94;
    pub const PADDING: usize = 0x198;
    pub const COUNTER: usize = 0x19c;
    pub const NOTIFIER_BUF: usize = 0x1a4;
}
pub(super) mod microseq_finalize_fragment {
    pub const BYTES: usize = 0xb4;
    pub const HEADER: usize = 0x0;
    pub const UUID: usize = 0x4;
    pub const UNK_8: usize = 0x8;
    pub const FW_STAMP: usize = 0xc;
    pub const STAMP_VALUE: usize = 0x14;
    pub const UNK_18: usize = 0x18;
    pub const SCENE: usize = 0x1c;
    pub const BUFFER: usize = 0x24;
    pub const UNK_2C: usize = 0x2c;
    pub const STATS: usize = 0x34;
    pub const UNK_POINTER: usize = 0x3c;
    pub const BUSY_FLAG: usize = 0x44;
    pub const WORK_QUEUE: usize = 0x4c;
    pub const WORK_ITEM: usize = 0x54;
    pub const VM_SLOT: usize = 0x5c;
    pub const UNK_60: usize = 0x60;
    pub const UNK_758_FLAG: usize = 0x64;
    pub const UNK_6C_0: usize = 0x6c;
    pub const UNK_6C: usize = 0x74;
    pub const UNK_74: usize = 0x7c;
    pub const UNK_7C: usize = 0x84;
    pub const UNK_84: usize = 0x8c;
    pub const UNK_8C: usize = 0x94;
    pub const RESTART_BRANCH_OFFSET: usize = 0x9c;
    pub const HAS_ATTACHMENTS: usize = 0xa0;
    pub const UNK_9C: usize = 0xa4;
}
pub(super) mod workqueue_barrier {
    pub const BYTES: usize = 0x40;
    pub const TAG: usize = 0x0;
    pub const WAIT_STAMP: usize = 0x4;
    pub const WAIT_VALUE: usize = 0xc;
    pub const WAIT_SLOT: usize = 0x10;
    pub const STAMP_SELF: usize = 0x14;
    pub const UUID: usize = 0x18;
    pub const EXTERNAL_BARRIER: usize = 0x1c;
    pub const INTERNAL_BARRIER_TYPE: usize = 0x20;
    pub const PADDING: usize = 0x24;
}
