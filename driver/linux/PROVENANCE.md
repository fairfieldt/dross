# Imported Linux files

Unmodified copies from Linux 7.3-rc7 (commit 24a19b953e2a, "Linux 7.3-rc7"; kernel.org cgit snapshot
`linux-7.3-rc7.tar.gz`, sha256 f789fc0d7b3713b6be23284f2a9c35bf41fb86785b24cfcc506c20d8ff712523), at their
upstream paths. Every file keeps its license text: AMD's MIT-style permission notice (Red Hat's, the same text, for
`atom-types.h` and `drm_fixed.h`), or for the two DRM uapi headers `GPL-2.0 WITH Linux-syscall-note` / MIT as marked. Local changes: none. gpud's replacements for what these files
call (amdgpu.h, the core, the kernel API) are in `driver/shim/`.

| File | sha256 |
|---|---|
| `drivers/gpu/drm/amd/amdgpu/ObjectID.h` | 8f5a5dc001686ddae347332547f8767b83f33981a953877b95fabd8ca1313d4a |
| `drivers/gpu/drm/amd/amdgpu/amdgpu_atombios.c` | 2e944f506c8c01c6b5897932e92e83a4b46bff1c0a351bc2372e80bf97d41926 |
| `drivers/gpu/drm/amd/amdgpu/amdgpu_atombios.h` | 0247ad297df56603ece4e6a15a4687beb8ba694bdb0e6a04128b6f5109676163 |
| `drivers/gpu/drm/amd/amdgpu/amdgpu_gart.h` | a85ed422b1cc0eabde14ef930a41e7c4970fc520e7a0f9f0ee2e7f5990442919 |
| `drivers/gpu/drm/amd/amdgpu/amdgpu_ih.c` | 12214cfc8de6c600cabe49f79778a4a2ecd232a2aaf861da3622ed80b8deb97b |
| `drivers/gpu/drm/amd/amdgpu/amdgpu_ih.h` | a40a0310c00c69adaf0c845c2917294c02cea65aafc7f3e51f66680593d5a3fc |
| `drivers/gpu/drm/amd/amdgpu/amdgpu_ip.h` | dde3a58612933f890921698b3dd05ec8cb4595f4ceeb366baf94ec3f178d7e97 |
| `drivers/gpu/drm/amd/amdgpu/amdgpu_irq.h` | 72aa3eadfe439463982331d5ccf011339d80c91a2556212474e12dfdb04fdc0b |
| `drivers/gpu/drm/amd/amdgpu/amdgpu_reg_access.h` | e47ffc00971107c3ed9aaf06e589dcabb826daaacc14596431e8b5f744476504 |
| `drivers/gpu/drm/amd/amdgpu/amdgpu_ring.h` | d791cc949412dff2ecc906bca12467a42c2d98681a2089fdb569a45b7f27832e |
| `drivers/gpu/drm/amd/amdgpu/amdgpu_rlc.h` | 144e04a6382c18c1690babbf3fb5983fb785c8e65a10701b05dedaa64f64acef |
| `drivers/gpu/drm/amd/amdgpu/amdgpu_socbb.h` | 13b4070f2b0b2ece3d2bd132d67bc107cd64c765c5980d38266d87eb5f22185f |
| `drivers/gpu/drm/amd/amdgpu/amdgpu_ucode.h` | 222b508dfd40897ead5aecd207ab54c015c311c50e96246a962c1eb29c63b1e0 |
| `drivers/gpu/drm/amd/amdgpu/amdgpu_video_codecs.h` | afa67007f660ea6f75d419457d97c393628e4134c17738fd926f98e7590a2070 |
| `drivers/gpu/drm/amd/amdgpu/amdgpu_wb.c` | 40fa170ddd174c021f634f1648011e2f686043db23cd30241de13fd3f0489ec9 |
| `drivers/gpu/drm/amd/amdgpu/amdgpu_wb.h` | ba403dd6faf725d75c84d8be0891376c1364898719ce30b22d647bf581b1ac0d |
| `drivers/gpu/drm/amd/amdgpu/atom.c` | 9192e4ed967f433ee78ae61e6f75b7ed80f82038d69bac3c9085f9537fdc61a4 |
| `drivers/gpu/drm/amd/amdgpu/atom.h` | f67723a000d98959c73c14a269afd22033a7425ec712129a14c4ab27fb5103fa |
| `drivers/gpu/drm/amd/amdgpu/clearstate_defs.h` | 70eb9f9a57d2cacb2ee2d7b9f17485384019ac03c845ce4bea941acdae137285 |
| `drivers/gpu/drm/amd/amdgpu/clearstate_si.h` | 013698552542f8f7203c36ca644e5c89da4911f33fa1d5996c53d94e9a4db4b9 |
| `drivers/gpu/drm/amd/amdgpu/gfx_v6_0.c` | bfb3a74f91154a1fadb351cb38d3667a6912a4733b054aa33e56e19483cad281 |
| `drivers/gpu/drm/amd/amdgpu/gfx_v6_0.h` | 7b22c133eb8ac10721e904c09d54c2a379798d7b9e2fa555cbb6b7de640cdef2 |
| `drivers/gpu/drm/amd/amdgpu/gmc_v6_0.c` | 0ee5b23b9d796cfc51e1a5bca6719f0579c4dc4c08ad6cba4d374d874bc76a7b |
| `drivers/gpu/drm/amd/amdgpu/gmc_v6_0.h` | 10a90a8b0dd86a4c3de74db5ae07d492c258d2bb0e0de7c61910d1cc82b26882 |
| `drivers/gpu/drm/amd/amdgpu/si.c` | 08c3adf1f27360149ee151cbf494b00d220b56e6ab33aee5a14f5d5c6cd76f26 |
| `drivers/gpu/drm/amd/amdgpu/si.h` | 2a01716f59255598a43e53aa91d9ee97a5bbe3cc7e6355397c49da1a100a31ec |
| `drivers/gpu/drm/amd/amdgpu/si_dma.c` | 546c7e512f76d50557e8b81641c208378cdf4dd8942b05ad5f290f1e403dac65 |
| `drivers/gpu/drm/amd/amdgpu/si_dma.h` | a8284c2724250dd3267fd5c0f67a1ab3d7cd693315dd24a9261fc0fa2eb467f9 |
| `drivers/gpu/drm/amd/amdgpu/si_enums.h` | 5cba5181f355382430bc1cdf8b103f073efc644144a4890875b6c1b5488aa80f |
| `drivers/gpu/drm/amd/amdgpu/si_ih.c` | 274db49ab02c3101c16bbf994cea386c944d712b2e018caccec1273a65b5eb68 |
| `drivers/gpu/drm/amd/amdgpu/si_ih.h` | 9aadff9731fd5621024daa7f5dafda889747b45326ed154aef4b620f6b14de56 |
| `drivers/gpu/drm/amd/amdgpu/sid.h` | dd03da7ad3a67f92a6a4e28b8236f6706b39c33c0f1fdaec5951b17e1b8f25a5 |
| `drivers/gpu/drm/amd/include/amd_pcie.h` | 29fe4042b597af13e02eb6f86f823b6a2f4fc113aee11a699ca260a5873aa0f6 |
| `drivers/gpu/drm/amd/include/amd_shared.h` | 8d139d5ca40b769594fb26c8df3decff11f17384113382459366f17e1104511f |
| `drivers/gpu/drm/amd/include/asic_reg/bif/bif_3_0_d.h` | 0e6bee413f88c97be438f4f18c8f07a5dbb8e8039979c4c1607f461e866202d4 |
| `drivers/gpu/drm/amd/include/asic_reg/bif/bif_3_0_sh_mask.h` | cab80a88defb3359627eb78f607d3bfd978d1179c30333227702df433c22833d |
| `drivers/gpu/drm/amd/include/asic_reg/bif/bif_4_1_d.h` | c8c235b4db9d570668d25c00e114dba3d7875e3838e747b9fa076642cfbe8237 |
| `drivers/gpu/drm/amd/include/asic_reg/dce/dce_6_0_d.h` | 8e0e829fa89c434d05a998376251f90a2005b4fec298c6cd5efbdf1e09f5f208 |
| `drivers/gpu/drm/amd/include/asic_reg/dce/dce_6_0_sh_mask.h` | eb0a59f8b0fbc9cc44e1f3959265d594213ce02fabca0c2e0b6d4d6f614c1b49 |
| `drivers/gpu/drm/amd/include/asic_reg/gca/gfx_6_0_d.h` | 8a237c3dc570df593679b5bcb191a5670f7386bc125d8fbb9b5d149cb26320ad |
| `drivers/gpu/drm/amd/include/asic_reg/gca/gfx_6_0_sh_mask.h` | 8dc363c36bc9739a526019bbd1b46c6a8e1ae117fca346e6bcb1bfdf9861af29 |
| `drivers/gpu/drm/amd/include/asic_reg/gca/gfx_7_2_enum.h` | 4882624c0e6a13d726710a0c957981928522dacee8478200408a0cee5fba18cf |
| `drivers/gpu/drm/amd/include/asic_reg/gmc/gmc_6_0_d.h` | df71d476fdecb8a90ac6ce663469fe5bb72b6b3c179a68ef35fa5a7e9e031ad9 |
| `drivers/gpu/drm/amd/include/asic_reg/gmc/gmc_6_0_sh_mask.h` | f886b842a92781dac8722e7976a8d61273f656dde9aaa657eb3a9f7b46b965cb |
| `drivers/gpu/drm/amd/include/asic_reg/oss/oss_1_0_d.h` | fbd7e984d0da89a2f58a826a7cc2ecde62dc4d8b98998214eaf2b1af2c67911e |
| `drivers/gpu/drm/amd/include/asic_reg/oss/oss_1_0_sh_mask.h` | 76ade00fd4a84701e1afbd96cfec963ae3d60a53df7c94d845a007484a96ae13 |
| `drivers/gpu/drm/amd/include/asic_reg/smu/smu_6_0_d.h` | 37145e723f3a1a47a9ef1747886e1dfc57ab489223ad372ebfee6c7d5a08c22c |
| `drivers/gpu/drm/amd/include/asic_reg/smu/smu_6_0_sh_mask.h` | e1cd222baf465efe1e620e09b741e5bfc7a397a51c48ff338d0cba2e2de17f78 |
| `drivers/gpu/drm/amd/include/asic_reg/uvd/uvd_4_0_d.h` | 066d676702485335d5926e80c130984c99a75c025ed16934108624783e86000f |
| `drivers/gpu/drm/amd/include/atom-bits.h` | d885526a0ebf5f47c4a0daadf3a0c9c6f3281b46d88cc857a98c01e893df6301 |
| `drivers/gpu/drm/amd/include/atom-names.h` | e197bec3d065d70d7a9d4955ae4cceb5988f0a3ebc36646352d8539659176b61 |
| `drivers/gpu/drm/amd/include/atom-types.h` | ca242c70b270fa2fe3e182dce87e7838fe909c44ec8ddefd0df546b1f851e223 |
| `drivers/gpu/drm/amd/include/atombios.h` | 2f543d5518d0a2bfd3a20c0220faac6edf1f1023279c952d503edffc02667dc0 |
| `drivers/gpu/drm/amd/include/atomfirmware.h` | b389f8aed3dc383b9a3273bb7ea2c46234c48febe1e00d35405821ae2d6fee97 |
| `drivers/gpu/drm/amd/include/atomfirmwareid.h` | 9e6bd22e466b4b0d608a61ffb9a424c1b8fcf8b9430fefa2b8671ef356387817 |
| `drivers/gpu/drm/amd/include/dm_pp_interface.h` | e42241735b6b2dc06c0ec7565720a47a9ead041ef6fcb4401d31e59551ab8734 |
| `drivers/gpu/drm/amd/include/kgd_pp_interface.h` | 1a9f13c25a0973e2e076edae8d1bd7fa4aa6e6a541a5fbec509a8b19c54ef333 |
| `drivers/gpu/drm/amd/include/pptable.h` | a3f907e51ad17ce79300ddb7498c0813e929f3fd1afad0817a558d83c3e4be90 |
| `drivers/gpu/drm/amd/include/soc15_ih_clientid.h` | 9797586db00d3d6e0b080032a40b94e266f4290816164d2638602fbf12541ecd |
| `drivers/gpu/drm/amd/include/soc_v1_0_ih_clientid.h` | 38e89c9097bc580feb143ec44e293b0ccb30bfbdc81bcea9841a7295698bae15 |
| `drivers/gpu/drm/amd/pm/inc/amdgpu_dpm.h` | 55289b7aea323b7693c841713d0eff0499dd1559f09b2c91cf7a85ee4818ea71 |
| `drivers/gpu/drm/amd/pm/inc/amdgpu_dpm_internal.h` | b5b43ad4a30afe886526d3d408b9c909116448536a280f2b9d944bee292624b3 |
| `drivers/gpu/drm/amd/pm/inc/amdgpu_pm.h` | c84443315d6e87330f9042079fb0df36050c4e56e819f9f227a1fc41a38fba96 |
| `drivers/gpu/drm/amd/pm/legacy-dpm/legacy_dpm.c` | 8573c267244fa62bf0805ed0d72035ad5a59a4373d9c5da8c0ca7848c508fc31 |
| `drivers/gpu/drm/amd/pm/legacy-dpm/legacy_dpm.h` | cccc43f00e42a879e3f1537de6e0e2e1d2d69446469c3de657449029a6644731 |
| `drivers/gpu/drm/amd/pm/legacy-dpm/ppsmc.h` | 6e8be4bbb44da550c5b556949ee5f7f319898b9198822d4f012e05dab34b8306 |
| `drivers/gpu/drm/amd/pm/legacy-dpm/r600_dpm.h` | a036bba650a4fd4092ac1572d2f8bb80d7cc3e22f62f46aad0bfd80a0b5ecfcd |
| `drivers/gpu/drm/amd/pm/legacy-dpm/si_dpm.c` | f07f187018dcd62cafa8ce1a58eb1d87f686bce73f5eb2289d27caa53601a4dc |
| `drivers/gpu/drm/amd/pm/legacy-dpm/si_dpm.h` | 20a9b8c6c378bd844dfa6295b2e79a454ab0a7d4d81537403cd74f43b7839d30 |
| `drivers/gpu/drm/amd/pm/legacy-dpm/si_smc.c` | bd2c1658f7f2dcdaba57d89d60291d38f47499bc56d902bc6276814e08b92196 |
| `drivers/gpu/drm/amd/pm/legacy-dpm/sislands_smc.h` | 0079ac26296bcdc960c46f7ebdc256d871d7ff9ea0cde33cfc99f46614bae048 |
| `include/drm/amd_asic_type.h` | cea577df48a684246ef00d887350d42b9fa5048b9135ae5e8e93dc9eb94a7809 |
| `include/drm/drm_fixed.h` | b823afbb825492e228c581f60210696dac32ef50c43be3b9d1a3a69041fc0a6d |
| `include/uapi/drm/amdgpu_drm.h` | ac7f6dae44b224f34591152123fbf2047d3486c35d39f3eb818a96ea47a6462a |
| `include/uapi/drm/drm.h` | 51fb1105a52c2085e6bdf4d6a3be347dfe8097d2375d8720d63106cc59f3fb6b |
| `include/uapi/drm/drm_mode.h` | cfa0f3dff969178ec1f30abcb2072feb1a0b9f3aabb55580f3b08a77fd13e1e8 |


