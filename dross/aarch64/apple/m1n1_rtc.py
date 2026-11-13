"""Read-only J413 native boot UTC from the real SMC counter and PMIC offset.

Protocol/arithmetic: Asahi Linux rtc-macsmc.c, Copyright The Asahi Linux Contributors
(GPL-2.0-only OR MIT), revision 6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434.
Topology comes from the pinned J413 DTB.
No SMC write-key, PMIC write, host timestamp or saved timestamp is used.
"""
RTC_C = r'''
#include "smc.h"
#include "spmi.h"

static int dross_rtc_seconds(const u8 counter[6], const u8 offset[6], u64 *epoch)
{
    u64 ctr = 0, off = 0;
    for (int i = 0; i < 6; i++) {
        ctr |= (u64)counter[i] << (8 * i);
        off |= (u64)offset[i] << (8 * i);
    }
    /* Linux sign-extends the 48-bit sum before shifting the 32768 Hz value.
     * Dross's boot ABI admits positive UNIX seconds only. Reject negative/zero. */
    u64 sum = (ctr + off) & ((1ULL << 48) - 1);
    if (sum & (1ULL << 47) || !(sum >> 15))
        return -1;
    *epoch = sum >> 15;
    return 0;
}

static int dt_set_dross_rtc(void)
{
    if (fdt_node_check_compatible(dt, 0, "apple,j413") || chip_id != T8112)
        return 0;
    /* Preserve the explicit per-load proxy epoch. Native packages carry none. */
    int existing = fdt_path_offset(dt, "/chosen");
    if (existing >= 0 && fdt_getprop(dt, existing, "dross,boot-epoch", NULL))
        return 0;
    int rtc = fdt_node_offset_by_compatible(dt, -1, "apple,smc-rtc");
    int len;
    const fdt32_t *cell = fdt_getprop(dt, rtc, "nvmem-cells", &len);
    if (!cell || len != 4)
        return -1;
    int offset_node = fdt_node_offset_by_phandle(dt, fdt32_to_cpu(*cell));
    const fdt32_t *reg = fdt_getprop(dt, offset_node, "reg", &len);
    if (!reg || len != 8 || fdt32_to_cpu(reg[0]) != 0xf900 || fdt32_to_cpu(reg[1]) != 6)
        return -1;
    int pmic = fdt_parent_offset(dt, fdt_parent_offset(dt, offset_node));
    reg = fdt_getprop(dt, pmic, "reg", &len);
    if (!reg || len != 8 || fdt32_to_cpu(reg[0]) != 0xe || fdt32_to_cpu(reg[1]) != 0)
        return -1;
    int bus = fdt_parent_offset(dt, pmic);
    reg = fdt_getprop(dt, bus, "reg", &len);
    if (!reg || len != 16 || fdt32_to_cpu(reg[0]) != 2 || fdt32_to_cpu(reg[1]) != 0x3d714000)
        return -1;
    /* Match the live ADT node by its translated base, not a guessed ADT name. */
    int arm = adt_path_offset(adt, "/arm-io"), child = arm, count = 0;
    char path[128], selected[128];
    if (arm < 0)
        return -1;
    ADT_FOREACH_CHILD(adt, child) {
        int trace[8]; u64 base;
        int n = snprintf(path, sizeof(path), "/arm-io/%s", adt_get_name(adt, child));
        if (n < 0 || (size_t)n >= sizeof(path))
            continue;
        if (adt_path_offset_trace(adt, path, trace) < 0 || adt_get_reg(adt, trace, "reg", 0, &base, NULL) < 0)
            continue;
        if (base == 0x23d714000) {
            strcpy(selected, path);
            count++;
        }
    }
    if (count != 1)
        return -1;
    spmi_dev_t *spmi = spmi_init(selected);
    if (!spmi)
        return -1;
    u8 off[6], after[6], counter[6];
    int ret = spmi_ext_read_long(spmi, 0xe, 0xf900, off, 6);
    smc_dev_t *smc = ret ? NULL : smc_init();
    if (!smc) {
        spmi_shutdown(spmi);
        return -1;
    }
    ret = smc_read_dross_rtc(smc, counter);
    if (!ret)
        ret = spmi_ext_read_long(spmi, 0xe, 0xf900, after, 6);
    int stopped = smc_finish_dross_rtc(smc);
    spmi_shutdown(spmi);
    u64 epoch;
    if (ret || stopped || memcmp(off, after, 6) || dross_rtc_seconds(counter, off, &epoch))
        return -1;
    int chosen = fdt_path_offset(dt, "/chosen");
    if (chosen < 0 || fdt_setprop_u64(dt, chosen, "dross,boot-epoch", epoch) ||
        fdt_setprop_string(dt, chosen, "dross,boot-epoch-source", "smc-clkm-pmic-offset"))
        return -1;
    printf("Dross: fresh boot UTC from SMC CLKM and PMIC offset: %lu\n", epoch);
    return 0;
}
'''
SMC_C = r'''
/* Fixed read-only RTC command. No caller-selected keys or write operation. */
int smc_read_dross_rtc(smc_dev_t *smc, u8 counter[6])
{
    u8 id = smc->msgid & 0xf;
    u64 msg = FIELD_PREP(SMC_MSG_TYPE, SMC_READ_KEY) |
              FIELD_PREP(SMC_WRITE_KEY_SIZE, 6) |
              FIELD_PREP(SMC_WRITE_KEY_KEY, 0x434c4b4d); /* CLKM */
    int ret = smc_cmd(smc, msg);
    if (ret || FIELD_GET(SMC_RESULT_SIZE, smc->ret[id]) != 6)
        return -1;
    memcpy(counter, smc->shmem, 6);
    return 0;
}
'''

