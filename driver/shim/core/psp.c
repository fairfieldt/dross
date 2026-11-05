/*
 * Copyright 2016 Advanced Micro Devices, Inc.
 *
 * Permission is hereby granted, free of charge, to any person obtaining a
 * copy of this software and associated documentation files (the "Software"),
 * to deal in the Software without restriction, including without limitation
 * the rights to use, copy, modify, merge, publish, distribute, sublicense,
 * and/or sell copies of the Software, and to permit persons to whom the
 * Software is furnished to do so, subject to the following conditions:
 *
 * The above copyright notice and this permission notice shall be included in
 * all copies or substantial portions of the Software.
 *
 * THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
 * IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
 * FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.  IN NO EVENT SHALL
 * THE COPYRIGHT HOLDER(S) OR AUTHOR(S) BE LIABLE FOR ANY CLAIM, DAMAGES OR
 * OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE,
 * ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR
 * OTHER DEALINGS IN THE SOFTWARE.
 *
 * Author: Huang Rui
 *
 */

/* gpud: selected upstream PSP core helpers, with a bounded single-APU
 * command runner. Hardware mailbox/ring methods remain in psp_v11_0.c. */
#include "amdgpu.h"
#include "psp_v11_0.h"
#include "soc15_common.h"

int amdgpu_force_long_training;
_Static_assert(sizeof(struct psp_gfx_rb_frame) == 64, "PSP ring ABI");
_Static_assert(sizeof(struct psp_gfx_cmd_resp) == 1024, "PSP command ABI");
_Static_assert(offsetof(struct psp_gfx_cmd_resp, resp) == 864, "PSP response ABI");
int psp_init_sos_microcode(struct psp_context *p, const char *n) { return -EOPNOTSUPP; }
int psp_init_ta_microcode(struct psp_context *p, const char *n) { return -EOPNOTSUPP; }
void amdgpu_device_vram_access(struct amdgpu_device *a, u64 pos, void *buf, size_t n, bool write)
{
 /* The supported APU does not perform discrete-GPU DRAM training. */
 abort();
}

/* Linux 7.3 amdgpu_psp.c. */
static int psp_ring_init(struct psp_context *psp,
			 enum psp_ring_type ring_type)
{
	int ret = 0;
	struct psp_ring *ring;
	struct amdgpu_device *adev = psp->adev;

	ring = &psp->km_ring;

	ring->ring_type = ring_type;

	/* allocate 4k Page of Local Frame Buffer memory for ring */
	ring->ring_size = 0x1000;
	ret = amdgpu_bo_create_kernel(adev, ring->ring_size, PAGE_SIZE,
				      AMDGPU_GEM_DOMAIN_VRAM |
				      AMDGPU_GEM_DOMAIN_GTT,
				      &adev->firmware.rbuf,
				      &ring->ring_mem_mc_addr,
				      (void **)&ring->ring_mem);
	if (ret) {
		ring->ring_size = 0;
		return ret;
	}

	return 0;
}

/* Linux 7.3 amdgpu_psp.c. */
int psp_wait_for(struct psp_context *psp, uint32_t reg_index, uint32_t reg_val,
		 uint32_t mask, uint32_t flags)
{
	bool check_changed = flags & PSP_WAITREG_CHANGED;
	bool verbose = !(flags & PSP_WAITREG_NOVERBOSE);
	uint32_t val;
	int i;
	struct amdgpu_device *adev = psp->adev;

	if (psp->adev->no_hw_access)
		return 0;

	for (i = 0; i < adev->usec_timeout; i++) {
		val = RREG32(reg_index);
		if (check_changed) {
			if (val != reg_val)
				return 0;
		} else {
			if ((val & mask) == reg_val)
				return 0;
		}
		udelay(1);
	}

	if (verbose)
		dev_err(adev->dev,
			"psp reg (0x%x) wait timed out, mask: %x, read: %x exp: %x",
			reg_index, mask, val, reg_val);

	return -ETIME;
}

/* Linux 7.3 amdgpu_psp.c. */
int psp_copy_fw(struct psp_context *psp, uint8_t *start_addr, uint32_t bin_size)
{
	int idx;

	if (!drm_dev_enter(adev_to_drm(psp->adev), &idx))
		return -ENODEV;

	if (!bin_size || bin_size > PSP_1_MEG) {
		dev_err(psp->adev->dev, "PSP firmware is invalid\n");
		drm_dev_exit(idx);
		return -EINVAL;
	}

	memset(psp->fw_pri_buf, 0, PSP_1_MEG);
	memcpy(psp->fw_pri_buf, start_addr, bin_size);

	drm_dev_exit(idx);
	return 0;
}

