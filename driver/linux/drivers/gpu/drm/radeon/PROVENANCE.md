# Radeon source import

Unmodified files from Linux v6.12 (tag object
`06090c9b622a7e1f797e775db4c035e0d779b76e`, commit
`adc218676eef25575469234709c2d87185ca223a`).
Primary source: https://github.com/torvalds/linux/tree/v6.12/drivers/gpu/drm/radeon
This is a separate baseline from the existing amdgpu Linux 7.3 import.
Upstream license notices remain in each file.

`driver/cedar/build.rs` selects exact function bodies from `r600_dma.c`,
`evergreen_dma.c`, and `evergreen.c` at build time. The remaining C files
are reference imports for the subsequent CP/shader/DRM port, not compiled
code. `r600d.h` and `evergreend.h` are compiled unchanged.

| File | SHA-256 |
|---|---|
| `evergreen.c` | `255bac2347b8d6a02e850a935e1b0e2b869a12525022a0fcc0e05601258fd1b2` |
| `evergreen_dma.c` | `9d3d085cb615c8682526d8f7edf12619026947739c7494b747ef5385f9a326f6` |
| `evergreend.h` | `a03a2858f249b0415ef804e4e81064e395b7315ecb885fd9683fe5b01214d7c2` |
| `r600.c` | `753962540562bc04bcc5cab7c31bd53b247e48c5ad57137c23c3021ff602a9ea` |
| `r600_dma.c` | `0dd89e33352bd0f5ff513e8bc6aae07b43d8a679b521670ef3c7e7142c8df410` |
| `r600d.h` | `b8bb5c2e36bf837f5401d304f85aeb22692e477103279558c6749727710c7420` |
| `radeon_asic.c` | `33cf933f2c408ebe09dc295efd5bf225f008b0c35272205884b52cc4c36ac456` |
| `rv770.c` | `55a75f0cd559a34521e9b64c0068212afb7d1dd23eef8eaceec398656c971b48` |
| `rs600.c` | `ae5ab7009df06fef9a241f1ce18a785f94976dd7394fab5ccb56239afe17d2c8` |

The freestanding adapter copies the GART/PTE flag definitions from the same
commit’s `radeon.h` (SHA-256 `911edc65873f2be23216ce343208234b7595743f3dd4097f87ccbe054493f983`).
