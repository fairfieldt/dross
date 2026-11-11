/* SPDX-License-Identifier: GPL-2.0-or-later */
#include "asahi_drm.h"
#include <stdio.h>
int main(void)
{
    const struct drm_asahi_cmd_compute commands[2]={
        {.sampler_count=7,.cdm_ctrl_stream_base=0x1500020000,.cdm_ctrl_stream_end=0x150002002c,
         .sampler_heap=0x1500040000,.helper={.binary=0x1234001,.cfg=0x40,.data=0x1500050000},
         .ts={.start={.handle=7,.offset=16},.end={.handle=8,.offset=24}}},
        {.cdm_ctrl_stream_base=0x1501020000,.cdm_ctrl_stream_end=0x150102002c,
         .helper={.data=0xfedcba9876543210}},
    };
    return fwrite(commands,1,sizeof(commands),stdout)==sizeof(commands)?0:1;
}