/* Linux 7.3 amdgpu_psp.c. */
int psp_ring_cmd_submit(struct psp_context *psp,
			uint64_t cmd_buf_mc_addr,
			uint64_t fence_mc_addr,
			int index)
{
	unsigned int psp_write_ptr_reg = 0;
	struct psp_gfx_rb_frame *write_frame;
	struct psp_ring *ring = &psp->km_ring;
	struct psp_gfx_rb_frame *ring_buffer_start = ring->ring_mem;
	struct psp_gfx_rb_frame *ring_buffer_end = ring_buffer_start +
		ring->ring_size / sizeof(struct psp_gfx_rb_frame) - 1;
	struct amdgpu_device *adev = psp->adev;
	uint32_t ring_size_dw = ring->ring_size / 4;
	uint32_t rb_frame_size_dw = sizeof(struct psp_gfx_rb_frame) / 4;

	/* KM (GPCOM) prepare write pointer */
	psp_write_ptr_reg = psp_ring_get_wptr(psp);

	/* Update KM RB frame pointer to new frame */
	/* write_frame ptr increments by size of rb_frame in bytes */
	/* psp_write_ptr_reg increments by size of rb_frame in DWORDs */
	if ((psp_write_ptr_reg % ring_size_dw) == 0)
		write_frame = ring_buffer_start;
	else
		write_frame = ring_buffer_start + (psp_write_ptr_reg / rb_frame_size_dw);
	/* Check invalid write_frame ptr address */
	if ((write_frame < ring_buffer_start) || (ring_buffer_end < write_frame)) {
		dev_err(adev->dev,
			"ring_buffer_start = %p; ring_buffer_end = %p; write_frame = %p\n",
			ring_buffer_start, ring_buffer_end, write_frame);
		dev_err(adev->dev,
			"write_frame is pointing to address out of bounds\n");
		return -EINVAL;
	}

	/* Initialize KM RB frame */
	memset(write_frame, 0, sizeof(struct psp_gfx_rb_frame));

	/* Update KM RB frame */
	write_frame->cmd_buf_addr_hi = upper_32_bits(cmd_buf_mc_addr);
	write_frame->cmd_buf_addr_lo = lower_32_bits(cmd_buf_mc_addr);
	write_frame->fence_addr_hi = upper_32_bits(fence_mc_addr);
	write_frame->fence_addr_lo = lower_32_bits(fence_mc_addr);
	write_frame->fence_value = index;
	amdgpu_device_flush_hdp(adev, NULL);

	/* Update the write Pointer in DWORDs */
	psp_write_ptr_reg = (psp_write_ptr_reg + rb_frame_size_dw) % ring_size_dw;
	psp_ring_set_wptr(psp, psp_write_ptr_reg);
	return 0;
}

/* Linux 7.3 amdgpu_psp.c. */
int psp_init_asd_microcode(struct psp_context *psp, const char *chip_name)
{
	struct amdgpu_device *adev = psp->adev;
	const struct psp_firmware_header_v1_0 *asd_hdr;
	int err = 0;

	err = amdgpu_ucode_request(adev, &adev->psp.asd_fw, AMDGPU_UCODE_REQUIRED,
				   "amdgpu/%s_asd.bin", chip_name);
	if (err)
		goto out;

	asd_hdr = (const struct psp_firmware_header_v1_0 *)adev->psp.asd_fw->data;
	adev->psp.asd_context.bin_desc.fw_version = le32_to_cpu(asd_hdr->header.ucode_version);
	adev->psp.asd_context.bin_desc.feature_version = le32_to_cpu(asd_hdr->sos.fw_version);
	adev->psp.asd_context.bin_desc.size_bytes = le32_to_cpu(asd_hdr->header.ucode_size_bytes);
	adev->psp.asd_context.bin_desc.start_addr = (uint8_t *)asd_hdr +
				le32_to_cpu(asd_hdr->header.ucode_array_offset_bytes);
	return 0;
out:
	amdgpu_ucode_release(&adev->psp.asd_fw);
	return err;
}

