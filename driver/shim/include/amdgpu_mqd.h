/* SPDX-License-Identifier: MIT */
/* amdgpu_mes.h's MQD data/function structures, Linux 7.3-rc7,
 * Copyright Advanced Micro Devices, Inc. (MIT). No MES scheduler is present. */
#ifndef GPUD_AMDGPU_MQD_H
#define GPUD_AMDGPU_MQD_H
struct amdgpu_mqd_prop {
	u64 mqd_gpu_addr, hqd_base_gpu_addr, rptr_gpu_addr, wptr_gpu_addr;
	u32 queue_size;
	bool use_doorbell;
	u32 doorbell_index;
	u64 eop_gpu_addr;
	u32 hqd_pipe_priority, hqd_queue_priority, mqd_stride_size;
	bool allow_tunneling, hqd_active;
	u64 shadow_addr, gds_bkup_addr, csa_addr, fence_address;
	bool tmz_queue, kernel_queue;
	u32 *cu_mask;
	u32 cu_mask_count, cu_flags;
	bool is_user_cu_masked;
};
struct amdgpu_mqd {
	unsigned mqd_size;
	int (*init_mqd)(struct amdgpu_device *, void *, struct amdgpu_mqd_prop *);
};
#endif