Additional unmodified import for current-mode display handover: Linux commit
24a19b953e2a `drivers/gpu/drm/amd/amdgpu/dce_v6_0.c`, SHA-256
3bc398fd3d88f6d8e7d8833c23c1d1520dd9eb9cbfaa69a27735e19da2b01812.
The retained file is a source/reference import; the bounded current-mode adapter
in `driver/shim/core/display.c` uses its vblank/flip sequence and preserves its AMD
MIT license provenance. No connector-training or general modeset port is implied.


## Van Gogh NBIO imports

The retained `/tmp/linux-amd/amd` source cache supplies these unmodified files.
All 72 AMD files already in this import matched that cache byte-for-byte before
adding them. The NBIO function table runs through a bounded read-only bridge
using explicit captured IP discovery metadata; physical boot 21 passed its
memory/revision getters and register-offset queries. The shim header
`amdgpu_nbio.h` retains its upstream function tables and omits the unused
embedded RAS block definition.

| File | sha256 |
|---|---|
| `drivers/gpu/drm/amd/amdgpu/amdgpu_doorbell.h` | 43baa3fc530e3a22f458b2202c1b16db974de53b6d35e45d88514791ee4680a6 |
| `drivers/gpu/drm/amd/amdgpu/nbio_v7_2.c` | d8b85807c1a5db098326c25f5438448c10fedc971eb1f9a5f1054ee0aa45ccbd |
| `drivers/gpu/drm/amd/amdgpu/nbio_v7_2.h` | 4a853adec3ebbe5144a10b2ed4c5af0822ef57b57a15bff1f97f25b4f98d0dbc |
| `drivers/gpu/drm/amd/amdgpu/soc15_common.h` | 3bd3e7f95e5ff9637e4608be639355a3fa82b9dad6635623104f6e084e9bfda6 |
| `drivers/gpu/drm/amd/include/asic_reg/nbio/nbio_7_2_0_offset.h` | b27be322b67223c4e38addeedbbc5fa9612b869e266c023a54f784d45a49ae57 |
| `drivers/gpu/drm/amd/include/asic_reg/nbio/nbio_7_2_0_sh_mask.h` | 8da0f07db36a44c631ba338b6a13da8894593af6e45b2a24018e02a0aad8f4a5 |