/* Linux 7.3 amdgpu_psp.c. */
int psp_init_toc_microcode(struct psp_context *psp, const char *chip_name)
{
	struct amdgpu_device *adev = psp->adev;
	const struct psp_firmware_header_v1_0 *toc_hdr;
	int err = 0;

	if (amdgpu_ip_version(adev, MP0_HWIP, 0) == IP_VERSION(15, 0, 8) &&
	    adev->rev_id == 0)
		err = amdgpu_ucode_request(adev, &adev->psp.toc_fw, AMDGPU_UCODE_REQUIRED,
				   "amdgpu/%s_toc_1.bin", chip_name);
	else
		err = amdgpu_ucode_request(adev, &adev->psp.toc_fw, AMDGPU_UCODE_REQUIRED,
				   "amdgpu/%s_toc.bin", chip_name);
	if (err)
		goto out;

	toc_hdr = (const struct psp_firmware_header_v1_0 *)adev->psp.toc_fw->data;
	adev->psp.toc.fw_version = le32_to_cpu(toc_hdr->header.ucode_version);
	adev->psp.toc.feature_version = le32_to_cpu(toc_hdr->sos.fw_version);
	adev->psp.toc.size_bytes = le32_to_cpu(toc_hdr->header.ucode_size_bytes);
	adev->psp.toc.start_addr = (uint8_t *)toc_hdr +
				le32_to_cpu(toc_hdr->header.ucode_array_offset_bytes);
	return 0;
out:
	amdgpu_ucode_release(&adev->psp.toc_fw);
	return err;
}

