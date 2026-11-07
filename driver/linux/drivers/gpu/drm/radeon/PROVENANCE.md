# Radeon source import

Unmodified files from Linux v6.12 (tag object
`06090c9b622a7e1f797e775db4c035e0d779b76e`, commit
`adc218676eef25575469234709c2d87185ca223a`).
Primary source: https://github.com/torvalds/linux/tree/v6.12/drivers/gpu/drm/radeon
This is a separate baseline from the existing amdgpu Linux 7.3 import.
Upstream license notices remain in each file.

`driver/cedar/build.rs` selects exact definitions from `r600_dma.c`,
`evergreen_dma.c`, `r600.c`, `rv770.c`, `evergreen.c`, `rs600.c`, `r600_cs.c`
and `radeon_cs.c` at build time, and compiles all of `evergreen_cs.c` with its
`#include` lines replaced by the adapter's. `reg_srcs/evergreen` and
`reg_srcs/cayman` become the command checker's register tables the way Linux's
`mkregtable` makes them. `radeon_asic.c` is a reference import, not compiled.
The headers are compiled unchanged.

| File | SHA-256 |
|---|---|
| `evergreen.c` | `255bac2347b8d6a02e850a935e1b0e2b869a12525022a0fcc0e05601258fd1b2` |
| `evergreen_blit_shaders.h` | `262be7e128d939dd806ee814daf88668afb1a60ac13888211f9140cdf66f1675` |
| `evergreen_cs.c` | `79d74cfac557f98d9b6ad65a4979d80a37da61d4424116de1916a64d56c12e81` |
| `evergreen_dma.c` | `9d3d085cb615c8682526d8f7edf12619026947739c7494b747ef5385f9a326f6` |
| `evergreen_reg.h` | `90e73c3cc92a3e338cc5692b857d51a6c061ff0c35fe93ca697ce9aac5cc0f66` |
| `evergreend.h` | `a03a2858f249b0415ef804e4e81064e395b7315ecb885fd9683fe5b01214d7c2` |
| `r600.c` | `753962540562bc04bcc5cab7c31bd53b247e48c5ad57137c23c3021ff602a9ea` |
| `r600_cs.c` | `f84676eb90bb0378333285cae000fb271eeef123a9c7fe6fae804794d1fe0d14` |
| `r600_dma.c` | `0dd89e33352bd0f5ff513e8bc6aae07b43d8a679b521670ef3c7e7142c8df410` |
| `r600d.h` | `b8bb5c2e36bf837f5401d304f85aeb22692e477103279558c6749727710c7420` |
| `radeon_asic.c` | `33cf933f2c408ebe09dc295efd5bf225f008b0c35272205884b52cc4c36ac456` |
| `radeon_cs.c` | `84fa1f61d00848dc9de485d4b04bc423cc8457cc9a0d533c3e1d6efea2d24e2d` |
| `radeon_family.h` | `c5c9361b10782fe647f29407e88147dbb6872d74869650e5e14ffc9b403fe539` |
| `rs600.c` | `ae5ab7009df06fef9a241f1ce18a785f94976dd7394fab5ccb56239afe17d2c8` |
| `rv770.c` | `55a75f0cd559a34521e9b64c0068212afb7d1dd23eef8eaceec398656c971b48` |
| `reg_srcs/cayman` | `2394918b0e43cfb4294d5bb0ddc4cf4d004fa675bd040662cad629f9e374ce72` |
| `reg_srcs/evergreen` | `3c485710345c5008aa91aa684ce141688494a53e54b87dfce1f54e3c31519704` |

`driver/linux/include/uapi/drm/radeon_drm.h` comes from the same commit (SHA-256
`4d1d189cab7ab4cf256d011f62ec43985fadcc16a995e0acb84e70b3ac8ff52f`); libgpud_drm.so compiles it.

The freestanding adapter copies the GART/PTE flag definitions from the same
commit’s `radeon.h` (SHA-256 `911edc65873f2be23216ce343208234b7595743f3dd4097f87ccbe054493f983`).