Additional unmodified GFXHUB 2.1 and MMHUB 2.3 sources and register headers
from the same Linux 7.3-rc7 cache (commit 24a19b953e2a). The shim provides
fixed buffer placement and the read-only bridge; imported files are unchanged.

| File | sha256 |
|---|---|
| `drivers/gpu/drm/amd/amdgpu/amdgpu_gfxhub.h` | 15eb5958598e864d0cf4c340ec5df01c0213362d0b3c9d1ce1528acca4eaaf35 |
| `drivers/gpu/drm/amd/amdgpu/gfxhub_v2_1.c` | 94b1a294f030020ba2e71849a0762430e6d66839e3ddeee1129bb9862369fe86 |
| `drivers/gpu/drm/amd/amdgpu/gfxhub_v2_1.h` | f344bf372e1ac8798d19ad776c3b6f81612a4185a90811f16130b94b0b116d47 |
| `drivers/gpu/drm/amd/amdgpu/mmhub_v2_3.c` | d119efc78edcefdc830fd41f0538c5c756f3ec5876bfa8f7089498d6e4af829e |
| `drivers/gpu/drm/amd/amdgpu/mmhub_v2_3.h` | dfa7431d8db2f991ea69b0b25d2b1756a2c37bbc160cd831455c4cb9b9887b56 |
| `drivers/gpu/drm/amd/include/asic_reg/gc/gc_10_3_0_default.h` | 5fa196574c17d6603b5d2e89fb38da1ff799be40f967a979b9fe4743b310cc51 |
| `drivers/gpu/drm/amd/include/asic_reg/gc/gc_10_3_0_offset.h` | abd09080e4b06fd2d3e14145e5ceafa580a1987da59f076d2598e8753957b614 |
| `drivers/gpu/drm/amd/include/asic_reg/gc/gc_10_3_0_sh_mask.h` | 96352168616063a2715ee676e8290b99e9fd0596ad442434ab08687450ecbda5 |
| `drivers/gpu/drm/amd/include/asic_reg/mmhub/mmhub_2_3_0_default.h` | 31e0159a7b8e04c580f12b2b5e4dff4e0fb124e804ec04fcbf8ce7d25bf25acc |
| `drivers/gpu/drm/amd/include/asic_reg/mmhub/mmhub_2_3_0_offset.h` | 599b26300e240061fb43a329dc7693af15379d99124c9656312b3b9773003d20 |
| `drivers/gpu/drm/amd/include/asic_reg/mmhub/mmhub_2_3_0_sh_mask.h` | ab7133b05cfc3b4c692dc0c0e0eb06550deb73d37d7d47f2f15972ce5e426cc9 |
| `drivers/gpu/drm/amd/include/navi10_enum.h` | 26bf943bd92a5282814385cf80f3c7ced99ba0c534ae1b932d1bf4293fa2feed |