/* Linux 7.3 amdgpu_psp.c. */
int amdgpu_psp_get_fw_type(struct amdgpu_firmware_info *ucode,
			   enum psp_gfx_fw_type *type)
{
	switch (ucode->ucode_id) {
	case AMDGPU_UCODE_ID_CAP:
		*type = GFX_FW_TYPE_CAP;
		break;
	case AMDGPU_UCODE_ID_SDMA0:
		*type = GFX_FW_TYPE_SDMA0;
		break;
	case AMDGPU_UCODE_ID_SDMA1:
		*type = GFX_FW_TYPE_SDMA1;
		break;
	case AMDGPU_UCODE_ID_SDMA2:
		*type = GFX_FW_TYPE_SDMA2;
		break;
	case AMDGPU_UCODE_ID_SDMA3:
		*type = GFX_FW_TYPE_SDMA3;
		break;
	case AMDGPU_UCODE_ID_SDMA4:
		*type = GFX_FW_TYPE_SDMA4;
		break;
	case AMDGPU_UCODE_ID_SDMA5:
		*type = GFX_FW_TYPE_SDMA5;
		break;
	case AMDGPU_UCODE_ID_SDMA6:
		*type = GFX_FW_TYPE_SDMA6;
		break;
	case AMDGPU_UCODE_ID_SDMA7:
		*type = GFX_FW_TYPE_SDMA7;
		break;
	case AMDGPU_UCODE_ID_CP_MES:
		*type = GFX_FW_TYPE_CP_MES;
		break;
	case AMDGPU_UCODE_ID_CP_MES_DATA:
		*type = GFX_FW_TYPE_MES_STACK;
		break;
	case AMDGPU_UCODE_ID_CP_MES1:
		*type = GFX_FW_TYPE_CP_MES_KIQ;
		break;
	case AMDGPU_UCODE_ID_CP_MES1_DATA:
		*type = GFX_FW_TYPE_MES_KIQ_STACK;
		break;
	case AMDGPU_UCODE_ID_CP_CE:
		*type = GFX_FW_TYPE_CP_CE;
		break;
	case AMDGPU_UCODE_ID_CP_PFP:
		*type = GFX_FW_TYPE_CP_PFP;
		break;
	case AMDGPU_UCODE_ID_CP_ME:
		*type = GFX_FW_TYPE_CP_ME;
		break;
	case AMDGPU_UCODE_ID_CP_MEC1:
		*type = GFX_FW_TYPE_CP_MEC;
		break;
	case AMDGPU_UCODE_ID_CP_MEC1_JT:
		*type = GFX_FW_TYPE_CP_MEC_ME1;
		break;
	case AMDGPU_UCODE_ID_CP_MEC2:
		*type = GFX_FW_TYPE_CP_MEC;
		break;
	case AMDGPU_UCODE_ID_CP_MEC2_JT:
		*type = GFX_FW_TYPE_CP_MEC_ME2;
		break;
	case AMDGPU_UCODE_ID_RLC_P:
		*type = GFX_FW_TYPE_RLC_P;
		break;
	case AMDGPU_UCODE_ID_RLC_V:
		*type = GFX_FW_TYPE_RLC_V;
		break;
	case AMDGPU_UCODE_ID_RLC_G:
		*type = GFX_FW_TYPE_RLC_G;
		break;
	case AMDGPU_UCODE_ID_RLC_RESTORE_LIST_CNTL:
		*type = GFX_FW_TYPE_RLC_RESTORE_LIST_SRM_CNTL;
		break;
	case AMDGPU_UCODE_ID_RLC_RESTORE_LIST_GPM_MEM:
		*type = GFX_FW_TYPE_RLC_RESTORE_LIST_GPM_MEM;
		break;
	case AMDGPU_UCODE_ID_RLC_RESTORE_LIST_SRM_MEM:
		*type = GFX_FW_TYPE_RLC_RESTORE_LIST_SRM_MEM;
		break;
	case AMDGPU_UCODE_ID_RLC_IRAM:
		*type = GFX_FW_TYPE_RLC_IRAM;
		break;
	case AMDGPU_UCODE_ID_RLC_DRAM:
		*type = GFX_FW_TYPE_RLC_DRAM_BOOT;
		break;
	case AMDGPU_UCODE_ID_RLC_IRAM_1:
		*type = GFX_FW_TYPE_RLX6_UCODE_CORE1;
		break;
	case AMDGPU_UCODE_ID_RLC_DRAM_1:
		*type = GFX_FW_TYPE_RLX6_DRAM_BOOT_CORE1;
		break;
	case AMDGPU_UCODE_ID_GLOBAL_TAP_DELAYS:
		*type = GFX_FW_TYPE_GLOBAL_TAP_DELAYS;
		break;
	case AMDGPU_UCODE_ID_SE0_TAP_DELAYS:
		*type = GFX_FW_TYPE_SE0_TAP_DELAYS;
		break;
	case AMDGPU_UCODE_ID_SE1_TAP_DELAYS:
		*type = GFX_FW_TYPE_SE1_TAP_DELAYS;
		break;
	case AMDGPU_UCODE_ID_SE2_TAP_DELAYS:
		*type = GFX_FW_TYPE_SE2_TAP_DELAYS;
		break;
	case AMDGPU_UCODE_ID_SE3_TAP_DELAYS:
		*type = GFX_FW_TYPE_SE3_TAP_DELAYS;
		break;
	case AMDGPU_UCODE_ID_SMC:
		*type = GFX_FW_TYPE_SMU;
		break;
	case AMDGPU_UCODE_ID_PPTABLE:
		*type = GFX_FW_TYPE_PPTABLE;
		break;
	case AMDGPU_UCODE_ID_UVD:
		*type = GFX_FW_TYPE_UVD;
		break;
	case AMDGPU_UCODE_ID_UVD1:
		*type = GFX_FW_TYPE_UVD1;
		break;
	case AMDGPU_UCODE_ID_VCE:
		*type = GFX_FW_TYPE_VCE;
		break;
	case AMDGPU_UCODE_ID_VCN:
		*type = GFX_FW_TYPE_VCN;
		break;
	case AMDGPU_UCODE_ID_VCN1:
		*type = GFX_FW_TYPE_VCN1;
		break;
	case AMDGPU_UCODE_ID_DMCU_ERAM:
		*type = GFX_FW_TYPE_DMCU_ERAM;
		break;
	case AMDGPU_UCODE_ID_DMCU_INTV:
		*type = GFX_FW_TYPE_DMCU_ISR;
		break;
	case AMDGPU_UCODE_ID_VCN0_RAM:
		*type = GFX_FW_TYPE_VCN0_RAM;
		break;
	case AMDGPU_UCODE_ID_VCN1_RAM:
		*type = GFX_FW_TYPE_VCN1_RAM;
		break;
	case AMDGPU_UCODE_ID_DMCUB:
		*type = GFX_FW_TYPE_DMUB;
		break;
	case AMDGPU_UCODE_ID_SDMA_UCODE_TH0:
	case AMDGPU_UCODE_ID_SDMA_RS64:
		*type = GFX_FW_TYPE_SDMA_UCODE_TH0;
		break;
	case AMDGPU_UCODE_ID_SDMA_UCODE_TH1:
		*type = GFX_FW_TYPE_SDMA_UCODE_TH1;
		break;
	case AMDGPU_UCODE_ID_IMU_I:
		*type = GFX_FW_TYPE_IMU_I;
		break;
	case AMDGPU_UCODE_ID_IMU_D:
		*type = GFX_FW_TYPE_IMU_D;
		break;
	case AMDGPU_UCODE_ID_CP_RS64_PFP:
		*type = GFX_FW_TYPE_RS64_PFP;
		break;
	case AMDGPU_UCODE_ID_CP_RS64_ME:
		*type = GFX_FW_TYPE_RS64_ME;
		break;
	case AMDGPU_UCODE_ID_CP_RS64_MEC:
		*type = GFX_FW_TYPE_RS64_MEC;
		break;
	case AMDGPU_UCODE_ID_CP_RS64_PFP_P0_STACK:
		*type = GFX_FW_TYPE_RS64_PFP_P0_STACK;
		break;
	case AMDGPU_UCODE_ID_CP_RS64_PFP_P1_STACK:
		*type = GFX_FW_TYPE_RS64_PFP_P1_STACK;
		break;
	case AMDGPU_UCODE_ID_CP_RS64_ME_P0_STACK:
		*type = GFX_FW_TYPE_RS64_ME_P0_STACK;
		break;
	case AMDGPU_UCODE_ID_CP_RS64_ME_P1_STACK:
		*type = GFX_FW_TYPE_RS64_ME_P1_STACK;
		break;
	case AMDGPU_UCODE_ID_CP_RS64_MEC_P0_STACK:
		*type = GFX_FW_TYPE_RS64_MEC_P0_STACK;
		break;
	case AMDGPU_UCODE_ID_CP_RS64_MEC_P1_STACK:
		*type = GFX_FW_TYPE_RS64_MEC_P1_STACK;
		break;
	case AMDGPU_UCODE_ID_CP_RS64_MEC_P2_STACK:
		*type = GFX_FW_TYPE_RS64_MEC_P2_STACK;
		break;
	case AMDGPU_UCODE_ID_CP_RS64_MEC_P3_STACK:
		*type = GFX_FW_TYPE_RS64_MEC_P3_STACK;
		break;
	case AMDGPU_UCODE_ID_VPE_CTX:
		*type = GFX_FW_TYPE_VPEC_FW1;
		break;
	case AMDGPU_UCODE_ID_VPE_CTL:
		*type = GFX_FW_TYPE_VPEC_FW2;
		break;
	case AMDGPU_UCODE_ID_VPE:
		*type = GFX_FW_TYPE_VPE;
		break;
	case AMDGPU_UCODE_ID_UMSCH_MM_UCODE:
		*type = GFX_FW_TYPE_UMSCH_UCODE;
		break;
	case AMDGPU_UCODE_ID_UMSCH_MM_DATA:
		*type = GFX_FW_TYPE_UMSCH_DATA;
		break;
	case AMDGPU_UCODE_ID_UMSCH_MM_CMD_BUFFER:
		*type = GFX_FW_TYPE_UMSCH_CMD_BUFFER;
		break;
	case AMDGPU_UCODE_ID_P2S_TABLE:
		*type = GFX_FW_TYPE_P2S_TABLE;
		break;
	case AMDGPU_UCODE_ID_JPEG_RAM:
		*type = GFX_FW_TYPE_JPEG_RAM;
		break;
	case AMDGPU_UCODE_ID_ISP:
		*type = GFX_FW_TYPE_ISP;
		break;
	case AMDGPU_UCODE_ID_MAXIMUM:
	default:
		return -EINVAL;
	}

