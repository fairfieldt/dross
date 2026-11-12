"""Keep the externally armed J413 60s watchdog through native RAM payload entry.

No feed, rearm, disable or changed timeout is permitted for a matching guard.
Qualification controls return to the native loader proxy with a RAM phase word;
that proxy is deliberately not counted as recovery of installed m1n1.
"""
GUARD='j413-preserve-external-wdt60-v1'
C = r'''
/* DROSS-RAM-WDT60-V1: read-only admission of the external recovery timer. */
volatile u64 dross_ram_phase = 0;
bool wdt_dross_guard_ready(void)
{
    return chip_id == T8112 && wdt_base == 0x23d2b0000 &&
           read32(wdt_base + WDT_CTL) == 4 &&
           read32(wdt_base + WDT_ALARM) == 1440000000;
}
void wdt_dross_phase(u64 phase) { dross_ram_phase = phase; }
'''


def patch_sources(originals):
    result=dict(originals)
    wdt=result['src/wdt.c']
    anchor='static u64 wdt_base = 0;'
    if wdt.count(anchor)!=1:raise ValueError('pinned WDT anchor changed')
    wdt=wdt.replace(anchor,anchor+'\n'+C)
    anchor='    printf("Primary WDT register @ 0x%lx\\n", wdt_base);'
    if wdt.count(anchor)!=1:raise ValueError('pinned WDT disable changed')
    wdt=wdt.replace(anchor,'''    if (wdt_dross_guard_ready()) {
        printf("DROSS-RAM-WDT60-V1 preserved; counter not reset\\n");
        return;
    }
'''+anchor)
    wdt=wdt.replace('void wdt_reboot(void)\n{','void wdt_reboot(void)\n{\n    if (wdt_dross_guard_ready())\n        return; /* panic must wait for the original external deadline */')
    result['src/wdt.c']=wdt
    result['src/wdt.h']=result['src/wdt.h'].replace('#define __WDT_H__', '#define __WDT_H__\n#include "types.h"').replace('void wdt_disable(void);','void wdt_disable(void);\nbool wdt_dross_guard_ready(void);\nvoid wdt_dross_phase(u64 phase);')
    text=result['src/payload.c'].replace('#include "payload.h"','#include "payload.h"\n#include "wdt.h"')
    anchor='    const char *target = adt_getprop(adt, 0, "target-type", NULL);'
    if text.count(anchor)!=1:raise ValueError('pinned native payload entry changed')
    text=text.replace(anchor,'''    /* Gate the complete native stream before scanning, copying or preparing it.
     * Empty plain m1n1 still supports its ordinary proxy bootstrap. */
    if (!memcmp(_payload_start, fdt_magic, sizeof(fdt_magic)) && !wdt_dross_guard_ready()) {
        printf("DROSS-RAM: refusing unguarded automatic payload\\n");
        return -1;
    }
'''+anchor)
    anchor='    if (kernel && fdt) {'
    text=text.replace(anchor,anchor+'''
        if (!wdt_dross_guard_ready())
            return -1;
        int fault_len = 0;
        const char *fault = fdt_getprop(fdt, 0, "dross,ram-guard-control", &fault_len);
        if (fault && (fault_len < 2 || fault[fault_len - 1] ||
            (strcmp(fault, "before") && strcmp(fault, "after") && strcmp(fault, "prepare-fail"))))
            return -1;
        if (fault && !strcmp(fault, "before")) {
            wdt_dross_phase(1);
            return -1; /* bounded failed payload, original timer remains armed */
        }
''')
    anchor='        if (kboot_prepare_dt(fdt)) {'
    if text.count(anchor)!=1:raise ValueError('pinned native prepare changed')
    text=text.replace(anchor,'''        int prepared = kboot_prepare_dt(fdt);
        if (fault && !strcmp(fault, "prepare-fail"))
            prepared = -1;
        if (prepared) {
            wdt_dross_phase(3);''')
    anchor='        return kboot_boot(kernel);'
    text=text.replace(anchor,'''        if (!wdt_dross_guard_ready())
            return -1;
        if (fault && !strcmp(fault, "after")) {
            wdt_dross_phase(2);
            return -1;
        }
        wdt_dross_phase(4);
'''+anchor)
    result['src/payload.c']=text
    return result