Additional unmodified GMC 10, ATOM firmware and HDP 5 sources, their
GFXHUB/MMHUB/ATHUB dependencies and headers, from Linux 7.3-rc7 commit
24a19b953e2a. They are byte-identical to the same cached source baseline.

| File | sha256 |
|---|---|
| `drivers/gpu/drm/amd/amdgpu/amdgpu_atomfirmware.c` | de59a1fd434475ce1805dacce31cdcef4f7464cdd463d002c42cf1d86736601c |
| `drivers/gpu/drm/amd/amdgpu/amdgpu_atomfirmware.h` | 012890d4a9f93f7e5c3c368853484146c8b4a1dbc4a9ea25162ebd807f724e1f |
| `drivers/gpu/drm/amd/amdgpu/athub_v2_0.c` | 3b5ca8231971d7c6523f94dd517e6397021a128fe1e0428d55cfe4b422742859 |
| `drivers/gpu/drm/amd/amdgpu/athub_v2_0.h` | 8e72d6b9ca1159ae53ebabcabed30475d776e7b8f4692d146c3a038e8907985a |
| `drivers/gpu/drm/amd/amdgpu/athub_v2_1.c` | 3cd58ec22a1e6a6d26549affd20c7b0b37188198c34c971674da90fe8872a0a8 |
| `drivers/gpu/drm/amd/amdgpu/athub_v2_1.h` | 286bc6c6d53dd1a46edcce85cad2b9968631e6128b773914c3611462a0afc09a |
| `drivers/gpu/drm/amd/amdgpu/gfxhub_v2_0.c` | bf032415958358b04ffb63f699c37bb0457032dcd89d54ad2e1d974526a9e472 |
| `drivers/gpu/drm/amd/amdgpu/gfxhub_v2_0.h` | 71de761cf1bfb23cbb01aa954a58588799b4e8bb419bc64d90f68f775fa82946 |
| `drivers/gpu/drm/amd/amdgpu/gmc_v10_0.c` | 69b5db518f67697d15cdac885a93718d6e1b93386522ca4e323145c2fbb2a344 |
| `drivers/gpu/drm/amd/amdgpu/gmc_v10_0.h` | c730c36ed729266040f7c8924870ba1e570b3d5e5ce620bf45f4b085d2813666 |
| `drivers/gpu/drm/amd/amdgpu/hdp_v5_0.c` | 60dffbbf78b43bd1fabed6630d900af78e0db32a596369ac0fc557266115132b |
| `drivers/gpu/drm/amd/amdgpu/hdp_v5_0.h` | 12161ed1a49a0959140828c132c57ff47d377d0fd8b1607c32c456f0ac00abc0 |
| `drivers/gpu/drm/amd/amdgpu/mmhub_v2_0.c` | 7de8ec66eb7ef33fade89921bac7d39ae95c7182b868b0c6e46526964fe24003 |
| `drivers/gpu/drm/amd/amdgpu/mmhub_v2_0.h` | f8e3d7b6e6912eb7b8d76afab6d3fbc185176294e4b563ba1c32a6254957bc58 |
| `drivers/gpu/drm/amd/amdgpu/nbio_v2_3.h` | 3f2a978fd44a765e0d821d4b56d8b0b512ee223efed6b66ca3036c9e378ad639 |
| `drivers/gpu/drm/amd/amdgpu/nbio_v6_1.h` | aa4038ee733f52bf5416b8b1e7fae24f14a00678f5ae7c1e51ba84efc6a284a3 |
| `drivers/gpu/drm/amd/amdgpu/nbio_v7_0.h` | a7b657001984988b0e43408cc5a32472449a0c76973ea7d2caad2088fcda84d6 |
| `drivers/gpu/drm/amd/amdgpu/nbio_v7_4.h` | 3f33742318ee5bf3a806e97e2b8a1738336feaa39e9d4006fd0afd6626218503 |
| `drivers/gpu/drm/amd/amdgpu/soc15.h` | 60919148939508a57f830313c6ee11d51cec873b88cacf6e7263f2cd56e35bfa |
| `drivers/gpu/drm/amd/amdgpu/soc15d.h` | f39adef602b90ac33036d15a7710e51242ec822f826e8a9823ab466a493325f1 |
| `drivers/gpu/drm/amd/amdgpu/umc_v8_7.h` | 9053d723dc0969cea177325e8984241bbd067c882a3c51c9e858c92c34fef64b |
| `drivers/gpu/drm/amd/include/amdgpu_reg_state.h` | 3aec6d96ed6b6496e3ecfbe4d2f1189b197964c8ac7992be223dd25d324ae5fc |
| `drivers/gpu/drm/amd/include/asic_reg/athub/athub_2_0_0_default.h` | 9ae45d5718ce04569f2f34eaedc63a0cb35bf474358342d32b9fabd17cdd753c |
| `drivers/gpu/drm/amd/include/asic_reg/athub/athub_2_0_0_offset.h` | fb9ac3e80d307f4087ba87261d684811416f3f5e8b873bc0de28d1d6c99c8861 |
| `drivers/gpu/drm/amd/include/asic_reg/athub/athub_2_0_0_sh_mask.h` | b935bca6aa235579ee3014e959861ccdfa24905775e8f952ec16fb10c2593bff |
| `drivers/gpu/drm/amd/include/asic_reg/athub/athub_2_1_0_offset.h` | c6c0fbdfbc43f96407c8b12fd056c3d3cda074ce798e633a4af37e5cb8ca864c |
| `drivers/gpu/drm/amd/include/asic_reg/athub/athub_2_1_0_sh_mask.h` | 2db945b5ac0a3e8b262f0bdcd2b29c34415fe134f7965da980410d1c6e346308 |
| `drivers/gpu/drm/amd/include/asic_reg/dcn/dcn_2_0_0_offset.h` | b32d5cbbf34bb39a93ff7513314db9a44352c9ba7b68d66a265b8b78490360cf |
| `drivers/gpu/drm/amd/include/asic_reg/dcn/dcn_2_0_0_sh_mask.h` | ab89a83137abdb3ffa1ec22d4b813f2a653bfe3945586f8364a2fed3ef3194cd |
| `drivers/gpu/drm/amd/include/asic_reg/gc/gc_10_1_0_default.h` | 71591e59bdc749504017499be70483851534d8c17c76a724f48fdf1ecd0b9124 |
| `drivers/gpu/drm/amd/include/asic_reg/gc/gc_10_1_0_offset.h` | a0ad8bffb3c07ec3824d306aff49c77bc40057f8760aec7a76ee58a60cc8e6a2 |
| `drivers/gpu/drm/amd/include/asic_reg/gc/gc_10_1_0_sh_mask.h` | cba20414ecf02e91bafdcfbff7d4ba686326f0bdaf236d1a883364f08410c167 |
| `drivers/gpu/drm/amd/include/asic_reg/hdp/hdp_5_0_0_offset.h` | ad22bc29e81be169bd6c775311c6087ae89dcc148e69c47ef854496a71204c51 |
| `drivers/gpu/drm/amd/include/asic_reg/hdp/hdp_5_0_0_sh_mask.h` | 79591bdf610c254f6906d900ae8f815b6b4248a2e93f3ff8ec9fe8a44befc03c |
| `drivers/gpu/drm/amd/include/asic_reg/mmhub/mmhub_2_0_0_default.h` | 61409d9a0ace85624a06144d6c80f5882a04341b0c755db7cc024021f0301f41 |
| `drivers/gpu/drm/amd/include/asic_reg/mmhub/mmhub_2_0_0_offset.h` | 8160f69caa71331f305d8b8fc3f82b4c1c213e48a81c529efce47c4c6ea0c291 |
| `drivers/gpu/drm/amd/include/asic_reg/mmhub/mmhub_2_0_0_sh_mask.h` | 90c66fa3730d8450bcdacdaef8ed1d8f525957ce1a75ba5e552f92fef206cdee |
| `drivers/gpu/drm/amd/include/asic_reg/oss/osssys_5_0_0_offset.h` | cfb1f3e0d207e354bb232ff75ecaaaf7002c2ccc2e18520abb6dbfa18373e9ef |
| `drivers/gpu/drm/amd/include/ivsrcid/vmc/irqsrcs_vmc_1_0.h` | dfd9bd398a623299a2af4b68e6dc53cc99e23b4f764c92592668e7fa47f2f8ea |
| `drivers/gpu/drm/amd/include/soc15_hw_ip.h` | c5600b5f4d64c76eae11c2bc28b8c40a316d0b6831a7adfc26ff22a508838813 |