	return 0;
}

/* Every native PSP operation is synchronous. A timed-out command must not
 * release its backing while the firmware may still be using it. */
static int command(struct psp_context *p, struct psp_gfx_cmd_resp *cmd)
{
	memset(p->cmd_buf_mem, 0, PSP_CMD_BUFFER_SIZE);
	memcpy(p->cmd_buf_mem, cmd, sizeof(*cmd));
	u32 seq = atomic_inc_return(&p->fence_value);
	int r = psp_ring_cmd_submit(p, p->cmd_buf_mc_addr, p->fence_buf_mc_addr, seq);
	if (r) return r;
	u64 deadline = lkpi_ktime_ns() + 500000000;
	for (;;) {
		amdgpu_device_invalidate_hdp(p->adev, NULL);
		if (le32_to_cpu(READ_ONCE(*(u32 *)p->fence_buf)) == seq) break;
		if (lkpi_ktime_ns() >= deadline) {
			dev_err(p->adev->dev, "PSP: command %#x fence timed out\n", cmd->cmd_id);
			return -ETIMEDOUT;
		}
		udelay(10);
	}
	memcpy(&cmd->resp, &p->cmd_buf_mem->resp, sizeof(cmd->resp));
	if (cmd->resp.status) {
		dev_err(p->adev->dev, "PSP: command %#x status %#x\n", cmd->cmd_id, cmd->resp.status);
		return -EIO;
	}
	return 0;
}

/* Select the same payloads as Linux amdgpu_ucode_init_single_fw. The native
 * path accepts only this APU's SDMA v1, CP v1 and RLC v2.1 images. */
