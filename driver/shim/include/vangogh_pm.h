/* SPDX-License-Identifier: MIT */
#ifndef GPUD_VANGOGH_PM_H
#define GPUD_VANGOGH_PM_H

struct amdgpu_device;
struct drm_amdgpu_info_device;

int gpud_vangogh_smu_probe(struct amdgpu_device *);
int gpud_vangogh_pm_init(struct amdgpu_device *);
int gpud_vangogh_pm_suspend(struct amdgpu_device *);
int gpud_vangogh_pm_resume(struct amdgpu_device *);
void gpud_vangogh_pm_fini(struct amdgpu_device *);
void gpud_vangogh_pm_clock_info(struct amdgpu_device *, struct drm_amdgpu_info_device *);
void gpud_vangogh_pm_dump(struct amdgpu_device *);

#endif