Additional unchanged SDMA 5.2 source, packet/MQD and interrupt-source headers
from Linux 7.3-rc7 commit 24a19b953e2a.

| File | sha256 |
|---|---|
| `drivers/gpu/drm/amd/amdgpu/navi10_sdma_pkt_open.h` | ff093a7c887625f20b21c2e64ee1f464d942c6da36e145cf69e1e9f530d3e01d |
| `drivers/gpu/drm/amd/amdgpu/sdma_common.h` | 1e9d9423508df288bb3804fb42bc060605445dd14d31a5ea9ac5df7e6ce7c80b |
| `drivers/gpu/drm/amd/amdgpu/sdma_v5_2.c` | 4c66e5001f85a619ecebe0f2d4b631a15065e563c390366bb9158b28e1e70b06 |
| `drivers/gpu/drm/amd/amdgpu/sdma_v5_2.h` | cb0cad48195fb83127b1d45f0a0d54b119ea7e8a12684993851c418ee7ee12b6 |
| `drivers/gpu/drm/amd/include/ivsrcid/sdma0/irqsrcs_sdma0_5_0.h` | 5f2729a1f2a65e9d58f7f206c084b1db09d4cd7620f5553429d212a118a446a3 |
| `drivers/gpu/drm/amd/include/ivsrcid/sdma1/irqsrcs_sdma1_5_0.h` | 21e5d44b4482728132b78f32af799abdb4b898580a19d95b79ae40b9b6957ea9 |
| `drivers/gpu/drm/amd/include/ivsrcid/sdma2/irqsrcs_sdma2_5_0.h` | e7a3c79a1ff8cb2ef031d5d63620fe8a28cac2cf8640430f4c4192609d23a34e |
| `drivers/gpu/drm/amd/include/ivsrcid/sdma3/irqsrcs_sdma3_5_0.h` | de2a4d847d63361bfccb49c074da89c57edd4c8860af8a92fb73b5d44b0e5c08 |
| `drivers/gpu/drm/amd/include/v10_structs.h` | 907f1822aae243e49cf1565c46262e0b6064bed678553d497250382759a90059 |