int gpud_psp_payload(struct amdgpu_device *a, struct amdgpu_firmware_info *u,
		     const u8 **data, u32 *size)
{
	if (!u->fw || u->fw->size < sizeof(struct common_firmware_header)) return -EINVAL;
	const struct common_firmware_header *h = (const void *)u->fw->data;
	const struct gfx_firmware_header_v1_0 *cp = (const void *)h;
	u32 off = le32_to_cpu(h->ucode_array_offset_bytes), n = le32_to_cpu(h->ucode_size_bytes);
	switch (u->ucode_id) {
	case AMDGPU_UCODE_ID_SDMA0:
	case AMDGPU_UCODE_ID_CP_CE:
	case AMDGPU_UCODE_ID_CP_PFP:
	case AMDGPU_UCODE_ID_CP_ME:
	case AMDGPU_UCODE_ID_RLC_G: break;
	case AMDGPU_UCODE_ID_DMCUB:
		if (u->fw->size < sizeof(struct dmcub_firmware_header_v1_0)) return -EINVAL;
		n = le32_to_cpu(((const struct dmcub_firmware_header_v1_0 *)h)->inst_const_bytes);
		break;
	case AMDGPU_UCODE_ID_CP_MEC1:
	case AMDGPU_UCODE_ID_CP_MEC2:
		if (u->fw->size < sizeof(*cp) || le32_to_cpu(cp->jt_size) > n / 4) return -EINVAL;
		n -= le32_to_cpu(cp->jt_size) * 4;
		break;
	case AMDGPU_UCODE_ID_RLC_RESTORE_LIST_CNTL:
		*data = a->gfx.rlc.save_restore_list_cntl; n = a->gfx.rlc.save_restore_list_cntl_size_bytes; goto rlc;
	case AMDGPU_UCODE_ID_RLC_RESTORE_LIST_GPM_MEM:
		*data = a->gfx.rlc.save_restore_list_gpm; n = a->gfx.rlc.save_restore_list_gpm_size_bytes; goto rlc;
	case AMDGPU_UCODE_ID_RLC_RESTORE_LIST_SRM_MEM:
		*data = a->gfx.rlc.save_restore_list_srm; n = a->gfx.rlc.save_restore_list_srm_size_bytes; goto rlc;
	default: return -EOPNOTSUPP;
	}
	if (off > u->fw->size || n > u->fw->size - off) return -EINVAL;
	*data = u->fw->data + off;
rlc:;
	uintptr_t start = (uintptr_t)u->fw->data, ptr = (uintptr_t)*data;
	if (!n || n > PSP_1_MEG || (n & 3) || ptr < start ||
	    ptr - start > u->fw->size || n > u->fw->size - (ptr - start)) return -EINVAL;
	*size = n;
	return 0;
}

int gpud_psp_firmware(const char *name, const void *data, size_t size)
{
	if (!strcmp(name, "amdgpu/vangogh_dmcub.bin")) {
		const struct dmcub_firmware_header_v1_0 *d = data;
		if (!data || size < sizeof(*d) || le32_to_cpu(d->header.size_bytes) != size) return -EINVAL;
		u64 off = le32_to_cpu(d->header.ucode_array_offset_bytes);
		u64 inst = le32_to_cpu(d->inst_const_bytes), bss = le32_to_cpu(d->bss_data_bytes);
		return le16_to_cpu(d->header.header_version_major) == 1 && inst && !(inst & 3) &&
			inst <= PSP_1_MEG && off + inst + bss <= size ? 0 : -EINVAL;
	}
	if (strcmp(name, "amdgpu/vangogh_asd.bin") && strcmp(name, "amdgpu/vangogh_toc.bin")) return 0;
	if (!data || size < sizeof(struct psp_firmware_header_v1_0) || size > PSP_1_MEG) return -EINVAL;
	const struct common_firmware_header *h = data;
	u32 off = le32_to_cpu(h->ucode_array_offset_bytes), n = le32_to_cpu(h->ucode_size_bytes);
	/* These v1.0 images have a 68-byte padded header. Linux consumes the
	 * common header and sos descriptor, so allow the declared padding. */
	return le32_to_cpu(h->size_bytes) == size && le32_to_cpu(h->header_size_bytes) >= sizeof(struct psp_firmware_header_v1_0) &&
		le16_to_cpu(h->header_version_major) == 1 && !le16_to_cpu(h->header_version_minor) &&
		le16_to_cpu(h->ip_version_major) == 11 && !le16_to_cpu(h->ip_version_minor) &&
		off >= le32_to_cpu(h->header_size_bytes) && !(off & 3) && n && !(n & 3) &&
		off <= size && n <= size - off ? 0 : -EINVAL;
}