FINISH_C = r'''
/* Do not hand off a second SMC owner after an uncertain quiesce. */
int smc_finish_dross_rtc(smc_dev_t *smc)
{
    if (!rtkit_quiesce(smc->rtkit))
        return -1;
    rtkit_free(smc->rtkit);
    asc_free(smc->asc);
    free(smc);
    return 0;
}
'''


def patch_sources(originals):
    """Pure deterministic patch; source identity is checked by host-setup's Git pin."""
    output = dict(originals)
    text = output['src/kboot.c']
    marker = 'static int dt_set_chosen(void)'
    if text.count(marker) != 1 or text.count('    if (dt_set_memory())') != 1:
        raise ValueError('pinned kboot RTC anchors changed')
    text = text.replace(marker, RTC_C + '\n' + marker)
    text = text.replace('    if (dt_set_memory())', '    if (dt_set_dross_rtc())\n        bail("Dross: fresh target UTC unavailable\\n");\n\n    if (dt_set_memory())')
    output['src/kboot.c'] = text
    smc = output['src/smc.c']
    old = '    while ((ret = rtkit_recv(smc->rtkit, &msg)) == 0)\n        ;'
    new = '    u64 started = get_ticks();\n    while ((ret = rtkit_recv(smc->rtkit, &msg)) == 0) {\n        if (ticks_to_msecs(get_ticks() - started) >= 1000)\n            return -1;\n    }'
    if smc.count(old) != 1:
        raise ValueError('pinned SMC receive anchor changed')
    smc = smc.replace(old, new)
    smc = smc.replace('    while (smc->outstanding[id])\n        smc_work(smc);',
                      '    while (smc->outstanding[id]) {\n        if (smc_work(smc) < 0)\n            return -1;\n    }')
    output['src/smc.c'] = smc + SMC_C + FINISH_C
    output['src/smc.h'] = output['src/smc.h'].replace('int smc_write_u32(', 'int smc_read_dross_rtc(smc_dev_t *smc, u8 counter[6]);\nint smc_finish_dross_rtc(smc_dev_t *smc);\n\nint smc_write_u32(')
    return output