Additional unmodified Navi10 IH source/header and OSSSYS masks from Linux
7.3-rc7 commit 24a19b953e2a.

| File | sha256 |
|---|---|
| `drivers/gpu/drm/amd/amdgpu/navi10_ih.c` | 465cdd203c48d2b35d8ac954354be24eee2b366b96fd11cb90607a1e93ff8563 |
| `drivers/gpu/drm/amd/amdgpu/navi10_ih.h` | f5819ff2537aa55cce3997ded6de49a50398050b808c2df8730ff3dd38459a09 |
| `drivers/gpu/drm/amd/include/asic_reg/oss/osssys_5_0_0_sh_mask.h` | 7de95f6de08d14cae300ecc3614de639cfff3a08623db1e6841c340423a9b7f5 |

Additional unchanged GFX10 and RLC sources and headers from Linux 7.3-rc7
commit 24a19b953e2a. Queue, MQD, doorbell and register-sequence helper bodies
are selected from the same tree in `shim/core/gfx.c`.

| File | sha256 |
|---|---|
| `drivers/gpu/drm/amd/amdgpu/amdgpu_rlc.c` | b0cb9ed35ad99e7ef15e1c229b18903c50a03feb887981f4d823d518894bb370 |
| `drivers/gpu/drm/amd/amdgpu/clearstate_gfx10.h` | e6ca3544dd51a657d9200243be9e6d05c4dcfa052a239dadebbc6cd7409e64cd |
| `drivers/gpu/drm/amd/amdgpu/gfx_v10_0.c` | 3b2013dcb603845c3785fe02fc9aeee848b391f10d462e9384a1e4f370a4fb1b |
| `drivers/gpu/drm/amd/amdgpu/gfx_v10_0.h` | 4fb196dfb9617515c6c4706994aeeaec447ee94cc9492dc9d4c9d895afa1b210 |
| `drivers/gpu/drm/amd/amdgpu/gfx_v10_0_cleaner_shader.h` | abfaa32556e770cc5bcb11c2a794521d76491cdb0648f591219f14f478b1c51a |
| `drivers/gpu/drm/amd/amdgpu/nv.h` | 8c601195260a52f1ec573fdfe42bce66441af093652c444a5f21c29cfcc8ea08 |
| `drivers/gpu/drm/amd/amdgpu/nvd.h` | 0a4de0b61f8be33d83e7dc1af4b96370898af36d211f296daf018e72820ea0eb |
| `drivers/gpu/drm/amd/include/asic_reg/smuio/smuio_11_0_0_offset.h` | 6e56a7eb344d3e68912889a0d8d0356136ded1f97146a2733eb9fd66028ff407 |
| `drivers/gpu/drm/amd/include/asic_reg/smuio/smuio_11_0_0_sh_mask.h` | c54eb7e64aeaab41ed2d79e91b8d075d33d8efe2ccec89748793aa6be0dc45b0 |
| `drivers/gpu/drm/amd/include/ivsrcid/gfx/irqsrcs_gfx_10_1.h` | 940eda0af423d130acb295e2262a3225e766bab994e167619b7238e9cd3bac05 |

Unchanged PSP 11 hardware, packet and mailbox headers from the same
Linux 7.3-rc7 commit 24a19b953e2a. The bounded single-APU command runner and
selected core helpers are in `shim/core/psp.c`.

| File | sha256 |
|---|---|
| `drivers/gpu/drm/amd/amdgpu/psp_gfx_if.h` | e12b7894cc9cb30a7de5e6707d7af60908941e85fcdcd562dc27b58a9d80f6ee |
| `drivers/gpu/drm/amd/amdgpu/psp_v11_0.c` | de669f64d59a8b90b5a313452bd075fb506bcb99837ddc0c543344d0c7ca0af5 |
| `drivers/gpu/drm/amd/amdgpu/psp_v11_0.h` | 4f6323f9504ca150244e78f65134270f5715ff074e2fefa58c89760cca27b28d |
| `drivers/gpu/drm/amd/include/asic_reg/gc/gc_9_0_offset.h` | 5ba77de30c7c0d749b84b79a59866fb067fa02271fb931926d073fffaa681c6c |
| `drivers/gpu/drm/amd/include/asic_reg/mp/mp_11_0_offset.h` | 085538cc9ae20027564682395fd3958dab2553fdf739c101d294f42fd4b63df7 |
| `drivers/gpu/drm/amd/include/asic_reg/mp/mp_11_0_sh_mask.h` | 9f6e5f556511d3b1bf3d27595fbb3a8416a88170af3aa7fbcf56627d67cd7a5c |
| `drivers/gpu/drm/amd/include/asic_reg/nbio/nbio_7_4_offset.h` | 40ac60464b1e99a94a7bd1e87013ff2d242ce4d9e9fba49b977337c7ba1baee7 |
| `drivers/gpu/drm/amd/include/asic_reg/oss/osssys_4_0_offset.h` | 3343107366a30a6bb689ec78ead4c46ddbe46fbbcc6b1d59b6060cc062ddb046 |
| `drivers/gpu/drm/amd/include/asic_reg/oss/osssys_4_0_sh_mask.h` | 9f996a052720a34d5d4d8e06cdc17c72190ed6443c159bbae78fd3879d964c6e |
| `drivers/gpu/drm/amd/include/asic_reg/sdma0/sdma0_4_0_offset.h` | 4778572bcc912eb2f928e55e307db2e93fdc7beb7157ab07e1c54bb0595f9aae |
| `drivers/gpu/drm/amd/pm/swsmu/inc/pmfw_if/smu_v11_5_ppsmc.h` | 37cb775fce8e5538955905ab28a5d1eff7a3226ea474cb301a96bbacc3d5a394 |

## Van Gogh SMU power management interface

Unmodified firmware interface headers from the same Linux 7.3-rc7 commit
24a19b953e2a. The bounded adapter in `driver/shim/core/vangogh_pm.c` follows
`smu_cmn.c` table/mailbox ordering and `smu11/vangogh_ppt.c` clock limits and
metrics layout selection. The platform SMU firmware remains running, as in
Linux’s APU direct-load path; this does not enable GFXOFF or GPU suspend.

