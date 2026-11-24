/* SPDX-License-Identifier: MIT */
/* CPU-only acceptance of successful owner-reply accounting; no GPU API. */
#include "gpud_diagnostics.h"
#include <assert.h>
#include <pthread.h>
#include <stdio.h>

static struct gpud_success_counter concurrent;
static void *worker(void *unused)
{
    (void)unused;
    for (unsigned i=0;i<1000;i++) {
        gpud_record_success(&concurrent,0,true,3);
        gpud_record_success(&concurrent,-62,true,1000);
        gpud_record_success(&concurrent,0,false,9000);
    }
    return NULL;
}
int main(void)
{
    struct gpud_success_counter counts={0};uint64_t got[3];
    gpud_record_success(&counts,-5,true,300); /* disconnected transport */
    gpud_record_success(&counts,-62,true,900); /* pending fence / timeout */
    gpud_record_success(&counts,0,false,700); /* incomplete reply */
    gpud_success_snapshot(&counts,got);assert(!got[0]&&!got[1]&&!got[2]);
    gpud_record_success(&counts,0,true,11);gpud_record_success(&counts,0,true,7);
    gpud_success_snapshot(&counts,got);assert(got[0]==2&&got[1]==18&&got[2]==11);
    pthread_t threads[4];
    for(unsigned i=0;i<4;i++)assert(!pthread_create(&threads[i],NULL,worker,NULL));
    for(unsigned i=0;i<4;i++)assert(!pthread_join(threads[i],NULL));
    gpud_success_snapshot(&concurrent,got);assert(got[0]==4000&&got[1]==12000&&got[2]==3);
    puts("gpud diagnostics: failed/incomplete replies excluded; concurrent successful work counted exactly");
}