static int psp_start(struct amdgpu_device *a, bool resume)
{
	struct psp_context *p = &a->psp;
	struct psp_gfx_cmd_resp cmd = {0};
	int r;
	if (a->asic_type != CHIP_VANGOGH || amdgpu_ip_version(a, MP0_HWIP, 0) != IP_VERSION(11, 5, 0) ||
	    a->firmware.load_type != AMDGPU_FW_LOAD_PSP) return -EINVAL;
	if (!resume) {
		p->adev = a; p->autoload_supported = true; p->boot_time_tmr = false;
		mutex_init(&p->mutex);
		psp_v11_0_set_psp_funcs(p);
		r = psp_init_microcode(p); if (r) return r;
	} else if (!p->fw_pri_bo || !p->fence_buf_bo || !p->cmd_buf_bo || !p->tmr_bo ||
		   !a->firmware.rbuf || p->asd_context.initialized) return -EINVAL;
#define ALLOC(bytes, align, domain, bo, gpu, cpu) do { \
	r = amdgpu_bo_create_kernel(a, bytes, align, domain, bo, gpu, (void **)cpu); if (r) return r; \
} while (0)
	ALLOC(PSP_1_MEG, PSP_1_MEG, AMDGPU_GEM_DOMAIN_GTT, &p->fw_pri_bo, &p->fw_pri_mc_addr, &p->fw_pri_buf);
	ALLOC(PSP_FENCE_BUFFER_SIZE, PAGE_SIZE, AMDGPU_GEM_DOMAIN_VRAM, &p->fence_buf_bo, &p->fence_buf_mc_addr, &p->fence_buf);
	ALLOC(PSP_CMD_BUFFER_SIZE, PAGE_SIZE, AMDGPU_GEM_DOMAIN_VRAM, &p->cmd_buf_bo, &p->cmd_buf_mc_addr, &p->cmd_buf_mem);
	r = psp_ring_init(p, PSP_RING_TYPE__KM); if (r) return r;
	/* A stopped ring retains its allocation, but no queued command. Both
	 * the firmware ring pointers and this host producer restart at zero. */
	p->km_ring.ring_wptr = 0;
	memset_io(p->km_ring.ring_mem, 0, p->km_ring.ring_size);
	memset_io(p->fence_buf, 0, PSP_FENCE_BUFFER_SIZE);
	atomic_set(&p->fence_value, 0);
	dev_info(a->dev, "PSP: creating kernel ring at %#llx\n", (unsigned long long)p->km_ring.ring_mem_mc_addr);
	r = psp_ring_create(p, PSP_RING_TYPE__KM); if (r) return r;
	r = psp_copy_fw(p, p->toc.start_addr, p->toc.size_bytes); if (r) return r;
	cmd.cmd_id = GFX_CMD_ID_LOAD_TOC;
	cmd.cmd.cmd_load_toc.toc_phy_addr_lo = lower_32_bits(p->fw_pri_mc_addr);
	cmd.cmd.cmd_load_toc.toc_phy_addr_hi = upper_32_bits(p->fw_pri_mc_addr);
	cmd.cmd.cmd_load_toc.toc_size = p->toc.size_bytes;
	r = command(p, &cmd); if (r) return r;
	u32 tmr_size = cmd.resp.tmr_size;
	if (tmr_size < PSP_TMR_ALIGNMENT || tmr_size > (24 << 20) || (tmr_size & (PAGE_SIZE - 1))) return -EINVAL;
	if (p->tmr_bo && p->tmr_bo->size < tmr_size) return -ENOSPC;
	ALLOC(tmr_size, PSP_TMR_ALIGNMENT, AMDGPU_GEM_DOMAIN_VRAM, &p->tmr_bo, &p->tmr_mc_addr, NULL);
