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

## Display Core

Unmodified Linux 7.3-rc7 files for Display Core on DCN 3.0.1, byte-compared with the snapshot named at the top of this
file. `driver/shim/core/dc_dm.c` and `dc_dm_services.c` are the native side, and `driver/shim/include/dc/` holds its
configuration and shim headers. Code for other ASICs, which these files reference, is stubbed in
`driver/shim/core/dc_other_asics.c`. `driver/gpud/build.rs` lists what is compiled; the rest here are headers.
Upstream gives `dce/dmub_abm_cacp.c`, `dce/dmub_abm_cacp.h` and `modules/inc/mod_power.h` only an AMD copyright line,
without the permission text the other files carry.

| File | sha256 |
|---|---|
| `drivers/gpu/drm/amd/display/amdgpu_dm/dc_fpu.h` | d0d73749c3802a1f45a91bcaa9e340dc95511b923f5f5898f8212e747d1a85aa |
| `drivers/gpu/drm/amd/display/dc/basics/conversion.c` | 91a5eb58bfa4c31fdc68b493a36086dc482167fe094af44f65bd5ad90b00ced0 |
| `drivers/gpu/drm/amd/display/dc/basics/conversion.h` | dbbf9b6d70b6008100c3172525ce831e4305ca5fdfeab50ffb57acb843e0f312 |
| `drivers/gpu/drm/amd/display/dc/basics/custom_float.c` | caaf2ea8de2b64a000e5b3ed32b71d4ece751ff8cde0887e16c71bdb8996b030 |
| `drivers/gpu/drm/amd/display/dc/basics/dc_common.c` | 6e75d1911623a38f4db0dd5e9f8a6489b3c9359c6e4853d04c09641b7aaabe58 |
| `drivers/gpu/drm/amd/display/dc/basics/dc_common.h` | de4c3629e776d0310e51b93b4e7d89d5d693fddf4c7d8c21d481dd25d555e880 |
| `drivers/gpu/drm/amd/display/dc/basics/fixpt31_32.c` | fdc0f95c99b0bda544cfad16285430c1325d9fff896a9f9b3b83ae51a56fea8d |
| `drivers/gpu/drm/amd/display/dc/basics/vector.c` | 59de59332c7f49d8372e82abc3af7a5d8f7cf11333c9e536a9486f475b21d103 |
| `drivers/gpu/drm/amd/display/dc/bios/bios_parser.h` | d0e965ac0f1921fb82b68f5aa3910932db4b6f771f72a179213182ce1d46e1e8 |
| `drivers/gpu/drm/amd/display/dc/bios/bios_parser2.c` | e556865f43beb1d80d8de6a5f25df6164379b8e18881ee4455ffe50295267161 |
| `drivers/gpu/drm/amd/display/dc/bios/bios_parser2.h` | 9ce4b271ff1a06cfbcd74d9afa9bd26b097fd9f6310f3ac83a3b909a7195fd64 |
| `drivers/gpu/drm/amd/display/dc/bios/bios_parser_common.c` | 6d974b7fa9b97c4d8a0610a31875753f55e7352baf346b0fb20e8805a85e756f |
| `drivers/gpu/drm/amd/display/dc/bios/bios_parser_common.h` | 674bc1132e0ef841f2075c7da277c7c75856f09d19e0fcb5e5940abee839b8cc |
| `drivers/gpu/drm/amd/display/dc/bios/bios_parser_helper.c` | 2dbb5402c89ceab9f258b82cd18c3f8832ef893812f8668acee6dbd4c8279a25 |
| `drivers/gpu/drm/amd/display/dc/bios/bios_parser_helper.h` | 6523460077539cba727a631bd44ccf23f6b36944fd875a3a04329b2cc13182af |
| `drivers/gpu/drm/amd/display/dc/bios/bios_parser_interface.c` | 13fe2c0d644aecb3cbffb7fd2b291d7c78276342061dfc3cc967c80d5456b966 |
| `drivers/gpu/drm/amd/display/dc/bios/bios_parser_types_internal.h` | efe44ea72227091fc3f574c8a67f21840787a060c8dbe2fc4c21ba22a16fba3d |
| `drivers/gpu/drm/amd/display/dc/bios/bios_parser_types_internal2.h` | 780d33074ff7d68a0037273bda37b3cc487af66ab1598758be2fbfe1713d692a |
| `drivers/gpu/drm/amd/display/dc/bios/command_table.h` | 7e804e8a88e2bb146f0d927665c9c84bcf808046ee52955b38fc5e44eb3d3a23 |
| `drivers/gpu/drm/amd/display/dc/bios/command_table2.c` | 4ef1ea20ed242ac4f44c699641572d413e6741b8ae029837ba48edcab4684eb2 |
| `drivers/gpu/drm/amd/display/dc/bios/command_table2.h` | 6875207122f616224b34ea1b651e561d3e1973583f76868dc54f60417d7a6f1e |
| `drivers/gpu/drm/amd/display/dc/bios/command_table_helper.c` | c156e2fffa99dec08672f63b46f82f35d4aaf80502dd79b8effb49cfd801f820 |
| `drivers/gpu/drm/amd/display/dc/bios/command_table_helper.h` | 04caedeb7c4c0115f37af074ce607f4abcf3036a40be0c0429971213ce48fd6e |
| `drivers/gpu/drm/amd/display/dc/bios/command_table_helper2.c` | b36b6d199432651c5077c6a0f4e68b02c422fda0606eb9d147781caa6368937a |
| `drivers/gpu/drm/amd/display/dc/bios/command_table_helper2.h` | 006d57563771263c15c74d0c80398be66f2f819c418cbdf5c2578e5b27d53945 |
| `drivers/gpu/drm/amd/display/dc/bios/command_table_helper_struct.h` | 6d7ee204a6e1ada6db47a1fd931fde785d353a11c1d445c803f7bf5859a3fe50 |
| `drivers/gpu/drm/amd/display/dc/bios/dce110/command_table_helper_dce110.h` | c429e90bae66a155fb81bdbe4b91c26555cdf09193e83b7270d51c04435747b7 |
| `drivers/gpu/drm/amd/display/dc/bios/dce112/command_table_helper2_dce112.c` | 3b0b7c2c53b40bcf5356d216c6a1aae1ce0ea36b7fb2fc1d0ca3a3d3b70ac62a |
| `drivers/gpu/drm/amd/display/dc/bios/dce112/command_table_helper2_dce112.h` | 72c83fa23adbbd747f83be6feaa8f4195728c121f11e6f7be10fa7c978b580e4 |
| `drivers/gpu/drm/amd/display/dc/bios/dce112/command_table_helper_dce112.h` | c6516f99c85a0472a8c694f2a83b06b1517c60c517130ff40579e682dbd68685 |
| `drivers/gpu/drm/amd/display/dc/bios/dce80/command_table_helper_dce80.h` | 4dc188565d1f380c4da09e4831b9686754376c89becf86ec2fd358e019c335ff |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/clk_mgr.c` | 37c0956b8e0238330d8e96106f04cb7ecc05d23305acc92796c64ea72305e739 |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/dce100/dce_clk_mgr.c` | 20c5ce509cd76227be961ba39cb7b9e37ef3b2a94b15de092cd3d1b80102bd1a |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/dce100/dce_clk_mgr.h` | 0019bc35bc3c7804676ca96142704f7845feef64e3bcbce5b6c3fd2c352e4f93 |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/dce110/dce110_clk_mgr.c` | 4413df1b83f58ac262d39868e53306602f153e32155031b7e241270345275440 |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/dce110/dce110_clk_mgr.h` | 6daff29504d0ef71c2f392ca0f74c80b11115b16286348ae043ca2896b6e7399 |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/dce112/dce112_clk_mgr.h` | 47bb60b2f602424649c4f13cb50484bde4de34ebdb15e3870cc3b4c0d6434151 |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/dce120/dce120_clk_mgr.h` | 4b7ac37df68e764d9b0843a7d47d3516ddc376b1df13567f7ab431d6224ca0a0 |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/dcn10/rv1_clk_mgr.h` | 3dc61716aa1842ecb1d613e4c3ba7e16170ad8420dadf9afd43e0dea4b5ed34a |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/dcn10/rv2_clk_mgr.h` | abd19c08654c905d8e6e7918dccfaad1f84fae39996f6ee6f39058201ff63637 |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/dcn20/dcn20_clk_mgr.c` | ecde19b268aabbc6b2a5542e5406a1c466bcd8a3d8c8ec114c0aac46966cc4b1 |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/dcn20/dcn20_clk_mgr.h` | d3371fa6940f42ec449fe3a1c07c3de8f9aeeba024402dafbb1f37f30bd2d009 |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/dcn201/dcn201_clk_mgr.h` | 8172705655e6e9062e3599cbde90b52170c9274e97309700c0360c07be98626c |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/dcn21/rn_clk_mgr.h` | 86638d0e0048e43a880be73d0e3b9c912fbecefd4f9e63afef4b5f87b0fcd6a5 |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/dcn30/dcn30_clk_mgr.h` | b12b3e81171be9092bdc4216aa316a5facda16fb01b200f3f7193a2655ee4456 |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/dcn30/dcn30_smu11_driver_if.h` | c8950fd6500d7946d4fd87b0cef8a383b7f6f83c50ccbf073ce75a1183badbf9 |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/dcn301/dcn301_smu.c` | 411de1efac78a390605089c8ceccf719fd67d1e2b5338e3e2139397b79cfd1d3 |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/dcn301/dcn301_smu.h` | 28654d6839d76f3ea8a64a308b12337cb802fe3b5d46d6e17ad172bda67100c6 |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/dcn301/vg_clk_mgr.c` | 34beb82686891a109b67843d6dda83d58a5790ed151382768945d0f9e8f2adca |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/dcn301/vg_clk_mgr.h` | 282abdbbb83a3ee63fa66d60ea2d9909c600f805113e9093239681d6d818875d |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/dcn31/dcn31_clk_mgr.h` | 53931f73e1756b0f9f7d4f015dfbcb73fdc3da73895d3a6d2a7e13b3ed5d3f51 |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/dcn314/dcn314_clk_mgr.h` | c5be1f5489e2de201fe739b94a89e0794c02674d1cee61c72a2677015798cb50 |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/dcn315/dcn315_clk_mgr.h` | a39583be06516979f53becadeeecdb0dfc360b68754543551bc2058da9abca52 |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/dcn316/dcn316_clk_mgr.h` | 922e056c6aab945d4c519a83b370957e8cd66f9922c4016c52fe1a3af73425fa |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/dcn32/dcn32_clk_mgr.h` | 49b7b9e815edf6d5fc21669236063c1569508207bb942936d5eeeb439e516c10 |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/dcn35/dcn35_clk_mgr.h` | 34b693e99933d67e22e143302e3f94f51138c7394dea8c537941c61c484bc98c |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/dcn401/dcn401_clk_mgr.h` | a8cf6f4865124b2409d25b5d6c1d2f028ee4186357f2f1d5aff1ea29fb4f31cb |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/dcn42/dcn42_clk_mgr.h` | de9d5a386739a550f6203790d1d8fe4904be80d55c7c3d47784225c6e968e4fa |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/dcn42b/dcn42b_clk_mgr.h` | 2e144c5d1f95122b6d50d1e8aa354b0ab56dc0863ddd8b5b8c76637e60293f70 |
| `drivers/gpu/drm/amd/display/dc/clk_mgr/dcn60/dcn60_clk_mgr.h` | eff18ca36b29829b963e030329c18b773e6fe35551073650a9277915aef99e86 |
| `drivers/gpu/drm/amd/display/dc/core/dc.c` | c50fe5c17ae799b8c1db31daad166a49b59371c34c6dbada0d25ee0e28a1f8c5 |
| `drivers/gpu/drm/amd/display/dc/core/dc_debug.c` | 8e668b8a0575faa3de9954a469852e9ebba396c6eaaf4a79fbd9f4312fc24193 |
| `drivers/gpu/drm/amd/display/dc/core/dc_hw_sequencer.c` | 6bbdff0610d41b5f57da14c55d2eff73ca6b38b079e9bde15f3a78b8a3113f7e |
| `drivers/gpu/drm/amd/display/dc/core/dc_link_enc_cfg.c` | 79648197b446edc1417f4a40871d22d08d9de38a29464c7bbfea6f8095bd917f |
| `drivers/gpu/drm/amd/display/dc/core/dc_link_exports.c` | c85e1f7da432b36307acc9584c273b6c7b05e2d37b66631f5bffe147a8b267f4 |
| `drivers/gpu/drm/amd/display/dc/core/dc_resource.c` | 78ce761d68c173bd640f77cf298f388a609905ad7ce56cbf93e305e8296574ee |
| `drivers/gpu/drm/amd/display/dc/core/dc_sink.c` | 9675546f4adf837d918a2bc01425620bbd7b21a47d107e5b7ff5f93d541e7d62 |
| `drivers/gpu/drm/amd/display/dc/core/dc_stat.c` | bd9a1cc0caf51bba53ae9f4842fcd4982cc44397212d25b164c063289cb59ed1 |
| `drivers/gpu/drm/amd/display/dc/core/dc_state.c` | ccd53aa3aed7a7ac4b378f986329d23cbb95242856fd6d92eeaad20c5295bc7f |
| `drivers/gpu/drm/amd/display/dc/core/dc_stream.c` | 2b8945503fb8e5290e6e2b9c4743e2b547eced170db3face11cc107418388a94 |
| `drivers/gpu/drm/amd/display/dc/core/dc_surface.c` | d45c43386d003666e503eecbbedcdbb427b4434991c724d77d64fd7b9884dc09 |
| `drivers/gpu/drm/amd/display/dc/core/dc_vm_helper.c` | 5f01908fc47b0b94347310f5c8cc8e33f0e51d75e1476e1230c3b6167747fc10 |
| `drivers/gpu/drm/amd/display/dc/dc.h` | 84d957fa4d49b1decbd79074ba54b24a81ce5aacde37004d502c245f0ad4866a |
| `drivers/gpu/drm/amd/display/dc/dc_bios_types.h` | 01a2b2b3a81db298937fc2afec535239ffce61bf473af9e4a1537c98547c5ea9 |
| `drivers/gpu/drm/amd/display/dc/dc_dmub_srv.c` | 5125b28a595a383739a3a6c38a7d5725fe362360420a28f0bb19f55050e4736a |
| `drivers/gpu/drm/amd/display/dc/dc_dmub_srv.h` | 41f14f66d6dc9794977c2e0d007c5a27d48fd82bc324141dbeec77126ac00d00 |
| `drivers/gpu/drm/amd/display/dc/dc_dsc.h` | e6d9bff0c67f6b903efa1afcf51da136632b329414b5f397f1aacb68545124a8 |
| `drivers/gpu/drm/amd/display/dc/dc_helper.c` | 8ce7088cac4b7674858a28f2254a069089889fa7bf1679431ce860bc74dca069 |
| `drivers/gpu/drm/amd/display/dc/dc_plane.h` | 6fa3377278ff53d59eddf4a2ffb29c8a5dfafbde154ccee3532cb97b22e3339d |
| `drivers/gpu/drm/amd/display/dc/dc_plane_priv.h` | 4a282ac1728c051d4efda6bad70d018baf1bdeea24488baf6bc825375f2fc5e5 |
| `drivers/gpu/drm/amd/display/dc/dc_probe.h` | 8b3a0fa9dfc6be52d15d7cdf4c9998a000f7bb0f45ad880cb2ca325ce7978657 |
| `drivers/gpu/drm/amd/display/dc/dc_spl_translate.h` | 39bdaf0cf286ec0a553a8df5b3e7fa1189b9cf79c6f2fa84d2c94ae035d42f12 |
| `drivers/gpu/drm/amd/display/dc/dc_stat.h` | e1b8e59d78d87b02ac3c463097bc7fefe3e9b44f509f5953640ed46dc386e471 |
| `drivers/gpu/drm/amd/display/dc/dc_state.h` | 75c55d9954b8f8360486486202d4c7a6faf003d735af54c10b96d3e726287e14 |
| `drivers/gpu/drm/amd/display/dc/dc_state_priv.h` | f03965a8b84504b48ebb8382ae15a6b552281abe96e334e709cf6a0eb264709a |
| `drivers/gpu/drm/amd/display/dc/dc_stream.h` | 5d62e95f09c3d75dd3736cc06175fd5d5cedc5fb3f54413dbd7ba97d0e0e3fd6 |
| `drivers/gpu/drm/amd/display/dc/dc_stream_priv.h` | 83255ce5a10d8de0739a2db44eb3ec6441d3403d50049661c8562268f553f473 |
| `drivers/gpu/drm/amd/display/dc/dc_trace.h` | cd1b58eadc3db78b166197b2602d9f8b75071014adc1b51bef869721f828f859 |
| `drivers/gpu/drm/amd/display/dc/dccg/dcn20/dcn20_dccg.c` | 79ee6de1d52782633125a4c33d6bc30ecf8d9fc01dc768cf90a4f9217a68b8d0 |
| `drivers/gpu/drm/amd/display/dc/dccg/dcn20/dcn20_dccg.h` | 7046e34f10ec7359c9a3555d13088568d83a28442037d49441121d4697f2b309 |
| `drivers/gpu/drm/amd/display/dc/dccg/dcn30/dcn30_dccg.h` | ce99b4d7ab892161fc46a331a0e4a0d047f5e0b97fb6ceb20f91f4c6da69fff2 |
| `drivers/gpu/drm/amd/display/dc/dccg/dcn301/dcn301_dccg.c` | 899f5e0f38b6d6b042a495d7acb11551afe8c727f2ef552fb9a729e1fc7e41f5 |
| `drivers/gpu/drm/amd/display/dc/dccg/dcn301/dcn301_dccg.h` | a345c1280f086daa642989b8fe51d52bc1a5ae6bdf11d5be9913cd27bc003f60 |
| `drivers/gpu/drm/amd/display/dc/dce/dce_abm.c` | 4e28814e5254f2b6f1e7604dd7b2f1abd110ec5e05a22c9c647857b26033b41c |
| `drivers/gpu/drm/amd/display/dc/dce/dce_abm.h` | d0010e1e9da87b096e6f36968f9b6223f0c13fee7c1bb9f51bea4d6c7b4809f0 |
| `drivers/gpu/drm/amd/display/dc/dce/dce_audio.c` | 0a8dc21adddfa77ddbc07748d6a40cd384531ec43aeae9210a1b4fbaddf93938 |
| `drivers/gpu/drm/amd/display/dc/dce/dce_audio.h` | 6e765253026a6bdbe8c300fc294dd72770f8d5ac8a4886e0ef9275ee3e6ed4db |
| `drivers/gpu/drm/amd/display/dc/dce/dce_aux.c` | b18d19c65407a83015f6fbedddb1d8666f5ef7d2bda893a3e2c3f7556242a5e2 |
| `drivers/gpu/drm/amd/display/dc/dce/dce_aux.h` | c67e0af1209eeba981ca353ec82a262d371e824c2d672214372d6b6269f8f063 |
| `drivers/gpu/drm/amd/display/dc/dce/dce_clock_source.c` | 39bc0507d50ff365c1040bddf102936f25e33a1fe6e20cb1ee6f01aa8b99bab1 |
| `drivers/gpu/drm/amd/display/dc/dce/dce_clock_source.h` | af2e87c5feda4c5718fe4735ea2afbce65f2698cb44a82ab00fea3308a350b4f |
| `drivers/gpu/drm/amd/display/dc/dce/dce_dmcu.h` | 732c9f4d42440363786afb18f78ff6caf68c129305afe83ef26bd2fee25a1830 |
| `drivers/gpu/drm/amd/display/dc/dce/dce_i2c.c` | edf2e94ae69ef8d8ae158d969b9b06e2aeca6f326377fba00166c3d151eede17 |
| `drivers/gpu/drm/amd/display/dc/dce/dce_i2c.h` | 78d88bb1c3f374ba9597a6ff3335e6b84d3049e31e48f97bd768350fbcf91f04 |
| `drivers/gpu/drm/amd/display/dc/dce/dce_i2c_hw.c` | 72ca9d289baf7f35f87b4969a2fc644afb25586eea7f83e2126b4f3237b3d775 |
| `drivers/gpu/drm/amd/display/dc/dce/dce_i2c_hw.h` | 564cce137d26fa975dd83674984d9f8c10cf24d7431e081750cf1cd5561f5c5b |
| `drivers/gpu/drm/amd/display/dc/dce/dce_i2c_sw.c` | c74b198ccd432006eeb998251d88936ffc81a511dfddee06c93f1d869d442665 |
| `drivers/gpu/drm/amd/display/dc/dce/dce_i2c_sw.h` | 558bcaff24f7c6ae8fff017223f20cfaedaa1daf5f62fd970c4851ddb6b5a407 |
| `drivers/gpu/drm/amd/display/dc/dce/dce_ipp.h` | 625782f997052d8d27fc0a602d3a430d3de63ae6fe5e94c08a5a1ba71c2e3506 |
| `drivers/gpu/drm/amd/display/dc/dce/dce_link_encoder.h` | 345203d5668c6abe8358817c4cfc4cf386bb41593d5b1842d809365553b62f40 |
| `drivers/gpu/drm/amd/display/dc/dce/dce_mem_input.h` | 846bdc6cb8e252c63ecf29ea932dbf5125ebdeb4303ee61b30af3ee7b0fceb52 |
| `drivers/gpu/drm/amd/display/dc/dce/dce_opp.h` | c5420be81be3d92bbcb36df1c487767ddd425bcb62d1f5bf766161979c0821dd |
| `drivers/gpu/drm/amd/display/dc/dce/dce_panel_cntl.h` | 69cf4373a1b4aa1353257b2e5501a66afc1606b5d3aee41f3a9511e0ff050da8 |
| `drivers/gpu/drm/amd/display/dc/dce/dce_scl_filters.c` | 60fb97146a82421ff2e971e2c719a0eea2d8aa9f676e380da1be8f950601c892 |
| `drivers/gpu/drm/amd/display/dc/dce/dce_stream_encoder.h` | 1b812439ecd7f1731ece5fc17a288e888aea0d8a3f9acdd7c2a6aa37519f90bc |
| `drivers/gpu/drm/amd/display/dc/dce/dce_transform.h` | 3e1443df1f2dbc4b05dfdcd0ca853be96ce021e8f24109ebf28a31eba19be6d6 |
| `drivers/gpu/drm/amd/display/dc/dce/dmub_abm.c` | 7acc90d4b4946e876769d48f0129a53b7ea29a95a223b7d7754c26b69b510237 |
| `drivers/gpu/drm/amd/display/dc/dce/dmub_abm.h` | 9de79e307d3fa58333a45ac3ff4b7a106355b500626d9e7b6ce2b335f2c87cab |
| `drivers/gpu/drm/amd/display/dc/dce/dmub_abm_cacp.c` | 7c3ce6a47784b7631440b41ec3b808f8a2a20c60a19593c6d1da1ea20424eb80 |
| `drivers/gpu/drm/amd/display/dc/dce/dmub_abm_cacp.h` | 61dea0fa9170cc644b1baa9a5bf797159d674ec0cc5f6b9129f8a00beb6dfc9e |
| `drivers/gpu/drm/amd/display/dc/dce/dmub_abm_lcd.c` | 2f3255bda18d18f4e4bbcb5d78a22b287d79c03114874a2506a14f05ee6b95ee |
| `drivers/gpu/drm/amd/display/dc/dce/dmub_abm_lcd.h` | a6fb41966953c9ed448f76d5561f4c4f2142553a723aec0001c84fe6431e073e |
| `drivers/gpu/drm/amd/display/dc/dce/dmub_hw_lock_mgr.c` | 7aceeef42897bbdb0780cc8c7531a8950dacf3072f79d016c120da4f4bb03a77 |
| `drivers/gpu/drm/amd/display/dc/dce/dmub_hw_lock_mgr.h` | f9640105849fee0e246ae554380cbc9e3c4bd14b9bc9424b1076acc4d606228b |
| `drivers/gpu/drm/amd/display/dc/dce/dmub_outbox.c` | ce0b21fffa21dbe6a40ce32d900c4901658eb2b0c23bc8a8eb3bc29e1a9809d9 |
| `drivers/gpu/drm/amd/display/dc/dce/dmub_outbox.h` | 47190876b63d91182d76e28e2c09cfaefe9ae7fff79e78017ea7feaba23739c2 |
| `drivers/gpu/drm/amd/display/dc/dce/dmub_psr.c` | 48c2d0e1bf7008e09329a1dad8eb87b268dda02931b81756c6c0ea2d4687a980 |
| `drivers/gpu/drm/amd/display/dc/dce/dmub_psr.h` | 518ad3df28ba8fd021831d8c847d23ac25323d0583547cd1881d583081034a36 |
| `drivers/gpu/drm/amd/display/dc/dce/dmub_replay.h` | 347e6c3056357529d850cd3693f0fa6e5969f8e04fddbc4856008e2cb5b1e733 |
| `drivers/gpu/drm/amd/display/dc/dce110/dce110_compressor.h` | 0e55c37450560fcee58393f262f191b5030512be5b489625647e37ba63a72ed6 |
| `drivers/gpu/drm/amd/display/dc/dce110/dce110_timing_generator.h` | 89bd51f2c6a4fd20a30a4a1b45551aab6dd1b096516df7d284bc0fcc956b7298 |
| `drivers/gpu/drm/amd/display/dc/dcn10/dcn10_cm_common.c` | 8b225c66ca2f3dd661718a9734dffa3fca0f217c857fbb6517e34214c2aeb7d9 |
| `drivers/gpu/drm/amd/display/dc/dcn10/dcn10_cm_common.h` | f17e2d29f523dc16866aefd7779f7e49e6084f44013e58bf45df93371a1a79fa |
| `drivers/gpu/drm/amd/display/dc/dcn10/dcn10_dwb.h` | 617c6d760132fe0786784043f1b68d2e098c8a524aa90040cd52a8ea9f4c358e |
| `drivers/gpu/drm/amd/display/dc/dcn10/dcn10_hw_sequencer_debug.c` | cfc50a7732de2930b471da3ff4bde56db7683dae8cb4713c379579ce095d14b0 |
| `drivers/gpu/drm/amd/display/dc/dcn10/dcn10_hw_sequencer_debug.h` | 193a29ff1398d93582e9536d024c8dd0f647da3f9566a49b3ede3790fb82c5d5 |
| `drivers/gpu/drm/amd/display/dc/dcn10/dcn10_ipp.h` | b9ae8384e6cebcb9fcf67c25f3487dcb71c47d20696c4d7e67b88733adfc6d9f |
| `drivers/gpu/drm/amd/display/dc/dcn20/dcn20_dwb.h` | 5dfbf175061c98c25d7732cde20147f4bd15a2afeca93751b52dd68aafb9741f |
| `drivers/gpu/drm/amd/display/dc/dcn20/dcn20_vmid.c` | baf71783929a93374ab4226e583d8e995546c9ea7e2308e7d9926390248f243f |
| `drivers/gpu/drm/amd/display/dc/dcn20/dcn20_vmid.h` | 4874c7d90dabeeeca49a977a0bf640d26162dc49892def499cb9cc22929aa1fd |
| `drivers/gpu/drm/amd/display/dc/dcn30/dcn30_afmt.c` | 361c87eb958107a99d10db1f32547d58e19e2920d224d2e03fdc40eb5967fb42 |
| `drivers/gpu/drm/amd/display/dc/dcn30/dcn30_afmt.h` | 01fefbaf3afba402a80bb35e184a3d01d0d6d4509cea8cf051fffe06a1ab5543 |
| `drivers/gpu/drm/amd/display/dc/dcn30/dcn30_cm_common.c` | 9439576d3684f762ac3dc57e9622ed81e3e6a9f0a8f1fc8c5d65d5e3d6e4a3a7 |
| `drivers/gpu/drm/amd/display/dc/dcn30/dcn30_mmhubbub.c` | e9b5f29b280ecee06539bf064db4c61c33cf09f871cd44dff339ec28fe04a98a |
| `drivers/gpu/drm/amd/display/dc/dcn30/dcn30_mmhubbub.h` | c4cdd7839f88b18a90eff67938c9a6c8be51b82fa361cd2a8d79a73842d2f365 |
| `drivers/gpu/drm/amd/display/dc/dcn30/dcn30_opp.h` | 04f735bd605aa81fe7f1395c3f1b00dadbcfd69585c45646133046de7b282418 |
| `drivers/gpu/drm/amd/display/dc/dcn30/dcn30_vpg.c` | 3a0a60dab088fed4332dd05c5e543778ef460ba2705ff240c852a80b11f0b63e |
| `drivers/gpu/drm/amd/display/dc/dcn30/dcn30_vpg.h` | 368b1cd8debb5441af36403eb2b3ad97d120789ea382a374f57993e1ff10210f |
| `drivers/gpu/drm/amd/display/dc/dcn301/dcn301_panel_cntl.c` | ff543614196b5995a710b47f603eb41586ef95cfebda018ce5eda53b62efb443 |
| `drivers/gpu/drm/amd/display/dc/dcn301/dcn301_panel_cntl.h` | 42845b81ad645ebc30250f664e7c01f27842a303f98d1ca3a8ca6638c56f2043 |
| `drivers/gpu/drm/amd/display/dc/dio/dcn10/dcn10_dio.c` | e4873061e8044ce3df559a8f5d797828c8edb7974bce29ff9bdc1908542849c0 |
| `drivers/gpu/drm/amd/display/dc/dio/dcn10/dcn10_dio.h` | 76e6d956b2fb93eb5a5ac2539ba385e33607fb2cd886b777ae26a86fe60eae5b |
| `drivers/gpu/drm/amd/display/dc/dio/dcn10/dcn10_link_encoder.c` | c5015eeea201932e0297f6adadbce99bd14ea2a09dd1db525c0af6a0d1f7bb1f |
| `drivers/gpu/drm/amd/display/dc/dio/dcn10/dcn10_link_encoder.h` | a61c0fa3f5b388f81ebe673b5ebeb27a462c34695bfa5c89b9417ba551c205f3 |
| `drivers/gpu/drm/amd/display/dc/dio/dcn10/dcn10_stream_encoder.c` | d28376338093ef2913ea3feef1c5e5d7d17f37f014077dbd4be00648108aa949 |
| `drivers/gpu/drm/amd/display/dc/dio/dcn10/dcn10_stream_encoder.h` | 8f257b50b06570bed168b826623c4be303b4dc613f81ef4df14455ec450a7115 |
| `drivers/gpu/drm/amd/display/dc/dio/dcn20/dcn20_link_encoder.c` | 921616777001550a28f67e13f354c66a7220933ba56b9931aefaee2b9631a37c |
| `drivers/gpu/drm/amd/display/dc/dio/dcn20/dcn20_link_encoder.h` | 8a1ac22d79d3ceb3cb4add845a1ab7b11bab119c45394652c564fbb3105419f3 |
| `drivers/gpu/drm/amd/display/dc/dio/dcn20/dcn20_stream_encoder.c` | 6b0ad29ddeea3617f31502ef98c2cfb752d529c2f833334a638c91b3411947a5 |
| `drivers/gpu/drm/amd/display/dc/dio/dcn20/dcn20_stream_encoder.h` | b0e12eb257b1778d7594d016a0d77d6f6073d14abbe530aec6ed34d0922b5e19 |
| `drivers/gpu/drm/amd/display/dc/dio/dcn30/dcn30_dio_link_encoder.c` | acd74121c070c4f2e6ef46996fbab384d145b964922caa84ce315478b7f75eb1 |
| `drivers/gpu/drm/amd/display/dc/dio/dcn30/dcn30_dio_link_encoder.h` | acc01dfdb2edaaef335e7bba4d32aea162ac6d94a093ab58e73de7ad71703000 |
| `drivers/gpu/drm/amd/display/dc/dio/dcn30/dcn30_dio_stream_encoder.c` | 2cef2931d95d4ae0a25f2a171907f448d008d0350342f8ebb5c002dbee9c9a19 |
| `drivers/gpu/drm/amd/display/dc/dio/dcn30/dcn30_dio_stream_encoder.h` | b1cdd2db131024f0bbb6f4d07eab788097d4bda868a7aaa4d08eacb45813d618 |
| `drivers/gpu/drm/amd/display/dc/dio/dcn301/dcn301_dio_link_encoder.c` | df0cf99a16ce8136dc4b9a5bdc51f6a4576848a51c3a0b651d3c7b58c5030245 |
| `drivers/gpu/drm/amd/display/dc/dio/dcn301/dcn301_dio_link_encoder.h` | 0153b076a4e9a408eefaaad387197b18d76f226e610de87662cabfd4f2cf0981 |
| `drivers/gpu/drm/amd/display/dc/dio/virtual/virtual_link_encoder.c` | 6afb55baa56e8a9e180668667cfcfca4de9b54b42a5ffcf49a53cfd27223cd87 |
| `drivers/gpu/drm/amd/display/dc/dio/virtual/virtual_link_encoder.h` | e280f2ed977c4c5db6dfad0481f759511b958d6a9aaec5554f1919141cfb9e54 |
| `drivers/gpu/drm/amd/display/dc/dio/virtual/virtual_stream_encoder.c` | 73d925e0e1f522176d70e02cd0c27b964f68a712e72f9eaf5ec8a5ce55e3d7e5 |
| `drivers/gpu/drm/amd/display/dc/dio/virtual/virtual_stream_encoder.h` | 1037a12974224c228654de5f43add4120b1785e2984c68d2e97c611fc1412e7c |
| `drivers/gpu/drm/amd/display/dc/dm_event_log.h` | bc3191943d9f3f6785a2d6c13f96b21a2e8525e88770c78a426c528e2e23cab7 |
| `drivers/gpu/drm/amd/display/dc/dm_helpers.h` | b088a701f68069b4f2164a8b3765ad608195dd3ca208a076ce29c15cd73a276b |
| `drivers/gpu/drm/amd/display/dc/dm_pp_smu.h` | 86299af17b4da6bb71ffb3d4179bafe4e8dfcf2a529c8cc1e07a9314fc3b9f23 |
| `drivers/gpu/drm/amd/display/dc/dm_services.h` | 11e3302f7aa4ce104a8eb0efbf3b95eb7890fb03a84dae65b73966e5d3da2517 |
| `drivers/gpu/drm/amd/display/dc/dm_services_types.h` | a7d6235b66871364ac1a7719fc119d3634eed17fae7f67e27ef958bd65eeed25 |
| `drivers/gpu/drm/amd/display/dc/dml/calcs/dcn_calc_auto.h` | d47d992f8256aa4b98aa3e86bbfe0538bd3d6b83e63dc88ad2322054421ae8ce |
| `drivers/gpu/drm/amd/display/dc/dml/calcs/dcn_calc_math.c` | c0b12593a7df24e1550388ae8864a2ea929b8627b42121fdda3e0dc35dcb3a27 |
| `drivers/gpu/drm/amd/display/dc/dml/calcs/dcn_calcs.c` | 9074f649e05760af12cfa7712246e1e422de40848279166ef281566baa84199b |
| `drivers/gpu/drm/amd/display/dc/dml/dc_features.h` | b260a3372550dabc84827b5d0b4fd041ac8a86a46cca37caceba2714ce304e41 |
| `drivers/gpu/drm/amd/display/dc/dml/dcn10/dcn10_fpu.h` | 3f5f76c24012ac7d933efc0f9da6f7a831f85756ad2cf50e3bf53a4329a8e54d |
| `drivers/gpu/drm/amd/display/dc/dml/dcn20/dcn20_fpu.c` | 7a84675a9a29aafd0da532d0a55ddc03a18a76c9905b5b0732f4762806d44b4e |
| `drivers/gpu/drm/amd/display/dc/dml/dcn20/dcn20_fpu.h` | 24da2f1eb8130f7f712d13c54c7d83a4dc33de8ae752610c826c691d004edf14 |
| `drivers/gpu/drm/amd/display/dc/dml/dcn20/display_mode_vba_20.h` | 9269704945a25de819cae5ab3bdef3fdc84d8b9ac8ec499302f544069d8a1190 |
| `drivers/gpu/drm/amd/display/dc/dml/dcn20/display_mode_vba_20v2.h` | a9eb1dee5e4100736e7f988a4f679adc8d17a1ad9e58c5087966bead6ae3401e |
| `drivers/gpu/drm/amd/display/dc/dml/dcn20/display_rq_dlg_calc_20.h` | fc16eca8e44ae68f2be01d3865f4a1e01f7254c7a83326faf2b6f5b051c289bd |
| `drivers/gpu/drm/amd/display/dc/dml/dcn20/display_rq_dlg_calc_20v2.h` | 71341cb0a461182c87f0e8fff6ce14b5a3e6e535f0f0bd6a8ceb1fa459e749b8 |
| `drivers/gpu/drm/amd/display/dc/dml/dcn21/display_mode_vba_21.h` | b2c8b1a4d50e86a62d5c8fff4695f736a6eb9e20f934e822319dbe7c796fd0e6 |
| `drivers/gpu/drm/amd/display/dc/dml/dcn21/display_rq_dlg_calc_21.h` | 58b15289e1e3b0ac5ba8cc33d12572983fb6c2b55579fe8a2e92b1581e9c5c01 |
| `drivers/gpu/drm/amd/display/dc/dml/dcn30/dcn30_fpu.c` | a793b03b9f30e28310e145a5307cce412b7e2c9e2fe74eb55b08bcefddad3917 |
| `drivers/gpu/drm/amd/display/dc/dml/dcn30/dcn30_fpu.h` | ad8f353ae203bd2328320fe6bfcbe86a5f6e36a5dcb3719ac5742eb19665f135 |
| `drivers/gpu/drm/amd/display/dc/dml/dcn30/display_mode_vba_30.c` | 5ad4a084163d309f21d7af3a5172223337b453c6499d8823ed9d6cbfaefc8cc1 |
| `drivers/gpu/drm/amd/display/dc/dml/dcn30/display_mode_vba_30.h` | 0d8d4f7537621ad4e4f3206be3f7d144a46a84ea538a764b4003558b507493e4 |
| `drivers/gpu/drm/amd/display/dc/dml/dcn30/display_rq_dlg_calc_30.c` | 804304660ccfe0daa4fad701312e150cec769e3ba904ecb6e2231406587b87e0 |
| `drivers/gpu/drm/amd/display/dc/dml/dcn30/display_rq_dlg_calc_30.h` | 83a7d36210a9506b92733571064c396e3d1f5216c61b97c938d2ceabf48acdde |
| `drivers/gpu/drm/amd/display/dc/dml/dcn301/dcn301_fpu.c` | 64291bd7d14e032e8180f3b95c110ba1dd39fd7352615afa65b568730bdedeff |
| `drivers/gpu/drm/amd/display/dc/dml/dcn301/dcn301_fpu.h` | bc7161252cea0edee367d8d86317acb82bafcf801daa6a007ce1f7ba4c580190 |
| `drivers/gpu/drm/amd/display/dc/dml/dcn31/display_mode_vba_31.h` | bf36c5662b5ddf186e0b72a92f5fe459dd9dbd7b3d0b50ffb42e032d7b0d36c6 |
| `drivers/gpu/drm/amd/display/dc/dml/dcn31/display_rq_dlg_calc_31.h` | f64699d2a2659cb2e0b46324555dbb1b951a7be188ebcc990227f24c6776b6df |
| `drivers/gpu/drm/amd/display/dc/dml/dcn314/display_mode_vba_314.h` | 45ea43c30a735491a59fbf2fa588c352fe8bec02c3a47ed23e2849e49bef3be1 |
| `drivers/gpu/drm/amd/display/dc/dml/dcn314/display_rq_dlg_calc_314.h` | c007ae117a3859ade6b694a6d6795773b2186d6edb054617c40c265b8e21397e |
| `drivers/gpu/drm/amd/display/dc/dml/dcn32/display_mode_vba_32.h` | cf372ca518a988899103b9147b5c9203c5969a2565ea39e85ceae18a7fb31a87 |
| `drivers/gpu/drm/amd/display/dc/dml/dcn32/display_rq_dlg_calc_32.h` | 3ab926d3cd43783cfb081f2c431d1eb5e5c49e333c0b73f0c8fdd4e8763fbea7 |
| `drivers/gpu/drm/amd/display/dc/dml/display_mode_enums.h` | df834baa143e1fb829f414d7db543d9b0fc1727c9865cf0b379781a5622bf546 |
| `drivers/gpu/drm/amd/display/dc/dml/display_mode_lib.c` | 5a21d4d47b6c1c66425f3feecdc0f94900cd69639535b969da12bfaf013b533f |
| `drivers/gpu/drm/amd/display/dc/dml/display_mode_lib.h` | 8ed6ea62183b272c5d438fa7e554e6a287ec9f5a064222483df302348d8e6b77 |
| `drivers/gpu/drm/amd/display/dc/dml/display_mode_structs.h` | ca9502b61904f9ac7595ba9d737ed6c3dc9b1bbb5eb7793e5cef51d2e2a2ac19 |
| `drivers/gpu/drm/amd/display/dc/dml/display_mode_vba.c` | 928bd03b20cf79e2068655a7008ed06a6b2ac7cc332c9b6bf6ef1645a8851ca2 |
| `drivers/gpu/drm/amd/display/dc/dml/display_mode_vba.h` | 039150b43937233c993c2ae42fe675bd3be64d42075416345c6415bd5679d0a4 |
| `drivers/gpu/drm/amd/display/dc/dml/display_rq_dlg_helpers.c` | c1f1db623024499c771aa49e06dbaa37a72d135693dcc9f9789af8c80b6810c0 |
| `drivers/gpu/drm/amd/display/dc/dml/display_rq_dlg_helpers.h` | 99c1bb40283de770f4e7633f1dbc3670eb87b15434ca32bb47ee1ed69f2ef449 |
| `drivers/gpu/drm/amd/display/dc/dml/dml1_display_rq_dlg_calc.h` | 50cdc8b18f978fac7458618de269f150bfa4ece1d8d7f87af0f7a0ca927effa9 |
| `drivers/gpu/drm/amd/display/dc/dml/dml1_frl_cap_chk.c` | 7932a806466eee0c8227b8b430614ceb9335c2904355ffb1dcf821b8a2a607b6 |
| `drivers/gpu/drm/amd/display/dc/dml/dml1_frl_cap_chk.h` | 8573be4484688c2d5a7168bd950734fb157fe158349c4ee3a3e939ba4b1fc751 |
| `drivers/gpu/drm/amd/display/dc/dml/dml_inline_defs.h` | ece04970c29877356f005619fca2cb2d40615d8ed35ae1d3b867d2eae058968b |
| `drivers/gpu/drm/amd/display/dc/dml/dml_logger.h` | 39388a48a95b6245a241c54ff39bcbb19059a26c7bc722931f0c855a2d5597cd |
| `drivers/gpu/drm/amd/display/dc/dml/dsc/qp_tables.h` | 8cb5b232900d9ecc746db8dc8d718243f11549ae9c688618c88c3791c7c43e04 |
| `drivers/gpu/drm/amd/display/dc/dml/dsc/rc_calc_fpu.c` | bd0f7b826214fa5059cf53cfa9ac132eb4b56e4c935fc26f7f77f9a8b7ff6fe9 |
| `drivers/gpu/drm/amd/display/dc/dml/dsc/rc_calc_fpu.h` | 68f6f8c5f17d6a9564ba08fa7fb3e5f21fa958cf2afd38e7bd1ebd030c3bf84f |
| `drivers/gpu/drm/amd/display/dc/dml2_0/cmntypes.h` | 30dc21791957efb86bad248fde5f8b5ab6397afe9b6f0b3c96a7f27c60fb9ce9 |
| `drivers/gpu/drm/amd/display/dc/dml2_0/display_mode_core.h` | ce6bea5799566c10eea7bb07c68405d1f6de7ad0dbc7d6d09f1195913cb26c08 |
| `drivers/gpu/drm/amd/display/dc/dml2_0/display_mode_core_structs.h` | addff84efc26d9a9a07cd4a5ae590498fe52261fb72fff8db9b7d94281a2dd49 |
| `drivers/gpu/drm/amd/display/dc/dml2_0/display_mode_lib_defines.h` | e527182316afa0c41195afdddf4b3cd66435f87d8fad827c7fd0f4416df9eb92 |
| `drivers/gpu/drm/amd/display/dc/dml2_0/dml21/dml21_wrapper.h` | e4346f1171e38e1cf1dc518dfcc3b7a20eaa6a80f62eee8de08b404c01ad021e |
| `drivers/gpu/drm/amd/display/dc/dml2_0/dml21/inc/bounding_boxes/utm_qos_model_dchub_v3.h` | badf740d65d2d17290f0d3ddb746989f8a9bc9a9b7007e067fcdde2dd0b805ca |
| `drivers/gpu/drm/amd/display/dc/dml2_0/dml21/inc/bounding_boxes/utm_qos_model_types.h` | 30e29c3dc257b405ed394d8f9d3665842cccb8a57b31fb3db105649ccf6ae6c4 |
| `drivers/gpu/drm/amd/display/dc/dml2_0/dml21/inc/dml2_external_lib_deps.h` | 80875efd678d7b8c5606235a5bb0a01683442767560e5283bde61a7960bb9fd1 |
| `drivers/gpu/drm/amd/display/dc/dml2_0/dml21/inc/dml_top.h` | 9f9a733cfd8b7e059750abe88bbe929ba6a180dc9dc1e1355c16fb89b50819c7 |
| `drivers/gpu/drm/amd/display/dc/dml2_0/dml21/inc/dml_top_dchub_registers.h` | c17d5a4683a4c37d776418a63be64571eda6ee93da52c6faa4f4a673d907311b |
| `drivers/gpu/drm/amd/display/dc/dml2_0/dml21/inc/dml_top_display_cfg_types.h` | 178ed7b6690eb833bc061dc50620965c0da3409c24f5ead000484f68b82a9c38 |
| `drivers/gpu/drm/amd/display/dc/dml2_0/dml21/inc/dml_top_policy_types.h` | 2f2d5324f73e2d366d85d7cfd342104d966a2d01cd3fb26e94fa4aba06be9a27 |
| `drivers/gpu/drm/amd/display/dc/dml2_0/dml21/inc/dml_top_soc_parameter_types.h` | 80e3aae16e2ac488d7d28f24bc7cbd6324e0269240975b95dff44ac2f32e0e8c |
| `drivers/gpu/drm/amd/display/dc/dml2_0/dml21/inc/dml_top_types.h` | ee4f82f4172fa3aae7b3fb0eb1c28dc011e0fbb6055b73b7037c618d2075a2d8 |
| `drivers/gpu/drm/amd/display/dc/dml2_0/dml2_dc_types.h` | f05d9b208cf5adda5acfe7638a898f61c43e6a6ff8611711300539b751308801 |
| `drivers/gpu/drm/amd/display/dc/dml2_0/dml2_internal_types.h` | ef93a85193b7201ce658468e2d01ea517e67ab4bba4daccc265e8c1cda0a747f |
| `drivers/gpu/drm/amd/display/dc/dml2_0/dml2_policy.h` | bd868f3b0249c4025c12d5c689f77d18c0ccecde6a4c3862324b45ca06864c93 |
| `drivers/gpu/drm/amd/display/dc/dml2_0/dml2_wrapper.h` | c1f6ef448c0fb386ac343ea7f23c019f5c35551df18a8dda228df97d16a00ded |
| `drivers/gpu/drm/amd/display/dc/dml2_0/dml_assert.h` | 3b5ac80e7b03678e34d71d80e266ad0b68c413e354ddef308491b90599c6761c |
| `drivers/gpu/drm/amd/display/dc/dml2_0/dml_depedencies.h` | 19495a454be4e527c639029d001c95ee0ceed4860ec88d702acc7668760f1c63 |
| `drivers/gpu/drm/amd/display/dc/dml2_0/dml_logging.h` | ec9796fee04656f1963c246859e34635d63344eab67a17748a4ce09337ffca97 |
| `drivers/gpu/drm/amd/display/dc/dpp/dcn10/dcn10_dpp.c` | bf445d07dd1386dbc7ceb913d549ba0bbc0cf88282cd65f847ebf0019b9a7ac4 |
| `drivers/gpu/drm/amd/display/dc/dpp/dcn10/dcn10_dpp.h` | 64d95471dc26fa18fadf8b5bf89b3b327b149a427a514e4acacf7910beac2378 |
| `drivers/gpu/drm/amd/display/dc/dpp/dcn10/dcn10_dpp_cm.c` | 64d6ff44d03dd9a9dcf4a07315700b3e36c47378236f8619383cd0ef286e8cf7 |
| `drivers/gpu/drm/amd/display/dc/dpp/dcn10/dcn10_dpp_dscl.c` | 340a107b1c60446d5f8804db395ce274db7caffde50b4e3ed7ac4089e13b2465 |
| `drivers/gpu/drm/amd/display/dc/dpp/dcn20/dcn20_dpp.c` | 5fd9b37f25bc53e99e24d1b1b6879389263feeec609887d30b1cb365daeb3278 |
| `drivers/gpu/drm/amd/display/dc/dpp/dcn20/dcn20_dpp.h` | f2d17d957b9930455c439285ca045fa95ecf65d6b6b7de32081b7c939e00f08f |
| `drivers/gpu/drm/amd/display/dc/dpp/dcn20/dcn20_dpp_cm.c` | 1d938d6d09c01034ee8c9953489f526ab25da7c763963ec42638935d44a677d3 |
| `drivers/gpu/drm/amd/display/dc/dpp/dcn30/dcn30_dpp.c` | e82863cb2dd95eb95cbc954e27b50496d5f77d63398aae30f43e1507ce9bb14b |
| `drivers/gpu/drm/amd/display/dc/dpp/dcn30/dcn30_dpp.h` | 87903fe932fa7cae76eeea8786839193d365898db057de8b8c4e8775a2310067 |
| `drivers/gpu/drm/amd/display/dc/dpp/dcn30/dcn30_dpp_cm.c` | 5e8062ee5857cea7420314fbfb08afbf4af859492355efe1007c4dd12545b748 |
| `drivers/gpu/drm/amd/display/dc/dsc/dc_dsc.c` | 6826a097d076c2a094278400427a2ae278cf895da3b78aeebaa8805cd624dcf4 |
| `drivers/gpu/drm/amd/display/dc/dsc/dcn20/dcn20_dsc.c` | 8b7d58d331dcc52d53c4ca50770ce4f523cb42d4b979dd6deb8a2ee749adc734 |
| `drivers/gpu/drm/amd/display/dc/dsc/dcn20/dcn20_dsc.h` | 230fa09da41e5ee92eff0673ddf99eab8798c7fc98f1280c6eeec5aee239f6ef |
| `drivers/gpu/drm/amd/display/dc/dsc/dsc.h` | 628d25d2ff68f059153d0ec32e82fcf8a293f5e03aed111bcfac50a5036f1c1d |
| `drivers/gpu/drm/amd/display/dc/dsc/dscc_types.h` | d77fcbe8fcb42050597314597e96ffba71569dba9d335105414936f8e1f05d96 |
| `drivers/gpu/drm/amd/display/dc/dsc/rc_calc.c` | 2614cca71b1cc7d0aabaafcb71d01ce3b1b53ce442bb34ffb3ba4865eaacca60 |
| `drivers/gpu/drm/amd/display/dc/dsc/rc_calc.h` | 272382ed437ef1c9d10bb79968d248afc5861c07be70be43dd0a8eb752fc0117 |
| `drivers/gpu/drm/amd/display/dc/dsc/rc_calc_dpi.c` | 26883914fdf4203f592320088e7da7724b438d4453816092c7f576aab7cba2cf |
| `drivers/gpu/drm/amd/display/dc/dwb/dcn30/dcn30_cm_common.h` | 34652d7113f56fd39b885b27676703907acaf4338a476e22f13e54ba4a9e58a4 |
| `drivers/gpu/drm/amd/display/dc/dwb/dcn30/dcn30_dwb.c` | 9a19b3eb7bbb178acde289e4167ee9d61a6889392b9154b8db648d9c0cacca1b |
| `drivers/gpu/drm/amd/display/dc/dwb/dcn30/dcn30_dwb.h` | ec01e4574be62b25ed7c9d757e31b0f74075226b4968c35ac9fd9da5c7867487 |
| `drivers/gpu/drm/amd/display/dc/dwb/dcn30/dcn30_dwb_cm.c` | 6aae72188cd7dac6686bd9d39d79937e1643e2e53ee5eb427058eb9797301e6e |
| `drivers/gpu/drm/amd/display/dc/gpio/dce110/hw_factory_dce110.h` | b990d4f620d691225256fe2b53800741c3ba1b47789ea2abdb2cb0ae1d2b7c93 |
| `drivers/gpu/drm/amd/display/dc/gpio/dce110/hw_translate_dce110.h` | b436554f2ac3c30fbd835c3067fb2a4b87305087bd3f2642bba4a4031d2a4f0d |
| `drivers/gpu/drm/amd/display/dc/gpio/dce120/hw_factory_dce120.h` | d4fcfa929d71aa4bc2114d22ed66488b743aed46507c1488436f3d256c3eadb2 |
| `drivers/gpu/drm/amd/display/dc/gpio/dce120/hw_translate_dce120.h` | b5ce0c65859a94cfa0b6918bd484146f295b9b0c5e6dc72243caaad99a96a52e |
| `drivers/gpu/drm/amd/display/dc/gpio/dce80/hw_factory_dce80.h` | fb645cca50be36bff010a9e5229ab91dbd51cf883fcc322186d9266df56c3ac1 |
| `drivers/gpu/drm/amd/display/dc/gpio/dce80/hw_translate_dce80.h` | 96d669a57a45f2f7a8c6ed9f7fca78ca433d72d8bd08a554c35a52d720483acc |
| `drivers/gpu/drm/amd/display/dc/gpio/dcn10/hw_factory_dcn10.h` | d8144552ec3448392559275f8856be69cee9c245cc7ee52a6317c753ca3d3322 |
| `drivers/gpu/drm/amd/display/dc/gpio/dcn10/hw_translate_dcn10.h` | 684b626577a8089355b3cd2c970aebbfcaf775fd58cf1853ef3eca8e5991480b |
| `drivers/gpu/drm/amd/display/dc/gpio/dcn20/hw_factory_dcn20.h` | be6e6227523345b3d7900f0f9090ec84bbf1715d8794041ad31fea1922b2a370 |
| `drivers/gpu/drm/amd/display/dc/gpio/dcn20/hw_translate_dcn20.h` | 4a4be70e7b03a4da3e8c117ae18b5a7d2edc922cc7a8a83d47a5f0b0d65b6263 |
| `drivers/gpu/drm/amd/display/dc/gpio/dcn21/hw_factory_dcn21.h` | fa8867e00bd7948021caa30cffa752fdf970e47a5d6cac0ef7a955e4e91d0c83 |
| `drivers/gpu/drm/amd/display/dc/gpio/dcn21/hw_translate_dcn21.h` | 97d938df3feb20036d07523246cca5693a04eee71e45223974ffe9fcbf278d4f |
| `drivers/gpu/drm/amd/display/dc/gpio/dcn30/hw_factory_dcn30.c` | e4c5c86f760e21a4e213efe30f233e3dc93755a698f30f72b3b4d33e1fc9523e |
| `drivers/gpu/drm/amd/display/dc/gpio/dcn30/hw_factory_dcn30.h` | 73e1f803ca6028736b95d778e0642ff27d044d759d98cd176cd6d1010ce37b6d |
| `drivers/gpu/drm/amd/display/dc/gpio/dcn30/hw_translate_dcn30.c` | 3625a17da8f24d7f97f15ce3db9a2f91e75f16499d7abd1f03ced4fe10bac58f |
| `drivers/gpu/drm/amd/display/dc/gpio/dcn30/hw_translate_dcn30.h` | 2c2a68b741e9bc6c13674f60e20665b26533d7a62f1f5def416561a7667a2aef |
| `drivers/gpu/drm/amd/display/dc/gpio/dcn315/hw_factory_dcn315.h` | 1f56da3186e1dfb875de7724975bb5473478ceaa9fad1f2353d703a20054a68e |
| `drivers/gpu/drm/amd/display/dc/gpio/dcn315/hw_translate_dcn315.h` | abd5303e881e806fb69861ce85709909b7221874dcfa2928d5df22ab4e599f03 |
| `drivers/gpu/drm/amd/display/dc/gpio/dcn32/hw_factory_dcn32.h` | 973e8946606f4fdeffc383a965e5fa1b9bcf5d06f94283a36c6f4cbed40411d3 |
| `drivers/gpu/drm/amd/display/dc/gpio/dcn32/hw_translate_dcn32.h` | 6d6ae2623b54a1ac64dd0be1f41dbed09a45328ffe846419f90bbd61a0707f6b |
| `drivers/gpu/drm/amd/display/dc/gpio/dcn401/hw_factory_dcn401.h` | 80c783041a1c4b3e9396e4f5b3b0000bf5f9e89aed29138255b8274fea6cfcad |
| `drivers/gpu/drm/amd/display/dc/gpio/dcn401/hw_translate_dcn401.h` | 04bb596514d85bf795dd07210dae8802d31d2403ba1912a8de56ad9c93a678ff |
| `drivers/gpu/drm/amd/display/dc/gpio/dcn42/hw_factory_dcn42.h` | 29fc7ba2b7f15612e1f136f8a0682f872e19fdad452cabb3f52962e5969b9075 |
| `drivers/gpu/drm/amd/display/dc/gpio/dcn42/hw_translate_dcn42.h` | 67e9d167681c53bfb800f604f50d8a08a43a26b9c649b0ca3f80b4f2b7d407b8 |
| `drivers/gpu/drm/amd/display/dc/gpio/dcn42b/hw_factory_dcn42b.h` | bb33f7f76a5526e275fa8be5e7e796639387af9b8ee38856bccc9dd8863b25eb |
| `drivers/gpu/drm/amd/display/dc/gpio/dcn42b/hw_translate_dcn42b.h` | 2505bde38a48990d503af7555cd194e24fefab19a15af30272db1550564c95d7 |
| `drivers/gpu/drm/amd/display/dc/gpio/dcn60/hw_factory_dcn60.h` | 8d484e8415a66d14849ffa849b72386effa96f47ad01e34867c6eb1c0fad4229 |
| `drivers/gpu/drm/amd/display/dc/gpio/dcn60/hw_translate_dcn60.h` | 4c72a8baaa9413bd8617ec6ec096a3c312eda1e0573382d6a2fb4c7807412377 |
| `drivers/gpu/drm/amd/display/dc/gpio/ddc_regs.h` | 75a514c0e53e9f6753223a567f8e1e826e05a184de09d02c6ac9246264b13faf |
| `drivers/gpu/drm/amd/display/dc/gpio/generic_regs.h` | e8f5b5fdcfd2dcff28342dc055d6ffc95b1d99b1f0ee92ccf19696a54b937330 |
| `drivers/gpu/drm/amd/display/dc/gpio/gpio_base.c` | 9488e38a82e01b42978a8d5425ca77ce420eafde654d94a5c5d6261111199ded |
| `drivers/gpu/drm/amd/display/dc/gpio/gpio_regs.h` | 4f17af640a8c678cabdfe757199df08689669dc7367225167444be677902b3d8 |
| `drivers/gpu/drm/amd/display/dc/gpio/gpio_service.c` | db270060da67d2e17c481f33f2c05f475d2cfd50205b1a7b98c2791403cd5494 |
| `drivers/gpu/drm/amd/display/dc/gpio/gpio_service.h` | 2b119d099bb3d4201d0f78006765c8506d701536937f4fcc089980078eec5d2b |
| `drivers/gpu/drm/amd/display/dc/gpio/hpd_regs.h` | fadffb72c3cc8a1a9ec676abf4d785fb567f418c9784af1e15dc491d82d9fa12 |
| `drivers/gpu/drm/amd/display/dc/gpio/hw_ddc.c` | f476c87db20897c8df73ab43515a71769e3f59bfa8d72c8299b0bd0b5d174d85 |
| `drivers/gpu/drm/amd/display/dc/gpio/hw_ddc.h` | f04ad98e56a190f695070fbd29ca4e69276c60e2f54c400c088e84087b6e72ec |
| `drivers/gpu/drm/amd/display/dc/gpio/hw_factory.c` | bb61359502ed62197a3cff7737d7b49c130da13d3f10778030e7a6a40ce586b5 |
| `drivers/gpu/drm/amd/display/dc/gpio/hw_factory.h` | 4ef7a701f71f15e2dd8e5450341e0b16b410e5cd25478dba710ec480383f4e62 |
| `drivers/gpu/drm/amd/display/dc/gpio/hw_generic.c` | c07ce2c55c21c7fea5efc2743f2ecd8141df6072bf5440d097dc606191d8d013 |
| `drivers/gpu/drm/amd/display/dc/gpio/hw_generic.h` | 4aad85af6eb7e3ed768daba5664d2061470898bf63d371d24c182d04efcb51ad |
| `drivers/gpu/drm/amd/display/dc/gpio/hw_gpio.c` | 6ae0a60a5e2ade42972d7fde7f7a3df5b29eaff79f897d034425195a14ba3a04 |
| `drivers/gpu/drm/amd/display/dc/gpio/hw_gpio.h` | b67c0c3bc0d428a9071b154da2153e42577326d8b8b76a0aabbb07de0d769741 |
| `drivers/gpu/drm/amd/display/dc/gpio/hw_hpd.c` | 7ff262579af8e4a225751589e1dadabd332d7dc1f2efe31862ea1c4005f2616a |
| `drivers/gpu/drm/amd/display/dc/gpio/hw_hpd.h` | 2032883b62a5f7169b9f170d5ec9277d03d340d5445f20518b0f80e646d398e6 |
| `drivers/gpu/drm/amd/display/dc/gpio/hw_translate.c` | 22cdf85465e9456d29d5930a07cbe6b486eb335c17066097e572d0a69f848199 |
| `drivers/gpu/drm/amd/display/dc/gpio/hw_translate.h` | 3aac5bd66731e2207ee64158cf33a43a6246f1da1398740b578b48b2fdc31929 |
| `drivers/gpu/drm/amd/display/dc/hdcp/hdcp_msg.c` | 0f2982feb0cde7a9891df9f2d986a61f2f1e40ebad65423f215108e72d02c58a |
| `drivers/gpu/drm/amd/display/dc/hpo/dcn30/dcn30_hpo_frl_link_encoder.h` | 1c14a2e48044f93024861dff38a053b5832ca165c4739e105799b49a51a81595 |
| `drivers/gpu/drm/amd/display/dc/hpo/dcn30/dcn30_hpo_frl_stream_encoder.h` | ac90d2bc0ac9e3a076059335d957c19f053be47cac8b1f6ce1a2da82e4837a85 |
| `drivers/gpu/drm/amd/display/dc/hubbub/dcn10/dcn10_hubbub.c` | 1d4cae8493949112d54729cb69bd3dfc384127bf4a703f2e3892971874488d9c |
| `drivers/gpu/drm/amd/display/dc/hubbub/dcn10/dcn10_hubbub.h` | 123777ffcc82046d38c431de0f8688c2925f2155321a7821d5d9c49d042431b1 |
| `drivers/gpu/drm/amd/display/dc/hubbub/dcn20/dcn20_hubbub.c` | ad8869bafa8e692d274d1ae200faea8d83ba2eaaa74b8806375f3085f3e9de4f |
| `drivers/gpu/drm/amd/display/dc/hubbub/dcn20/dcn20_hubbub.h` | b6bc0cbf552faa12c59aea6c93e54d07ce0a46e52ed76d6e8e11a0cc21165d2e |
| `drivers/gpu/drm/amd/display/dc/hubbub/dcn21/dcn21_hubbub.c` | 5d0df2a5995a96987ca0b7c4ebf498b94250c7a4371a43dd63e42f0855b50bea |
| `drivers/gpu/drm/amd/display/dc/hubbub/dcn21/dcn21_hubbub.h` | 470337e50e60d690f879f4b2ec2e833a29c051703bc10127437a2a3ff3e67c54 |
| `drivers/gpu/drm/amd/display/dc/hubbub/dcn30/dcn30_hubbub.c` | a89bc26432b9bab6908998b6aca833713dc5bf2564fe4c8147138f27f7b75f15 |
| `drivers/gpu/drm/amd/display/dc/hubbub/dcn30/dcn30_hubbub.h` | 5d74084a2f744fdc359649040df8d4181783c6874d134902b6b36d2472520c79 |
| `drivers/gpu/drm/amd/display/dc/hubbub/dcn301/dcn301_hubbub.c` | 2fa04db9e5ecc7acac8c186736090bfca897c70505db6aa696597492175f053e |
| `drivers/gpu/drm/amd/display/dc/hubbub/dcn301/dcn301_hubbub.h` | 98df5029d6c19850c50cc0bcedf8dce999057492fe2e11f3f9d4a998f2f72954 |
| `drivers/gpu/drm/amd/display/dc/hubp/dcn10/dcn10_hubp.c` | bfd0578b631e7b1b100265b0a02014a6fbe2e89420cf9a86b2eb54b2612b8307 |
| `drivers/gpu/drm/amd/display/dc/hubp/dcn10/dcn10_hubp.h` | df6143398bc19afa76bfe204217bf0eb0894d04763b36e59717dd68d241aaa07 |
| `drivers/gpu/drm/amd/display/dc/hubp/dcn20/dcn20_hubp.c` | 4a7086f751a721a239f7151816288f291751f24f8d0413ab0dfec74e374533a4 |
| `drivers/gpu/drm/amd/display/dc/hubp/dcn20/dcn20_hubp.h` | 9f2f711b604ff68632c3e0a16347b77f61846e703bcefda5446463ff23687fd4 |
| `drivers/gpu/drm/amd/display/dc/hubp/dcn21/dcn21_hubp.c` | a21d37823c6df57b0ceced0f0ba0f0a5baafeb72976bfdc22919324df8772e9b |
| `drivers/gpu/drm/amd/display/dc/hubp/dcn21/dcn21_hubp.h` | 89074208bf6ad2d4505616504b1cf0ef6a7de92613fc41b887aac0a6795b33ce |
| `drivers/gpu/drm/amd/display/dc/hubp/dcn30/dcn30_hubp.c` | 355238637cef9a1a4c6fccb4277e04d36f8b5bc3dc8a9e0937f6199e9b366300 |
| `drivers/gpu/drm/amd/display/dc/hubp/dcn30/dcn30_hubp.h` | 6b8a753086649e33ecefa350d27db42e5b28eb98a4e89390dd772ea9f340c66f |
| `drivers/gpu/drm/amd/display/dc/hubp/dcn31/dcn31_hubp.h` | 7ac48bf3a42bd312cc3ebb11b7cf7f0e4cc2a14070ee6dc57d3ee55e642f0cf8 |
| `drivers/gpu/drm/amd/display/dc/hubp/dcn32/dcn32_hubp.h` | 7b40b18289269516edb1bf3d9d7a8651fee3110a9fd3d6e9a9f174ab3f18ff20 |
| `drivers/gpu/drm/amd/display/dc/hubp/dcn401/dcn401_hubp.h` | 34a269a07577a98c4275804045ba17a743905c82099a32583e6b45b268680a8f |
| `drivers/gpu/drm/amd/display/dc/hwss/dce/dce_hwseq.c` | 7c343bae926585e75aaac7590f23f8b3afa541052ed0537beccf172cd0c75a61 |
| `drivers/gpu/drm/amd/display/dc/hwss/dce/dce_hwseq.h` | f9153b9c7f38de026d2a10c15f3c24a2d5902d921d46c01e6de0a58371a8f581 |
| `drivers/gpu/drm/amd/display/dc/hwss/dce100/dce100_hwseq.c` | c90a7a2747eeeaaa39def49b414170ea4779b50c90f7d8e7e935aa237d6b6eb2 |
| `drivers/gpu/drm/amd/display/dc/hwss/dce100/dce100_hwseq.h` | a1e55c424aaf08fafcf8f4483fedcad3373b431d36018316751e07f3cd394e0d |
| `drivers/gpu/drm/amd/display/dc/hwss/dce110/dce110_hwseq.c` | 265db25a98b6ef4ee2a2f0a09ea8a6484c9ff6e76ffdba907c99572ddb6c4500 |
| `drivers/gpu/drm/amd/display/dc/hwss/dce110/dce110_hwseq.h` | ebfc05204b49e64cade8f84808bfdb52bea3b5b68e8a7c7b8d737093bc0d35ea |
| `drivers/gpu/drm/amd/display/dc/hwss/dce112/dce112_hwseq.h` | 2dca3bd1913f8119d2e46953b059f3bd5ea9dd36d6304bc8960a791f7fea847e |
| `drivers/gpu/drm/amd/display/dc/hwss/dcn10/dcn10_hwseq.c` | 2a7919ba3194f636a5cdb34810bbd1ee151b5a9ac1122fa7997da183b0ecc968 |
| `drivers/gpu/drm/amd/display/dc/hwss/dcn10/dcn10_hwseq.h` | 97da4286609e7c0ff52fd3a816d21fc1e82101c64ec332adc6161417b2adec4e |
| `drivers/gpu/drm/amd/display/dc/hwss/dcn10/dcn10_init.h` | 5f701c95c91657933528400c5c77dbb3f00331a8ed02affdf59bac5363e06f24 |
| `drivers/gpu/drm/amd/display/dc/hwss/dcn20/dcn20_hwseq.c` | 7ff3b41274c28f374dea50d87c541e49b71e2a0fb5ddc93eed500810f3910cc5 |
| `drivers/gpu/drm/amd/display/dc/hwss/dcn20/dcn20_hwseq.h` | 03280c01e082110b3b0ff3459cbc9545f632effdfdb63b5b4b3bc25fb8ff0b30 |
| `drivers/gpu/drm/amd/display/dc/hwss/dcn20/dcn20_init.h` | 2e4eb46f7577ed5e6144913fc5084d9336bbfe903eb85a8efc2049bece3b9f1a |
| `drivers/gpu/drm/amd/display/dc/hwss/dcn21/dcn21_hwseq.c` | 6733f5ff3846264288aebfff7a5a74dd7f9bcecb5cbe0399c6d0166f0c103f62 |
| `drivers/gpu/drm/amd/display/dc/hwss/dcn21/dcn21_hwseq.h` | 3bf41266528d4663447efaf0bacebd0fd823a854b85e2a84898c16f637e0a200 |
| `drivers/gpu/drm/amd/display/dc/hwss/dcn30/dcn30_hwseq.c` | 321997abd31afdaf333fd77ba1970522aaf3d62e16335f6006be9bf7a0450980 |
| `drivers/gpu/drm/amd/display/dc/hwss/dcn30/dcn30_hwseq.h` | d6934c3e20a47b3380603e2151469e4a733ff27e395c863ef271b85e3efaaaa9 |
| `drivers/gpu/drm/amd/display/dc/hwss/dcn30/dcn30_init.h` | 9bb7d9a9db0efea5a10e79142df44da46246953a6b5314f48da08886747a4b05 |
| `drivers/gpu/drm/amd/display/dc/hwss/dcn301/dcn301_hwseq.h` | 43fe5b60f82a2eb2d834ac36cbe247e2de41b2e382f0729c36bcbf1d6b97ec3d |
| `drivers/gpu/drm/amd/display/dc/hwss/dcn301/dcn301_init.c` | 7296d968d610cc0f2466ee4bd74a44cae86d262e1d3080e736bfb8c9a18df6be |
| `drivers/gpu/drm/amd/display/dc/hwss/dcn301/dcn301_init.h` | 85239c1c8d06be98bcd44a683d497aefb0d1f372f71e1a8fcd95f15e4a17a3af |
| `drivers/gpu/drm/amd/display/dc/hwss/hw_sequencer.h` | a251fcbcef9646555e5e4a7e7fc3f716d8e8f9ad7e6859e5d21d73d5c33c0bee |
| `drivers/gpu/drm/amd/display/dc/hwss/hw_sequencer_private.h` | c906dda8ceeae340dc3495de0aa2b076519bd9c8aca69f8c285ffb51acc10e49 |
| `drivers/gpu/drm/amd/display/dc/inc/bw_fixed.h` | 5bc1f4f3eb2e21c2c2477a6ab97391533bf5024dfc2945517326578553fb47ca |
| `drivers/gpu/drm/amd/display/dc/inc/clock_source.h` | df084481f122e352541b9a11e11d97b3ea077c92cf0905169b826b9d448a9994 |
| `drivers/gpu/drm/amd/display/dc/inc/compressor.h` | 48ad025d1237477ca12ae22e3adea189736306d760993edc5b404f64bddddf55 |
| `drivers/gpu/drm/amd/display/dc/inc/core_status.h` | 9e49626668be54a8bce5855325fa0b6ecfb0308007422a9a81bf0edae324a327 |
| `drivers/gpu/drm/amd/display/dc/inc/core_types.h` | d84f61436b5c3103ed7594f90f437b55e1969f9af247be16f402dd5756b58764 |
| `drivers/gpu/drm/amd/display/dc/inc/custom_float.h` | 1fac128352fe031e00eb495e03267ab06fa6f25e2eff3b4fb22e2ecffe09ca55 |
| `drivers/gpu/drm/amd/display/dc/inc/dce_calcs.h` | 721d38cc3b44e6d5d45b6010227b0752d1c5cdd4940f25e85c5fb48e3bb66823 |
| `drivers/gpu/drm/amd/display/dc/inc/dcn_calc_math.h` | 197baec4d0046cd7d9989d59aca71f78eb44e805c8a76ff8e1a50a7ff3a2fd69 |
| `drivers/gpu/drm/amd/display/dc/inc/dcn_calcs.h` | 94b048c3046f7d22b25ac548448c68a496afcfc820f2ca1f5fc5b9b7259a1aa1 |
| `drivers/gpu/drm/amd/display/dc/inc/hw/abm.h` | d1904d11eb0b83c7648c06df16fbc817ef9ef3386844b03065a610f26fcb9d38 |
| `drivers/gpu/drm/amd/display/dc/inc/hw/audio.h` | cac0af77c98175613d5a8a6cb2c504ae795387bdf00d5925d650d0f4eea3371f |
| `drivers/gpu/drm/amd/display/dc/inc/hw/aux_engine.h` | 0e98e068fe783203ec4b6928a4d1e093515d1a6337aa1a4ab149c28acf56371c |
| `drivers/gpu/drm/amd/display/dc/inc/hw/clk_mgr.h` | 5cab85aa4bcc90e922e4dd509ba574ed4d94dd952610fbbdcff7e3761bd0bbbb |
| `drivers/gpu/drm/amd/display/dc/inc/hw/clk_mgr_internal.h` | c8517206329e37ad3a3b047b2f33edc09373836bcca66021b79ffa6123c9e13b |
| `drivers/gpu/drm/amd/display/dc/inc/hw/cursor_reg_cache.h` | a9faff5917e0b246c09e66393f0a86d035a361e31aecce805af2e47dfd36d821 |
| `drivers/gpu/drm/amd/display/dc/inc/hw/dccg.h` | b000559b14f3eca41ab2aa3b2b87c15893b02368eb86cef896712b5f1917e182 |
| `drivers/gpu/drm/amd/display/dc/inc/hw/dchubbub.h` | 40d0624f002917d23a2b89edb64279220b762b2e05ac097e1c007dacde2ab9f8 |
| `drivers/gpu/drm/amd/display/dc/inc/hw/dio.h` | 11ae610fa7d4dbdaf48b3d68dbbefaab894897dc017ba52275d7febe238ab50d |
| `drivers/gpu/drm/amd/display/dc/inc/hw/dmcu.h` | 92d387e9aa7d5bd69e67744a4693b5ec45f1b419bbd2663123deb528344f9973 |
| `drivers/gpu/drm/amd/display/dc/inc/hw/dpp.h` | ab435762d4a10d73376760033ec831a944f42acfb75926d17740ee30fe109974 |
| `drivers/gpu/drm/amd/display/dc/inc/hw/dwb.h` | 6a041286c9b09bf08b2488db3b66d4fd48604262b09a412a9c1ad5f472823aa6 |
| `drivers/gpu/drm/amd/display/dc/inc/hw/gpio.h` | 7f0a7c4637bae6468eda849b5384b06644b503172159e08cf88cacfb8c8f0392 |
| `drivers/gpu/drm/amd/display/dc/inc/hw/hubp.h` | 44a08e4f6ae18375a7b7b8fc426838c452c7e7d5a0a51ebeba0bb15d8284c3b6 |
| `drivers/gpu/drm/amd/display/dc/inc/hw/hw_shared.h` | 8ead91f074b705907ab32e95ce6eeb89d62553b0d613bb3b1489a1c6a9a72c7c |
| `drivers/gpu/drm/amd/display/dc/inc/hw/ipp.h` | e553dc7c3546bf81242087ade04d6a1a6a34719acaa3a5ce561f5b44d6c9f71c |
| `drivers/gpu/drm/amd/display/dc/inc/hw/link_encoder.h` | be8fb61de62f2e64a845490cb2ce24cf31c7b325c314d4d0131219e73d2030fc |
| `drivers/gpu/drm/amd/display/dc/inc/hw/mcif_wb.h` | 1099c09eaff57b0a09bd36f3e7562bfbecbb888888a2d1660fc166364827b9cf |
| `drivers/gpu/drm/amd/display/dc/inc/hw/mem_input.h` | dddbde00fd224127ddf02c306d2e575fa42996de489b09c8349cbbeda584f8b3 |
| `drivers/gpu/drm/amd/display/dc/inc/hw/mpc.h` | 00224b9bfece6a4be112b499912e3a4ef89d5db42734c8d4b0e469a89f83069b |
| `drivers/gpu/drm/amd/display/dc/inc/hw/opp.h` | bb53c1f168706c0c47c8b2a929456343f12cc74fa43c2073c2bd453f714954b0 |
| `drivers/gpu/drm/amd/display/dc/inc/hw/optc.h` | 2fa8f99b22ee9a63e27a22b629fa7d219365916f7007409d5f80b49aec440bbf |
| `drivers/gpu/drm/amd/display/dc/inc/hw/panel_cntl.h` | ffb1ada2dd86570e2e651a8fefdf165c0cbf521dd1c426955024a00be3ca7c16 |
| `drivers/gpu/drm/amd/display/dc/inc/hw/pg_cntl.h` | d366c9aee24237c609e5e6e0253dbf77411e72c94d7ac0f3e2ef7e43973873a3 |
| `drivers/gpu/drm/amd/display/dc/inc/hw/stream_encoder.h` | b9ed767f78554d4cb72facb3636d8f67176bea32416323e281f459134b89e40e |
| `drivers/gpu/drm/amd/display/dc/inc/hw/timing_generator.h` | f3eb812e400365565ea5f9175a00abc45f0b9273d7dd9cdd5095c8af509f1928 |
| `drivers/gpu/drm/amd/display/dc/inc/hw/transform.h` | 4fa2ea31615f807dd32f5fb9a5a4caf3d0d686d58963ce65b5574eeb52fd418b |
| `drivers/gpu/drm/amd/display/dc/inc/hw/vmid.h` | d9e11635868ed368e0fcdfe2b13a3cfbff427c1e654d70cfc06e5612f1151b10 |
| `drivers/gpu/drm/amd/display/dc/inc/hw/vpg.h` | e3d15fc0bd9a52a3eba3221eed9f0f6e37e2f45795b73e9781427375f75f0bdf |
| `drivers/gpu/drm/amd/display/dc/inc/link_enc_cfg.h` | 494238c4e0d6737500878f7fab0390002c55ac3ec5171db2807cf1ca9c433538 |
| `drivers/gpu/drm/amd/display/dc/inc/link_hwss.h` | 9f34e8ccf203d45ff20664c16617062b4e2f27a7c93f221b8a52d6dc88716900 |
| `drivers/gpu/drm/amd/display/dc/inc/link_service.h` | cf16ca626fcbb5f32382aa191bd382ab379066a7e0c6a004b35a0305e9a331a1 |
| `drivers/gpu/drm/amd/display/dc/inc/reg_helper.h` | 7b116d5b6261f7a721854cd887eca931dcfe8bb72cccd8f8d290d1a83872f709 |
| `drivers/gpu/drm/amd/display/dc/inc/resource.h` | cd6fd874358803ea1340f608673b99e10c0a0ee846a9603bd3f3e06de0fce4c2 |
| `drivers/gpu/drm/amd/display/dc/inc/soc_and_ip_translator.h` | ea0f7757f25ae20150e5ffc08e78f95bfcaf2b8f03545a0471119ecc065bf246 |
| `drivers/gpu/drm/amd/display/dc/inc/vm_helper.h` | 6a4c5bab3500e5bea3169cd7fdbd73953faeea4389a449f459f2768d6617c27a |
| `drivers/gpu/drm/amd/display/dc/irq/dce110/irq_service_dce110.c` | 90381f761944939c86a2642cff109bba3ae55861007e65a2d7a8b8f5f59c126c |
| `drivers/gpu/drm/amd/display/dc/irq/dce110/irq_service_dce110.h` | b5d440e40d252a32955b0c237d93675cfd8ca8c8e76e5f31326c5f1c8594eae7 |
| `drivers/gpu/drm/amd/display/dc/irq/dce120/irq_service_dce120.h` | 94342a0ed8adce9e5853253d492e0dc4d55e972caceb1d3dbfa4a1ed758ede1a |
| `drivers/gpu/drm/amd/display/dc/irq/dce80/irq_service_dce80.h` | 0e2908b99e970a67fd77c5124ac8c47d2e5a5971d4e6e96d11b2595fce5381d4 |
| `drivers/gpu/drm/amd/display/dc/irq/dcn10/irq_service_dcn10.h` | 1be8d99a5fa36e572f00744564365d6e677281f6165377afb07a56396483dcca |
| `drivers/gpu/drm/amd/display/dc/irq/dcn20/irq_service_dcn20.h` | 819e8d50242daedb267b046a6adead25e518cb0ccb4ea1745ce694817ad0a2e3 |
| `drivers/gpu/drm/amd/display/dc/irq/dcn30/irq_service_dcn30.c` | c930bcfd948c02797217d762e7007a0f4ec9264227451e0fa95b7a21b08b82f4 |
| `drivers/gpu/drm/amd/display/dc/irq/dcn30/irq_service_dcn30.h` | 02ec7eff8eaf48a38e92354dd98aa80252612e05de77d03bef69c05976ed0066 |
| `drivers/gpu/drm/amd/display/dc/irq/irq_service.c` | e37299bd1079843ca6d484c19e71bc65e4400ea4e0f9e6cba78b9a973757fb25 |
| `drivers/gpu/drm/amd/display/dc/irq/irq_service.h` | 20a419ca6d346d27610bcff06c342b870adec97f794e13d95244b8da50fc9f84 |
| `drivers/gpu/drm/amd/display/dc/link/accessories/link_dp_cts.c` | 8f00d4fd5c7e8a9684247a917d34c762e803be3f0b59edd4c908cbbd1b97e6f4 |
| `drivers/gpu/drm/amd/display/dc/link/accessories/link_dp_cts.h` | 5a122b56e42d16b7cc3c3c0d8ceba26244ba65f8ce8f49a43eb23f890841caf3 |
| `drivers/gpu/drm/amd/display/dc/link/accessories/link_dp_trace.c` | d103bb8ed3e3ee6c0d0280fe8deb1bc79e75bc1dec03541f25ef57b5f576c80d |
| `drivers/gpu/drm/amd/display/dc/link/accessories/link_dp_trace.h` | 7ad229104e0f76c40a3dde16278673c59e232530b9a9ee5351022016cd77cac1 |
| `drivers/gpu/drm/amd/display/dc/link/hwss/link_hwss_dio.c` | 0eeb596b3349251d50fab816c3b5cc709317203ce49137d76a117109cf14c455 |
| `drivers/gpu/drm/amd/display/dc/link/hwss/link_hwss_dio.h` | bdcd572da7d8c9af4b00a1e790253c54e862f57bce0a82c9a0a3857ccffc99ad |
| `drivers/gpu/drm/amd/display/dc/link/hwss/link_hwss_dio_fixed_vs_pe_retimer.c` | 86aeca0b6fa7cefbb548d81dfd99f5ea03e61317087118e01c1e50f9f3b75fc3 |
| `drivers/gpu/drm/amd/display/dc/link/hwss/link_hwss_dio_fixed_vs_pe_retimer.h` | 5e4ae06ffcc4424d0911abc5dfaea0aac37515e7f37d60e8a797c15741945e65 |
| `drivers/gpu/drm/amd/display/dc/link/hwss/link_hwss_dpia.c` | 372b18d374eacaf7acee993efdc28182d774e28dfeb86c600e96626210a82f03 |
| `drivers/gpu/drm/amd/display/dc/link/hwss/link_hwss_dpia.h` | 14bf580a19b117fbb57297282103f798ea28580000398f2695c9aab8d7ba8dbd |
| `drivers/gpu/drm/amd/display/dc/link/hwss/link_hwss_hpo_dp.c` | 9b7acc77c7a714d097c6e51485f83beb07241ff86bae244b0ec712ceb78406f8 |
| `drivers/gpu/drm/amd/display/dc/link/hwss/link_hwss_hpo_dp.h` | 1e62a99c4243dee32ece82d51e19089bf1fcc7b459240225d4821467533505c8 |
| `drivers/gpu/drm/amd/display/dc/link/hwss/link_hwss_hpo_fixed_vs_pe_retimer_dp.c` | b715a81ea6e3274357e078c4924bbf65c31f43d68300dd8e9317a2713459d1c9 |
| `drivers/gpu/drm/amd/display/dc/link/hwss/link_hwss_hpo_fixed_vs_pe_retimer_dp.h` | fd58a32f1b955af6c55c75dc6080611e934627d31abd7d35b1edf68367a617c5 |
| `drivers/gpu/drm/amd/display/dc/link/hwss/link_hwss_hpo_frl.c` | a4d737dd4a5fcae775f67f16ed536860a18444ab7df20aa7020a8bdf44cb0e40 |
| `drivers/gpu/drm/amd/display/dc/link/hwss/link_hwss_hpo_frl.h` | ec5777918db9ce8f4d522ecebef870824eed826a6fec2e9825df2697da662334 |
| `drivers/gpu/drm/amd/display/dc/link/hwss/link_hwss_virtual.c` | f78c70cfd1563750b8ced4baa8d4c104c66710519e918760425b8f08b356827a |
| `drivers/gpu/drm/amd/display/dc/link/hwss/link_hwss_virtual.h` | a15e7d9608f2241bf25d3686d66febc443c881ed33e6b6708da48d66c3305c71 |
| `drivers/gpu/drm/amd/display/dc/link/link_detection.c` | 9d7b00a5e640b6eac10c05cccb7a24b3c13d75ae476ad8c555f8e0b84ff65114 |
| `drivers/gpu/drm/amd/display/dc/link/link_detection.h` | dda2c8044f1bdf85e95d10e9c4b24cde299382eec6ae7f78b98ea8abfe94deba |
| `drivers/gpu/drm/amd/display/dc/link/link_dpms.c` | 7f7e3021e4b762845dfe9ebf7c14e792726ed573592c846eb6c1756aa9a79a9a |
| `drivers/gpu/drm/amd/display/dc/link/link_dpms.h` | 24b7b18e6f8f5648bfbe94078d2b656823120164b4db8f9711980c1211f4503e |
| `drivers/gpu/drm/amd/display/dc/link/link_factory.c` | 680c890af7db39409608cfa95ea2d94a36cc6489568e4102379007bc480206e9 |
| `drivers/gpu/drm/amd/display/dc/link/link_factory.h` | 00cf310d0a0af8687c4236900e7700afcd2a4ff977c6befdf0befcc841c216ab |
| `drivers/gpu/drm/amd/display/dc/link/link_resource.c` | af3fc77dc403c32c0cb655ec26df9e8f12c46def0afa35e4c62fe2c590aec39b |
| `drivers/gpu/drm/amd/display/dc/link/link_resource.h` | e1396632bdd0fd7e4c3022c91a3af820f8e4cb71ea703dbd76eb7a9371e746b8 |
| `drivers/gpu/drm/amd/display/dc/link/link_validation.c` | cd74c8af6821f7f48ac8654864f2654682e0ccd2fc790ad7f8d7944ff28ad9f6 |
| `drivers/gpu/drm/amd/display/dc/link/link_validation.h` | 1307eb955312dc3460475bb69b40fb5f6be7da3788cc52fb21dc06688281cc4b |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_ddc.c` | b32658e60f98a9efcf99ef6ef00f39bf5f777e2e661524b69676405d6c93b192 |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_ddc.h` | c1e46b52eb1df7d77093cd5cff6f761a6c96c4d25ed2a5bfa3f9b576e3577bd9 |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_dp_capability.c` | 8919d9e67d34b5686b94e342402a88eaa281401f3c9157ccd03cbfcf95dc0431 |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_dp_capability.h` | 1730a70f2f13500a4ff691a59f8827156e331199d3badfd0990407599a985ad3 |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_dp_dpia.c` | 02c12699c5c33a325f6ded965be08c7c9b47c6e2a665e230fcb2526589d629b3 |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_dp_dpia.h` | 0158ff87637fdb32f25e2d7a43532d249d4310b3864457116dddd1e010fe652d |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_dp_dpia_bw.c` | 57afb20b7512ab3577a3dfa7f1138025be28803baf8086bf3a3dadbe3c48b91c |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_dp_dpia_bw.h` | 6fa10cb71be7c3a7503143d706813bf5c10cc68d7030ba28477202401bb0e9a0 |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_dp_irq_handler.c` | 8f735ee01a103cd5800d5cee510ec75ab76f2f6c725df7b7e692661678727f13 |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_dp_irq_handler.h` | 73f76ae9e1788b2d01a96f7e60beaa12fc433db9dd1ef0703be4a4633f17fffa |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_dp_panel_replay.c` | ded3f5a568340bbdc1fff545c24be471fa07865436222c41eea4bbde57cfaaaa |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_dp_panel_replay.h` | 3528bcad20c684a8850016c24e676195f56e970ddc96dc675e6777c70ad32583 |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_dp_phy.c` | 1201d4af88367ca2145a65adc4b9859aa714ac7c39f01493928f4cdf30b27a33 |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_dp_phy.h` | 5ad47129776280ec7213849dc0fb4a0b364773988889ebac877ddc5338251c36 |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_dp_training.c` | d5d8f60b37a23402db7059ea724551cfac4ad2e3166f75bb182f78dd453110db |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_dp_training.h` | d39c2fb60bf490ef0c997e99187b68370236c23716f1979c64e6200b3aa94163 |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_dp_training_128b_132b.c` | bc6b91f26ca5a1b3ebde01f3d931f960218f57ba1436ba8a7fe0d6301da817f6 |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_dp_training_128b_132b.h` | cc387278684486c9c6980e39013b1aafd3a71381d6d85a2c418d7a1bdb6181cb |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_dp_training_8b_10b.c` | 58d89efce1705b7b04e9df7c07b9b52ba308c757e3d05f3f4dbc98334758b682 |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_dp_training_8b_10b.h` | e48954821adb318f9d122442776cd3b1c766ba517286275fa86e2c7052920e4c |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_dp_training_auxless.c` | 8d9d56a772e03f899c8c6ff58a6d9d278a7a9ca7c96d836b8965890684a0cd8a |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_dp_training_auxless.h` | 100287dd6ee2501067b235b2c51ca65ac5299389183f4402149e4335258a5b16 |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_dp_training_dpia.c` | 29c07c005a625c76cc48dfe9ea47cdda97db28ffaa3dc8088f7574ba1ad8055e |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_dp_training_dpia.h` | b3fed98751e8b366339a6fe554875265ff1e8b4d6e01cde3e5ee4b6ba751ffc3 |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_dp_training_fixed_vs_pe_retimer.c` | 44307e466b198e96cbfbe60bf5f063422966b0be713ea01622b3923104b2631c |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_dp_training_fixed_vs_pe_retimer.h` | 718dd852dde5912b06931d07dbd441724e1c1bf85f073dcc0072bde3061129e7 |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_dpcd.c` | e27ac366d9e6b23bc1a8f42f58cdf1d71058a80586d54b0fcfd82a9276fbcd4b |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_dpcd.h` | 4def5c10fdbdc7ef63d6740bcccf38c80c8117fa6585216f4ac93d66a82094da |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_edp_panel_control.c` | 7abb714a6bbfcffae799253ffc9d8ed4c4a06d346438f79cf210eebfeb85e4cd |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_edp_panel_control.h` | a0a71cffde2bd7c7578510a77a78af21d1ac3d6b07af102dcf59e488bccbf836 |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_hdmi_frl.c` | 495d5895fb7d0dd8287add0822c3b898d67467ece1751da82fef9f26a1700b2f |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_hdmi_frl.h` | f25ef4b49e370ea8a7df9271dc660518b152884ddf9f822b6250bb7573981735 |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_hpd.c` | 660c319855d4bf0141953797dcba7dbd22129ee34da0706fa1a2debfdb5d282c |
| `drivers/gpu/drm/amd/display/dc/link/protocols/link_hpd.h` | 416b0275d5dcd748c5553fb72b7e14fe5f18d7241551ce58134641f1e1dd9532 |
| `drivers/gpu/drm/amd/display/dc/mmhubbub/dcn20/dcn20_mmhubbub.c` | 3130b813a15634321c3a29d8f42085002605cb6c57d6ea7e77102cf0d0916325 |
| `drivers/gpu/drm/amd/display/dc/mmhubbub/dcn20/dcn20_mmhubbub.h` | 37e254efdb3a9d5aef36c97900c2eb3b8b920c07cce0cd9a5775454afdfc98a5 |
| `drivers/gpu/drm/amd/display/dc/mpc/dcn10/dcn10_mpc.c` | 9a26d7444fe5fb29a43cdd96c98258ba89e947af33fad8265de2238c2b76f31d |
| `drivers/gpu/drm/amd/display/dc/mpc/dcn10/dcn10_mpc.h` | 2c100a47b1c425f069f47784386d5d05735c6f5e11cb9d6a63e1398157e5fc61 |
| `drivers/gpu/drm/amd/display/dc/mpc/dcn20/dcn20_mpc.c` | 1503f9bdbed9e46cc8fe6e6c6facac2001f5e4aaaa1763f980fed891bac72111 |
| `drivers/gpu/drm/amd/display/dc/mpc/dcn20/dcn20_mpc.h` | f75ef410a0e8ff6b7dd8724dfc48fbc204ac8968578b29ba09d9dd648afad55c |
| `drivers/gpu/drm/amd/display/dc/mpc/dcn30/dcn30_mpc.c` | 63b6fa82e7bf013737f6da34832c6e21abc5b6027a9cfc61750d253c90716605 |
| `drivers/gpu/drm/amd/display/dc/mpc/dcn30/dcn30_mpc.h` | 6b089e71b3202784a3aeac4e1180c1a2a7b5bf7132c7b4947374144a9edbb2f3 |
| `drivers/gpu/drm/amd/display/dc/mpc/dcn32/dcn32_mpc.h` | 9cd98457bb56e64a94402e20d9bc8f373402a024a38fe90ce49bff08295ce48f |
| `drivers/gpu/drm/amd/display/dc/mpc/dcn401/dcn401_mpc.h` | 4b6cf870bd44eec9e474ba997a79a3c52cbba4d1ea190cf42c5eefdb6d3c3551 |
| `drivers/gpu/drm/amd/display/dc/mpc/dcn42/dcn42_mpc.h` | e238ea850e8b6a3efb96e2fa04dcb5ca4751c95870762b0b0f7aac4af5ff6593 |
| `drivers/gpu/drm/amd/display/dc/opp/dcn10/dcn10_opp.c` | 4a19f6f996d724311db2c5d51786f8900106020b5cdfda843be4d87aacfccfd9 |
| `drivers/gpu/drm/amd/display/dc/opp/dcn10/dcn10_opp.h` | 3e7b118f06a5d07903c0f4d18e9ba59fd383f3be29cd08dd40f570d880b1353a |
| `drivers/gpu/drm/amd/display/dc/opp/dcn20/dcn20_opp.c` | 8753ae08fe88c7afb747472e20cc91c20c932bb04449287c25b0c5d5aa941918 |
| `drivers/gpu/drm/amd/display/dc/opp/dcn20/dcn20_opp.h` | a161d9bb6659a5fc17b9d11801abac5f0a7c56df95591dba41a008d1426193f8 |
| `drivers/gpu/drm/amd/display/dc/optc/dcn10/dcn10_optc.c` | 43ad064bbb450851ab69fa0b0916371b5508f166254b58a0aa3a115ae6fc0951 |
| `drivers/gpu/drm/amd/display/dc/optc/dcn10/dcn10_optc.h` | a5712b13070f4c9620383a6eabddd600ff3f2fbbfccc5c293a53ce70b3eda409 |
| `drivers/gpu/drm/amd/display/dc/optc/dcn20/dcn20_optc.c` | 0dbcc45417cadca67c1fdbd766e26126df3cd6bf61dde1c0a2a89bfbecc5d381 |
| `drivers/gpu/drm/amd/display/dc/optc/dcn20/dcn20_optc.h` | cd5db1aa13821a8b499aa951e3a2b71740c241ae7f9e902035276a9d54b76477 |
| `drivers/gpu/drm/amd/display/dc/optc/dcn30/dcn30_optc.c` | f7cd7bc91b53ba104cfa1c9e5e898048ec1bb8cae59ec1eb77f0b09a30669bee |
| `drivers/gpu/drm/amd/display/dc/optc/dcn30/dcn30_optc.h` | df398bc7f673d44facc8bf58966126677698769c19b3a9f399ed1ee7ebc0e945 |
| `drivers/gpu/drm/amd/display/dc/optc/dcn301/dcn301_optc.c` | 2789ee8164332f7c936f39e57869ccd2f69614e48b5e0f6fa927492dd92cac24 |
| `drivers/gpu/drm/amd/display/dc/optc/dcn301/dcn301_optc.h` | b2080f57e46afdfa4832545e70b2ef971fb5b9ccb232a810bd14840c24ad5797 |
| `drivers/gpu/drm/amd/display/dc/resource/dce100/dce100_resource.h` | d190c6b8471cfa09a62e0018080bbbf2c86956a35cac0a4fb5221a81cb7b8287 |
| `drivers/gpu/drm/amd/display/dc/resource/dce110/dce110_resource.h` | 6843a7591dc62d3c0f642b6be95f26ba801c0b0a5b4a4f04cf85aa400a2583e8 |
| `drivers/gpu/drm/amd/display/dc/resource/dce112/dce112_resource.c` | 0827ab3f0e4c9ba27ab434c96a6e29a13fcd306422aebf23bb19561c145a7a09 |
| `drivers/gpu/drm/amd/display/dc/resource/dce112/dce112_resource.h` | ffa093962083ae5bcd0b25a5cde72b8e7892f1b579249dfcdc29f233f7f39637 |
| `drivers/gpu/drm/amd/display/dc/resource/dce120/dce120_resource.h` | 90b628048b070dff4268f6af8e4abddd358ba7e051d69a8ec93806057c92b50e |
| `drivers/gpu/drm/amd/display/dc/resource/dce80/dce80_resource.h` | aaa987342e04aebd0c52e23df432c8d999a6a6e857a97d05b70e5d6026703f7d |
| `drivers/gpu/drm/amd/display/dc/resource/dcn10/dcn10_resource.c` | 054568bb6b1e57a7b7d08d3bb34436c053b630d3ad61956da421f9e4b78a6534 |
| `drivers/gpu/drm/amd/display/dc/resource/dcn10/dcn10_resource.h` | e076e073a6443fbc35027cf86136c7f8e244887ea260a5ddddc748921a10397e |
| `drivers/gpu/drm/amd/display/dc/resource/dcn20/dcn20_resource.c` | 910c2b83d87a8088172208abdb4665871f6e7578e4d830eed1708bda7690986f |
| `drivers/gpu/drm/amd/display/dc/resource/dcn20/dcn20_resource.h` | 19800531632b3df8be1d7f176e958b5deeee4f9ddd3620095b406f44d6cc37a9 |
| `drivers/gpu/drm/amd/display/dc/resource/dcn201/dcn201_resource.h` | 737a5ff254c93a08eb56d73c0e89ad4d4e4ac190e0ffee6fdaf60a3a840b9743 |
| `drivers/gpu/drm/amd/display/dc/resource/dcn21/dcn21_resource.h` | a6568bcf43a97119798080cd145342fec54f8a420f810abe86110c5db20ce59c |
| `drivers/gpu/drm/amd/display/dc/resource/dcn30/dcn30_resource.c` | bb2c0816b1c8d40ac8184c27e7538b6765123b6a2f9554bfff5d5a9d01892aba |
| `drivers/gpu/drm/amd/display/dc/resource/dcn30/dcn30_resource.h` | 9a9199322eddb2135d461cd74363bba4dd13d0257b2b032743a66f202a069d40 |
| `drivers/gpu/drm/amd/display/dc/resource/dcn301/dcn301_resource.c` | fafee88ff39e100861e35fc8fa3c7a28f741c746da5b422b5cde74bc25f4386c |
| `drivers/gpu/drm/amd/display/dc/resource/dcn301/dcn301_resource.h` | af84e228fe8d237474f6f59c6190cffa927e4c46c76275ebdf4fb23a65bc4258 |
| `drivers/gpu/drm/amd/display/dc/resource/dcn302/dcn302_resource.h` | a9d86506a408b5b836fd9c2adf18bc48cfa256a5070ab0a0d3fd700181dd097d |
| `drivers/gpu/drm/amd/display/dc/resource/dcn303/dcn303_resource.h` | f556a511d3f8962be265f35ad8ce5a216dba038ac51496f348ce0fa67d4a5f27 |
| `drivers/gpu/drm/amd/display/dc/resource/dcn31/dcn31_resource.h` | 1ab1b7e5623fb20908920bf3a6cba2b8e3360c99200472edef076fd58620bbcb |
| `drivers/gpu/drm/amd/display/dc/resource/dcn314/dcn314_resource.h` | 93c9fbe6971fa583a14dcc48c3c74709c19ed096f018860f8aa414feb254f158 |
| `drivers/gpu/drm/amd/display/dc/resource/dcn315/dcn315_resource.h` | 4d2bb0035f7965aadece62da3e78b6e00111f144110053cb7707e617e806a00b |
| `drivers/gpu/drm/amd/display/dc/resource/dcn316/dcn316_resource.h` | 1ee2e38c64393812b04eafe08d1f8729946bea10f32f5cc60704b7b5c0a069ba |
| `drivers/gpu/drm/amd/display/dc/resource/dcn32/dcn32_resource.h` | 822bcc6e96c7a9ee6b63361b8ff78a222c39036159653c5cda6c768a7cfd9412 |
| `drivers/gpu/drm/amd/display/dc/resource/dcn321/dcn321_resource.h` | 0acde7e243e280b2f1ddac58b0c72edc4fa50bf6bc2360f0377d63c2f8de748f |
| `drivers/gpu/drm/amd/display/dc/resource/dcn35/dcn35_resource.h` | 29ded9508f342005621774ad2dabdd659f1cb912f64a735d9af330186733e545 |
| `drivers/gpu/drm/amd/display/dc/resource/dcn351/dcn351_resource.h` | ed20ebc5edf3afe006b9da8a28833b0793eec6c2a69c52499b100a9417bb6bad |
| `drivers/gpu/drm/amd/display/dc/resource/dcn36/dcn36_resource.h` | 53c99aa3f5ba769499a4e68b74ca1312d130ad4d106ad3471520e6ed012d857d |
| `drivers/gpu/drm/amd/display/dc/resource/dcn401/dcn401_resource.h` | 4076e0f6f5029fe0a48d9c8a1a9d88c31e9656ea3fab256299ac006a99a6776e |
| `drivers/gpu/drm/amd/display/dc/resource/dcn42/dcn42_resource.h` | 15bcd92ea2399fa0a69ffd141ed8a3ffed77f07054e58618f2276161318df485 |
| `drivers/gpu/drm/amd/display/dc/resource/dcn42b/dcn42b_resource.h` | 528b92e9454c3dd1d5dac277f92e56e8c3554252ae6abe1b48af954f418e0fe9 |
| `drivers/gpu/drm/amd/display/dc/resource/dcn60/dcn60_resource.h` | ae1a453e72cf41785d6460639e8dcf36b122c5af86f95c26720a5ac188e52118 |
| `drivers/gpu/drm/amd/display/dc/soc_and_ip_translator/dcn401/dcn401_soc_and_ip_translator.h` | b2f66a5d23ce8b7c3c9a401d419f1545722e55490cdf1fe40521a8b33fcea1aa |
| `drivers/gpu/drm/amd/display/dc/soc_and_ip_translator/dcn42/dcn42_soc_and_ip_translator.h` | 93f41189b8859d7badddde9c402c80f9cbb176a72d8d56682d1a0d4805eef6ca |
| `drivers/gpu/drm/amd/display/dc/soc_and_ip_translator/dcn42b/dcn42b_soc_and_ip_translator.h` | c9e161116758c2a5f0a6551a2d25a43af4c35e1c89dc56257b561f57a9cba32c |
| `drivers/gpu/drm/amd/display/dc/soc_and_ip_translator/dcn60/dcn60_soc_and_ip_translator.h` | 77f818bedfb27a3a4e9be602b488a4ce55709e7580b2eaadc5e0f0d3fe2d517a |
| `drivers/gpu/drm/amd/display/dc/soc_and_ip_translator/soc_and_ip_translator.c` | 1d15a40032807bee1d87721e889e2abc23d13bf79cdd9306a188177db323f218 |
| `drivers/gpu/drm/amd/display/dc/sspl/dc_spl.h` | cfed79ce2da39eb9d20aa8fabb917cffbc1e1381f149ad96a9cd0d2157b0f440 |
| `drivers/gpu/drm/amd/display/dc/sspl/dc_spl_types.h` | d12494849ecd6028427e3ca36b10e3692300c886ad22b581e78f53bbeebdf501 |
| `drivers/gpu/drm/amd/display/dc/sspl/spl_custom_float.h` | 82b6865223430e75a68e7e03985fcfc2a669176860543b3d91b60eeeb0222442 |
| `drivers/gpu/drm/amd/display/dc/sspl/spl_debug.h` | c0b830e4c9c366269c4ccd7c1eeee5ee51225a28eb8802c290814718c02617c2 |
| `drivers/gpu/drm/amd/display/dc/sspl/spl_fixpt31_32.h` | 83686a92154d8393be0c70d83931e01e2ab1df34bb6b457383b588c512a1d2de |
| `drivers/gpu/drm/amd/display/dc/sspl/spl_os_types.h` | a15937bdc3643371a0c25a387639c60157e8128e2e8aa718bf71edb71842c5c2 |
| `drivers/gpu/drm/amd/display/include/audio_types.h` | f288fa4229cccd4b29e8d17914f56da6bc8de6962617133dbc2c649dfa425845 |
| `drivers/gpu/drm/amd/display/include/bios_parser_interface.h` | 02b92d4e99832dfba8f44f393388ef34afd21b3a5d9673b1b907baaef7645a5d |
| `drivers/gpu/drm/amd/display/include/bios_parser_types.h` | 59226b85edd0b772e6fb6af5fa69b4eca5c30c90ac5ce36939757a204dc9545b |
| `drivers/gpu/drm/amd/display/include/dal_asic_id.h` | 59d25d077b9cd08b2001dfed9646f877782c08f16485f58d0e52feab89852903 |
| `drivers/gpu/drm/amd/display/include/ddc_service_types.h` | 8887f938ee39889f7fb9ccacda21cd2717bc535a3a21e03111384f26717db093 |
| `drivers/gpu/drm/amd/display/include/dpcd_defs.h` | 1dd15cc16be6b0f179adfe781bd6b1e81d8681a40318ad172d9e39fc3ea81c18 |
| `drivers/gpu/drm/amd/display/include/gpio_interface.h` | 9351c9f66d6a739d1d27d67f384e5200d14368d4d8a4073c9cff0c128c5ebd4f |
| `drivers/gpu/drm/amd/display/include/gpio_service_interface.h` | 1c779424a58a5726cedc94ad8b12a091eaf9b4083bfdf79923084c543da61022 |
| `drivers/gpu/drm/amd/display/include/gpio_types.h` | d5eb48254e59267d45ea0a924916e0f9ab859b087abcc1ab418919cb96a38576 |
| `drivers/gpu/drm/amd/display/include/hdcp_msg_types.h` | db84990ee700c6528d1950e79183b11ea1b9e1276c0d9db577c5796710569111 |
| `drivers/gpu/drm/amd/display/include/irq_service_interface.h` | 19417556265d4e369e238ffe4b4444f6ced84cabfd473d3e457ff90822a54c2f |
| `drivers/gpu/drm/amd/display/include/link_service_types.h` | f1e138126b3933c8ab9581aa2604b57fde389cf9163e712fa1c38b3a553eaf61 |
| `drivers/gpu/drm/amd/display/include/logger_interface.h` | 7b5ec0b1da71c597942ee21a63050401d89ca276660c0bc2803b546f348e4b5b |
| `drivers/gpu/drm/amd/display/include/logger_types.h` | 4703f67d96f59e420204bf7882b0f5c473bba37803cf93aac87ac56556fa6ee1 |
| `drivers/gpu/drm/amd/display/include/set_mode_types.h` | 93e600df0d08537afd74efdef1700e847fedfd4fc02edd24941e4f6319c5a1da |
| `drivers/gpu/drm/amd/display/include/vector.h` | 1f8934564931d466d9a24f3689861d58ffc1f912d0e4ba95df9ece672f4eafc4 |
| `drivers/gpu/drm/amd/display/modules/inc/mod_info_packet_types.h` | 047f16a32019e8996f6e43b8858f17a7ec889172244e95bd474feb774dfd0696 |
| `drivers/gpu/drm/amd/display/modules/inc/mod_power.h` | 09e773cf019249c4177910254c6d7606adbe16eed731aae9841106872358498c |
| `drivers/gpu/drm/amd/display/modules/power/power_abm.c` | ba1e619ca4c8b6785497aca2660a1b59dc51c001cd9203f1015acc61bd919c97 |
| `drivers/gpu/drm/amd/display/modules/power/power_helpers.h` | 3bf3b72b1fbcc48419110882bf980dcec11f8f9774e4a39bd6ebb9487bb1e746 |
| `drivers/gpu/drm/amd/include/asic_reg/clk/clk_11_0_0_offset.h` | e47b02014ad1a74abf4b168682214cc0172b14d49b8a53f4b87ab3894d1d58b8 |
| `drivers/gpu/drm/amd/include/asic_reg/clk/clk_11_0_0_sh_mask.h` | 26dbff62ca70625365bf8c9c6aff0133a972529735936b9b1979fc3e2d68b025 |
| `drivers/gpu/drm/amd/include/asic_reg/clk/clk_11_5_0_offset.h` | 603a3ea376d63cd898b493ba492335f6ff5fd47814cbb3ace56d1cacc79d5c93 |
| `drivers/gpu/drm/amd/include/asic_reg/clk/clk_11_5_0_sh_mask.h` | f14cde3b166536829e5e80893ce0c32bc82c63ddb1adc96bdd895732797ed33f |
| `drivers/gpu/drm/amd/include/asic_reg/dce/dce_10_0_d.h` | 8b6a1bc410ad88f433364bfe6b9c9c57ec57c969c1b92779c7d99ddc91d88801 |
| `drivers/gpu/drm/amd/include/asic_reg/dce/dce_10_0_sh_mask.h` | 28956e1b5924d2c4af7d5540134e828eb666c640e7789603c834612943d0e177 |
| `drivers/gpu/drm/amd/include/asic_reg/dce/dce_11_0_d.h` | 2481a7c7a22be120626b161284f9f0851d18b1493a55cbbe2707475020f91253 |
| `drivers/gpu/drm/amd/include/asic_reg/dce/dce_11_0_sh_mask.h` | e42e3bd9d4f80347e63894b7876cbd3b6fb00a9dbe441ac3c71f91827984c3d5 |
| `drivers/gpu/drm/amd/include/asic_reg/dce/dce_11_2_d.h` | 7f865912129ac67966827035d5a34b4362f8a3156a56e298cb995386ce77a644 |
| `drivers/gpu/drm/amd/include/asic_reg/dce/dce_11_2_sh_mask.h` | cd5dde10fcdf14c5355f54dc34c84b7fef30d8864045ae4f5172d7e66beab737 |
| `drivers/gpu/drm/amd/include/asic_reg/dce/dce_8_0_d.h` | b6d3099bd3c8561aaa989638067623db04b16cae97266ee7e591f86364f0d813 |
| `drivers/gpu/drm/amd/include/asic_reg/dce/dce_8_0_sh_mask.h` | 4e1541dd834ddf11f56498d04ab0bb1ad0f935362693590e222623a075d81341 |
| `drivers/gpu/drm/amd/include/asic_reg/dcn/dcn_1_0_offset.h` | 7c650d2868b406d3a30eb71fd8c544ff68dcc64dcf6304e033f0c59de7c1d090 |
| `drivers/gpu/drm/amd/include/asic_reg/dcn/dcn_1_0_sh_mask.h` | 6490e16ac9ec0b73a2c617c6b109ff233e09e0308d8b2082c313d2def062ffb7 |
| `drivers/gpu/drm/amd/include/asic_reg/dpcs/dpcs_2_0_0_offset.h` | 54d2beca6e09be7827772e21c79f6d425cf3c6c4883b57ff1ccccbb0de2d27f6 |
| `drivers/gpu/drm/amd/include/asic_reg/dpcs/dpcs_2_0_0_sh_mask.h` | bd491fae9f851420a27b8b6dedb63b45c95ac80b1f84936ee2b8ae72df2e66c5 |
| `drivers/gpu/drm/amd/include/asic_reg/dpcs/dpcs_3_0_0_offset.h` | 538c7ed83fbb7b9b97f0d1f67a1808e8c667f29390bdbed9cf2db7775751b1a2 |
| `drivers/gpu/drm/amd/include/asic_reg/dpcs/dpcs_3_0_0_sh_mask.h` | 5620d5b0e0793405bc7159a65ff9c3e0f503056379d15ed6af03f2a3894f3dd8 |
| `drivers/gpu/drm/amd/include/asic_reg/mmhub/mmhub_9_1_offset.h` | c1563daf2d9678f7427471cf00ac95573394dcf4b96bb07b44d9a76df4285a12 |
| `drivers/gpu/drm/amd/include/asic_reg/mmhub/mmhub_9_1_sh_mask.h` | c9fdf2aa3940e736fadc32a1ba284d97970dafb9dc6debd9c347260cd7dee7b5 |
| `drivers/gpu/drm/amd/include/asic_reg/mp/mp_11_5_0_offset.h` | 56beb8e7d9fe320e097d4fd272cef2d7afdf9eaa9c97db347344a439d0e8281d |
| `drivers/gpu/drm/amd/include/asic_reg/mp/mp_11_5_0_sh_mask.h` | bd9a5944b9e1ca5fdbd793f0c88aa91e16d45106d254f43d0a45a84c71e08324 |
| `drivers/gpu/drm/amd/include/asic_reg/nbio/nbio_2_3_offset.h` | 20157d63ad73607543c62b63245671dd76658c31acfa1036ab01efe96cdb6e1c |
| `drivers/gpu/drm/amd/include/asic_reg/nbio/nbio_7_0_offset.h` | 18264c4027683062be8abf22ec2b57b4e9f83a11fdf17ed722381116d955e582 |
| `drivers/gpu/drm/amd/include/ivsrcid/dcn/irqsrcs_dcn_1_0.h` | 33280f2e465708a3aefe4454fc145b96c4178a03e237d2549efe09cdb10ee7e9 |
| `drivers/gpu/drm/amd/include/ivsrcid/ivsrcid_vislands30.h` | 46121dd809068e3c1cdb226c9298e041a99715d53201e26a247c8774a0d0bc3e |
| `drivers/gpu/drm/amd/include/navi10_ip_offset.h` | d9488ceab9b664db8a53b0bf6efcfe355e43a4c953100a7c53da705b5fcc1d03 |
| `include/drm/display/drm_dp.h` | 7f7958ee96e2dcd2329ef53422b1801eb2ba0a2f47febdc42cfb808a45754c5f |
| `include/drm/display/drm_dsc.h` | f57cf45be321cdf4def25491ef54e2adfef9627c18cebc53bd9e2acd0fd2a394 |
| `include/drm/display/drm_dsc_helper.h` | dd0a8f30ee0c78d5ff61081f7dd928e85fd58436f6f41367e8d927ed36014f08 |
| `include/linux/hdmi.h` | f1302c1a5dc5050bfb207a298e523e91dc19ad187c412420c7280388f334efc4 |