| File | sha256 |
|---|---|
| `drivers/gpu/drm/amd/pm/swsmu/inc/pmfw_if/smu11_driver_if_vangogh.h` | d3974daf644ac34a09a79144e2d6a8c3b72f91f61887b283b5a5a74140c989c5 |
| `drivers/gpu/drm/amd/pm/swsmu/inc/pmfw_if/smu_v11_5_pmfw.h` | a356c9a974cbacd66bd4799e83ffad3d6566097bf5c26d48bbcc95bf60f5f2ce |

The native `SIGUSR1` SMU diagnostic also follows the same pinned Linux
`pm/swsmu/smu11/vangogh_ppt.c`: `vangogh_emit_clk_levels` queries
`GetGfxclkFrequency`, while `vangogh_get_gpu_metrics_v2_4` exposes separate
current/average metrics. The helper queries features and refreshes the existing
metrics buffer under its mutex, without policy writes or normal-loop polling.
Unknown metric units remain raw. Primary source and exact snapshot evidence:
`results/deck-20261104/gpu-smu-diag-1/` and `boot85/`.

| Reference (no additional C import) | sha256 |
|---|---|
| `drivers/gpu/drm/amd/pm/swsmu/smu11/vangogh_ppt.c` | 06bfecc934bcd3aead979093e9f4ad7febdf21d7e038f6d5d0186789d9b17dcb |
| `drivers/gpu/drm/amd/pm/swsmu/inc/pmfw_if/smu_v11_5_ppsmc.h` | 37cb775fce8e5538955905ab28a5d1eff7a3226ea474cb301a96bbacc3d5a394 |

## DCN301 read-only readiness register definitions

Unmodified Linux 7.3-rc7 commit 24a19b953e2a offset definitions. The register
whitelist in `driver/gpud/src/dcn_status.rs` is verified against this file by
host tests. No display hardware block, modeset or link training is imported
by this diagnostic. Field/read semantics also follow the same commit’s
`dcn_3_0_1_sh_mask.h`, `dmub_dcn20.c`, `dcn10_optc.c`,
`dcn20_link_encoder.c` and `dcn301_panel_cntl.c`.

| File | sha256 |
|---|---|
| `drivers/gpu/drm/amd/include/asic_reg/dcn/dcn_3_0_1_offset.h` | 767140f3316706005ab2c00c0f6f48dcf8f4c17e97d1a78576a030fa9d007e0d |

## DMUB service

Unmodified Linux 7.3-rc7 commit 24a19b953e2a files for the display microcontroller. `driver/shim/core/dmub.c` is the
native side. Other ASICs' DMUB functions, referenced by `dmub_srv.c`, are stubs in `driver/shim/core/dmub_other_asics.c`.