#undef ALLOC
	memset(&cmd, 0, sizeof(cmd)); cmd.cmd_id = GFX_CMD_ID_SETUP_TMR;
	u64 pa = amdgpu_gmc_vram_mc2pa(a, p->tmr_mc_addr);
	cmd.cmd.cmd_setup_tmr.buf_phy_addr_lo = lower_32_bits(p->tmr_mc_addr);
	cmd.cmd.cmd_setup_tmr.buf_phy_addr_hi = upper_32_bits(p->tmr_mc_addr);
	cmd.cmd.cmd_setup_tmr.buf_size = tmr_size;
	cmd.cmd.cmd_setup_tmr.bitfield.virt_phy_addr = 1;
	cmd.cmd.cmd_setup_tmr.system_phy_addr_lo = lower_32_bits(pa);
	cmd.cmd.cmd_setup_tmr.system_phy_addr_hi = upper_32_bits(pa);
	r = command(p, &cmd); if (r) return r;
	dev_info(a->dev, "PSP: TOC accepted; %#x bytes of TMR at %#llx\n", tmr_size, (unsigned long long)pa);
	for (unsigned i = 0; i < AMDGPU_UCODE_ID_MAXIMUM; i++) {
		struct amdgpu_firmware_info *u = &a->firmware.ucode[i];
		if (!u->fw || i == AMDGPU_UCODE_ID_CP_MEC1_JT || i == AMDGPU_UCODE_ID_CP_MEC2_JT) continue;
		const u8 *data; u32 size;
		r = gpud_psp_payload(a, u, &data, &size); if (r) return r;
		r = psp_copy_fw(p, (u8 *)data, size); if (r) return r;
		memset(&cmd, 0, sizeof(cmd)); cmd.cmd_id = GFX_CMD_ID_LOAD_IP_FW;
		cmd.cmd.cmd_load_ip_fw.fw_phy_addr_lo = lower_32_bits(p->fw_pri_mc_addr);
		cmd.cmd.cmd_load_ip_fw.fw_phy_addr_hi = upper_32_bits(p->fw_pri_mc_addr);
		cmd.cmd.cmd_load_ip_fw.fw_size = size;
		r = amdgpu_psp_get_fw_type(u, &cmd.cmd.cmd_load_ip_fw.fw_type); if (r) return r;
		dev_info(a->dev, "PSP: loading IP firmware %u, %u bytes\n", i, size);
		r = command(p, &cmd); if (r) return r;
		u->tmr_mc_addr_lo = cmd.resp.fw_addr_lo; u->tmr_mc_addr_hi = cmd.resp.fw_addr_hi;
		if (i == AMDGPU_UCODE_ID_RLC_G) {
			memset(&cmd, 0, sizeof(cmd)); cmd.cmd_id = GFX_CMD_ID_AUTOLOAD_RLC;
			r = command(p, &cmd); if (r) return r;
			dev_info(a->dev, "PSP: RLC autoload completed\n");
		}
	}
	/* ASD follows the graphics autoload in Linux's load order. */
	r = psp_copy_fw(p, p->asd_context.bin_desc.start_addr, p->asd_context.bin_desc.size_bytes); if (r) return r;
	memset(&cmd, 0, sizeof(cmd)); cmd.cmd_id = GFX_CMD_ID_LOAD_ASD;
	cmd.cmd.cmd_load_ta.app_phy_addr_lo = lower_32_bits(p->fw_pri_mc_addr);
	cmd.cmd.cmd_load_ta.app_phy_addr_hi = upper_32_bits(p->fw_pri_mc_addr);
	cmd.cmd.cmd_load_ta.app_len = p->asd_context.bin_desc.size_bytes;
	r = command(p, &cmd); if (r) return r;
	p->asd_context.session_id = cmd.resp.session_id; p->asd_context.initialized = true;
	return 0;
}

int gpud_psp_start(struct amdgpu_device *a) { return psp_start(a, false); }
int gpud_psp_resume(struct amdgpu_device *a) { return psp_start(a, true); }

/* Linux's psp_suspend unloads ASD/TMR and stops the ring, retaining all BOs
 * and firmware objects. ring_destroy would release its backing too early. */
int gpud_psp_suspend(struct amdgpu_device *a)
{
	struct psp_context *p = &a->psp;
	struct psp_gfx_cmd_resp cmd = {0};
	int r;
	if (p->asd_context.initialized) {
		cmd.cmd_id = GFX_CMD_ID_UNLOAD_TA;
		cmd.cmd.cmd_unload_ta.session_id = p->asd_context.session_id;
		r = command(p, &cmd); if (r) return r;
		p->asd_context.initialized = false;
	}
	memset(&cmd, 0, sizeof(cmd)); cmd.cmd_id = GFX_CMD_ID_DESTROY_TMR;
	r = command(p, &cmd); if (r) return r;
	r = psp_ring_stop(p, PSP_RING_TYPE__KM); if (r) return r;
	dev_info(a->dev, "PSP: TMR and kernel ring stopped; backing retained\n");
	return 0;
}

/* Only after gpud_psp_suspend has acknowledged every hardware stop. */
void gpud_psp_release(struct amdgpu_device *a)
{
	struct psp_context *p = &a->psp;
	amdgpu_bo_free_kernel(&a->firmware.rbuf, &p->km_ring.ring_mem_mc_addr, (void **)&p->km_ring.ring_mem);
	amdgpu_bo_free_kernel(&p->tmr_bo, NULL, NULL);
	amdgpu_bo_free_kernel(&p->fw_pri_bo, NULL, NULL);
	amdgpu_bo_free_kernel(&p->fence_buf_bo, NULL, NULL);
	amdgpu_bo_free_kernel(&p->cmd_buf_bo, NULL, NULL);
	amdgpu_ucode_release(&p->asd_fw); amdgpu_ucode_release(&p->toc_fw);
	dev_info(a->dev, "PSP: backing released\n");
}

void gpud_psp_stop(struct amdgpu_device *a)
{
	if (gpud_psp_suspend(a)) abort();
	gpud_psp_release(a);
}
