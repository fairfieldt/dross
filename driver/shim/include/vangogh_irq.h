/* SPDX-License-Identifier: MIT */
#ifndef GPUD_VANGOGH_IRQ_H
#define GPUD_VANGOGH_IRQ_H
struct amdgpu_device;
struct amdgpu_iv_entry;
/* Private adapter hooks; non-VG dispatch is unchanged. False rejects an
 * unsupported asynchronous callback before it can queue detached GPU work. */
bool gpud_vangogh_irq_before_dispatch(struct amdgpu_device *, const struct amdgpu_iv_entry *);
void gpud_vangogh_irq_after_dispatch(struct amdgpu_device *, int result);
#endif