| File | sha256 |
|---|---|
| `drivers/gpu/drm/amd/display/dc/dc_ddc_types.h` | 4fbfe303430d9d2a08873c474efec99770c8185f9c4b6a7570029e18ce9f894d |
| `drivers/gpu/drm/amd/display/dc/dc_dp_types.h` | c551d8a21ce2171189d17da8467bb02a7ad2dc22b5e80686da263fab9ded5b26 |
| `drivers/gpu/drm/amd/display/dc/dc_hdmi_types.h` | 0bab1eb048ad28c26641b1a4502d5449c625419ee19ff6fb1b4eb0ad3ca11a67 |
| `drivers/gpu/drm/amd/display/dc/dc_hw_types.h` | b3dce150852433fc03bf927f2f0747bf278b27ae2a05ca7f819388851578507b |
| `drivers/gpu/drm/amd/display/dc/dc_types.h` | 05a8e1c7122f5094e323126752dea67813d799090b18ecba17c8bbfe46a3c3a1 |
| `drivers/gpu/drm/amd/display/dc/dm_cp_psp.h` | 38c73cfcab47f1ca0f11ca323c0901de9a605a06603c34c644ee6e0d6bb8de4a |
| `drivers/gpu/drm/amd/display/dc/irq_types.h` | 10dd7afa49e6d5a697c0728c5bb835ac2abd1eb947c212c9b7450d725b483c7d |
| `drivers/gpu/drm/amd/display/dc/os_types.h` | 21db11053a1a37766eb3e200796caff45c7fafebff5a0f0dbe1384727090da02 |
| `drivers/gpu/drm/amd/display/dmub/dmub_srv.h` | b53b03327932c06809f503a72f132aef699283a0da02ace0a76eaedb930af665 |
| `drivers/gpu/drm/amd/display/dmub/dmub_srv_stat.h` | 340accc6049e2b677edd342ecb6a1ca47756860c7b6bd2428832493327029940 |
| `drivers/gpu/drm/amd/display/dmub/inc/dmub_cmd.h` | 49e149cb2f349037fa269bac7c287c4b2f97d0feb51572841f38f1e29ba236cc |
| `drivers/gpu/drm/amd/display/dmub/inc/dmub_trace_buffer.h` | 9d28a62396fdf15c6dcaeea7874ce26224a84ef31e8f0dae0a213b3543c8a923 |
| `drivers/gpu/drm/amd/display/dmub/src/dmub_dcn20.c` | bb269012538d48ea646c1c530a719ea81d467f6beda210b4163707ec7935af6d |
| `drivers/gpu/drm/amd/display/dmub/src/dmub_dcn20.h` | 3e00d0698249cb96ab8938cf7f05f37422c723b8c45f4d7d83636d357a4ca0ed |
| `drivers/gpu/drm/amd/display/dmub/src/dmub_dcn21.h` | 43433e50be96f2c568391b5586f8d66132fb530c9893149a9fbf34ee355658b9 |
| `drivers/gpu/drm/amd/display/dmub/src/dmub_dcn30.c` | 07c898fa5f08b15c8d84436b40e499adb33f9853a21bb3ba84d7ba342761f056 |
| `drivers/gpu/drm/amd/display/dmub/src/dmub_dcn30.h` | f330862c86dac1bbbbc4b7a7dc08bb54c18f458c5b6ae61c398dfe395461e30e |
| `drivers/gpu/drm/amd/display/dmub/src/dmub_dcn301.c` | f5ee2793a2beebf5c7887502f995e7ffda23e93223d7b2fba91e136e9d2eeec3 |
| `drivers/gpu/drm/amd/display/dmub/src/dmub_dcn301.h` | c08ff7d7c31e7ed9d51a525e9e8eaa69357640f00e9dfb000d96f71897d3ea7f |
| `drivers/gpu/drm/amd/display/dmub/src/dmub_dcn302.h` | 8814e03a5f71ef811e345816d4d7456460ff5cea177974f2da85fefc4a62c29b |
| `drivers/gpu/drm/amd/display/dmub/src/dmub_dcn303.h` | 0d08bdb560a49028075d70b1e1fd25de134210483313955081c1e38c0eb526d8 |
| `drivers/gpu/drm/amd/display/dmub/src/dmub_dcn31.h` | cb15ad2f4e02a1f276e78e8a786338139412875f67fe3f638217709333313401 |
| `drivers/gpu/drm/amd/display/dmub/src/dmub_dcn314.h` | 7724cef77a8231f5d0e2d174fd3b399a77d201a9f6c16e93386d2254c6624091 |
| `drivers/gpu/drm/amd/display/dmub/src/dmub_dcn315.h` | 2ac45c7e0c2bf67383967414c79e0f7e65542a73609233fb35e6264d581b1265 |
| `drivers/gpu/drm/amd/display/dmub/src/dmub_dcn316.h` | 3c90414a077862ecf4d691bc1d4219a05bbd2615488f6f2b633a2a6dd08e3443 |
| `drivers/gpu/drm/amd/display/dmub/src/dmub_dcn32.h` | b30e56ff4658851b481beea10047478b58760ecbc1639a454c3f0df7006f4fc4 |
| `drivers/gpu/drm/amd/display/dmub/src/dmub_dcn35.h` | 8068da20bf96547d9a98596275c75eb4776e7b63dcb4e389e0c7234968db852a |
| `drivers/gpu/drm/amd/display/dmub/src/dmub_dcn351.h` | 23faf84a5399bf2436f9f5f7164984648102139392e9f4a512a44d33791ad622 |
| `drivers/gpu/drm/amd/display/dmub/src/dmub_dcn36.h` | 25f2ff139d92f217b5ed792f5b37d1a1250c060a54c915b550c38374f2f340af |
| `drivers/gpu/drm/amd/display/dmub/src/dmub_dcn401.h` | 9fcd2e3fb8c8f180a39751c4a9150ae764abe99872aea84b7657612faac56c52 |
| `drivers/gpu/drm/amd/display/dmub/src/dmub_dcn42.h` | c27f97e14c5bb81693e7d6c6de1b971b42534b14c3a814f52112f6a405210fb2 |
| `drivers/gpu/drm/amd/display/dmub/src/dmub_dcn42b.h` | 8a69b1a304e8f01e8e8d8c03d1ba1697cffbe4ca0d6f0efaeef8dade8e8b1398 |
| `drivers/gpu/drm/amd/display/dmub/src/dmub_dcn60.h` | 2b4dfbe3558a45f435cba74737f99195f4700b6f5d7353981f6739264f9297f6 |
| `drivers/gpu/drm/amd/display/dmub/src/dmub_reg.c` | eb00110a2753b4cf0cecb6d3f12f92ed00b6c3d35853818fd9920f887b549cb0 |
| `drivers/gpu/drm/amd/display/dmub/src/dmub_reg.h` | 8d06d2d6117c3107a80724b537b552b73ed21d71db282c53a9ee2b867385ef1f |
| `drivers/gpu/drm/amd/display/dmub/src/dmub_srv.c` | 147dafa31989525eb3ee477ea370d295dcb23ece7e9304a14bfa3d28e527b24f |
| `drivers/gpu/drm/amd/display/include/dal_types.h` | 5e0c2aea418e68541bc6de0a30536289b1248aa853cd78a82fbfdf1882f648a5 |
| `drivers/gpu/drm/amd/display/include/fixed31_32.h` | dc33f8df7929cc8efad6e625700f12829a1be870d2ad50977e9d48fa9c5f24a0 |
| `drivers/gpu/drm/amd/display/include/grph_object_ctrl_defs.h` | e52eefcf7d642fef61a53b5e1f8817d25a9c36c949dbe46ef145f0c4372a679e |
| `drivers/gpu/drm/amd/display/include/grph_object_defs.h` | ef112a3b1338225c65f1117a70e528ecb3367b85859244279e63807fbdba4ead |
| `drivers/gpu/drm/amd/display/include/grph_object_id.h` | 4b02583978ce86eb4022aa02c88ace41ce753bfe8a3456a77a9e8df7aab354ca |
| `drivers/gpu/drm/amd/display/include/signal_types.h` | df6c423456158ebf618188281fbc567f99957f3f3d3b65d76d6ad211903fbb1d |
| `drivers/gpu/drm/amd/include/asic_reg/dcn/dcn_3_0_0_offset.h` | 285a961103ab7b6f5b470804e7f33abe32568e74efe4fe777098ac0a7ba8275f |
| `drivers/gpu/drm/amd/include/asic_reg/dcn/dcn_3_0_0_sh_mask.h` | 518b5078c8811b6bc14f5564e1cc577bea5c2c94577e70ef8c1d714f3425f960 |
| `drivers/gpu/drm/amd/include/asic_reg/dcn/dcn_3_0_1_sh_mask.h` | 36f3cdcf18fdceffa3d9f3d3b9804b9ee856dda6312046289f17046d82b162a1 |
| `drivers/gpu/drm/amd/include/cgs_common.h` | aa104e8465ca6a447315fd0658c6951ca019945af5b68d8aaee90e1b890a5bee |
| `drivers/gpu/drm/amd/include/sienna_cichlid_ip_offset.h` | 27ce382f43a5df3fffdfb5abdaafc85dc8beb940f68e6b10f52f5731068f3bbd |
| `drivers/gpu/drm/amd/include/vangogh_ip_offset.h` | 596b3964f6abb2a7d5218ab2f27149a38c5ec91e6615f0dffec9c5e5f759caff |
| `drivers/gpu/drm/amd/include/vega10_ip_offset.h` | 0eafce93ac395bf5d20fdb2a227fc320ec21d3d67be8c4f0d252cfe1ee9dbead |
