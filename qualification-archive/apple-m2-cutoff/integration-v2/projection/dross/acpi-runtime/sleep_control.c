// Private full-hardware preparation only. The final cache flush/SLP_EN write
// remains with the privileged CPU/device coordinator, never this service.
#include <uacpi/uacpi.h>
#include <uacpi/acpi.h>
#include <uacpi/io.h>
#include <uacpi/registers.h>
#include <uacpi/namespace.h>
#include <uacpi/utilities.h>
#include <uacpi/internal/context.h>
#include <uacpi/internal/io.h>
#include <uacpi/internal/event.h>
#include <uacpi/internal/log.h>

extern uacpi_status dross_acpi_sleep_types(uacpi_u8, uacpi_u8*, uacpi_u8*);
extern uacpi_status dross_acpi_operation_status(void);

struct dross_sleep_values {uacpi_u64 a, b;};
uacpi_u16 dross_acpi_rtc_alarm_fields(void)
{
    return g_uacpi_rt_ctx.fadt.day_alrm | (g_uacpi_rt_ctx.fadt.mon_alrm << 8);
}
static struct {
    uacpi_bool active, prepared, armed, pts_started, wak_done, sst_waking;
    uacpi_bool mapped[4], present[2], s0_valid;
    uacpi_mapped_gas gas[4]; // control a/b, enable a/b
    uacpi_u64 control[2], enable[2], vector64;
    uacpi_u32 vector32, ospm, target_vector;
    uacpi_u8 type[2], s0[2];
} sc;

static uacpi_status sc_read(unsigned index, uacpi_u64 *value)
{
    *value = 0;
    return sc.mapped[index] ? uacpi_gas_read_mapped(&sc.gas[index], value) : UACPI_STATUS_OK;
}
static uacpi_status sc_write(unsigned index, uacpi_u64 value)
{
    return sc.mapped[index] ? uacpi_gas_write_mapped(&sc.gas[index], value) : UACPI_STATUS_OK;
}
static void sc_unmap(void)
{
    unsigned i;
    for (i=0; i<4; ++i) {
        if (sc.mapped[i]) uacpi_unmap_gas_nofree(&sc.gas[i]);
        sc.mapped[i] = UACPI_FALSE;
    }
}
static uacpi_status sc_eval(uacpi_namespace_node *parent, const char *path, uacpi_u8 value)
{
    uacpi_namespace_node *node;
    uacpi_bool method;
    uacpi_object *arg;
    uacpi_object_array args;
    uacpi_status ret;
    ret = dross_acpi_operation_status();
    if (ret != UACPI_STATUS_OK) return ret;
    // Only an absent optional method is ignored. NOT_FOUND returned *inside*
    // an existing method is an AML failure and must reach the coordinator.
    ret = uacpi_namespace_node_find(parent, path, &node);
    if (ret == UACPI_STATUS_NOT_FOUND) return UACPI_STATUS_OK;
    if (ret != UACPI_STATUS_OK) return ret;
    ret = uacpi_namespace_node_is(node, UACPI_OBJECT_METHOD, &method);
    if (ret != UACPI_STATUS_OK) return ret;
    if (!method) return UACPI_STATUS_TYPE_MISMATCH;
    arg = uacpi_create_object(UACPI_OBJECT_INTEGER);
    if (!arg) return UACPI_STATUS_OUT_OF_MEMORY;
    ret = uacpi_object_assign_integer(arg, value);
    if (ret != UACPI_STATUS_OK) {uacpi_object_unref(arg);return ret;}
    args.objects = &arg; args.count = 1;
    ret = uacpi_eval(node, UACPI_NULL, &args, UACPI_NULL);
    uacpi_object_unref(arg);
    return ret == UACPI_STATUS_OK ? dross_acpi_operation_status() : ret;
}
static uacpi_status sc_sst(uacpi_u8 value)
{
    return sc_eval(uacpi_namespace_get_predefined(UACPI_PREDEFINED_NAMESPACE_SI), "_SST", value);
}
static uacpi_u64 sc_control_value(unsigned index, uacpi_u8 type)
{
    return (sc.control[index] & ~(uacpi_u64)(ACPI_PM1_CNT_SLP_TYP_MASK |
        ACPI_PM1_CNT_SLP_EN_MASK | ACPI_PM1_CNT_GBL_RLS_MASK)) |
        ((uacpi_u64)type << ACPI_PM1_CNT_SLP_TYP_IDX);
}
static uacpi_status sc_write_types(uacpi_u64 a, uacpi_u64 b)
{
    if ((a|b) & ACPI_PM1_CNT_SLP_EN_MASK) return UACPI_STATUS_DENIED;
    return uacpi_write_registers(UACPI_REGISTER_PM1_CNT, a, b);
}
static uacpi_status sc_verify_gpes(uacpi_bool wake)
{
    // This service installs only the Deck's two possible FADT GPE blocks.
    // Compare actual hardware enables with uACPI's retained software masks;
    // a successful write callback alone cannot prove the controller accepted it.
    struct acpi_fadt *fadt = &g_uacpi_rt_ctx.fadt;
    unsigned block, index, count, base;
    uacpi_event_info info;
    uacpi_bool expected, actual;
    uacpi_status ret;
    for (block=0;block<2;++block) {
        if (!(block?fadt->x_gpe1_blk.address:fadt->x_gpe0_blk.address)) continue;
        count=(block?fadt->gpe1_blk_len:fadt->gpe0_blk_len)/2*8;
        base=block?fadt->gpe1_base:0;
        for (index=base;index<base+count;++index) {
            ret=uacpi_gpe_info(UACPI_NULL,index,&info);
            if(ret!=UACPI_STATUS_OK)return ret;
            expected=wake ? !!(info&UACPI_EVENT_INFO_ENABLED_FOR_WAKE) :
                !!(info&UACPI_EVENT_INFO_ENABLED) && !(info&UACPI_EVENT_INFO_MASKED);
            actual=!!(info&UACPI_EVENT_INFO_HW_ENABLED);
            if(expected!=actual)return UACPI_STATUS_DENIED;
        }
    }
    return UACPI_STATUS_OK;
}
static uacpi_status sc_verify_vector(void)
{
    volatile struct acpi_facs *facs = g_uacpi_rt_ctx.facs;
    if(facs->firmware_waking_vector!=sc.target_vector || facs->x_firmware_waking_vector ||
       (facs->version>=1 && facs->ospm_flags!=(sc.ospm&~1u)))return UACPI_STATUS_DENIED;
    return UACPI_STATUS_OK;
}

uacpi_status dross_acpi_s3_prepare(uacpi_u32 vector)
{
    volatile struct acpi_facs *facs = g_uacpi_rt_ctx.facs;
    struct acpi_fadt *fadt = &g_uacpi_rt_ctx.fadt;
    const struct acpi_gas *gas[4] = {&fadt->x_pm1a_cnt_blk, &fadt->x_pm1b_cnt_blk,
        &g_uacpi_rt_ctx.pm1a_enable_blk, &g_uacpi_rt_ctx.pm1b_enable_blk};
    uacpi_status ret;
    unsigned i;
    UACPI_ENSURE_INIT_LEVEL_AT_LEAST(UACPI_INIT_LEVEL_NAMESPACE_INITIALIZED);
    if (sc.active) return UACPI_STATUS_ALREADY_EXISTS;
    if (uacpi_is_hardware_reduced()) return UACPI_STATUS_UNIMPLEMENTED;
    if (!facs || facs->length < 64 || !vector || vector >= 0x100000 || (vector & 4095))
        return UACPI_STATUS_INVALID_ARGUMENT;
    if (!gas[0]->address || !gas[2]->address) return UACPI_STATUS_NOT_FOUND;
    sc_unmap();
    for (i=0; i<4; ++i) {
        if (!gas[i]->address) continue;
        ret = uacpi_map_gas_noalloc(gas[i], &sc.gas[i]);
        if (ret != UACPI_STATUS_OK) {sc_unmap();return ret;}
        sc.mapped[i] = UACPI_TRUE;
    }
    for (i=0; i<2; ++i) {
        sc.present[i] = !!gas[i]->address;
        ret = sc_read(i, &sc.control[i]); if (ret != UACPI_STATUS_OK) goto no_snapshot;
        ret = sc_read(i+2, &sc.enable[i]); if (ret != UACPI_STATUS_OK) goto no_snapshot;
    }
    ret = dross_acpi_sleep_types(3, &sc.type[0], &sc.type[1]);
    if (ret != UACPI_STATUS_OK) goto no_snapshot;
    ret = dross_acpi_sleep_types(0, &sc.s0[0], &sc.s0[1]);
    sc.s0_valid = ret == UACPI_STATUS_OK;
    if (ret != UACPI_STATUS_OK && ret != UACPI_STATUS_NOT_FOUND) goto no_snapshot;
    sc.vector32 = facs->firmware_waking_vector;
    sc.vector64 = facs->x_firmware_waking_vector;
    sc.ospm = facs->ospm_flags;
    sc.target_vector = vector;
    sc.active = UACPI_TRUE; sc.prepared = sc.armed = sc.pts_started = sc.wak_done = sc.sst_waking = UACPI_FALSE;
    facs->firmware_waking_vector = vector;
    facs->x_firmware_waking_vector = 0;
    if (facs->version >= 1) facs->ospm_flags &= ~1u; // 32-bit real-mode wake
    if (facs->firmware_waking_vector != vector || facs->x_firmware_waking_vector ||
        (facs->version >= 1 && (facs->ospm_flags & 1))) return UACPI_STATUS_DENIED;
    sc.pts_started = UACPI_TRUE;
    ret = sc_eval(uacpi_namespace_root(), "_PTS", 3);
    if (ret != UACPI_STATUS_OK) return ret;
    ret = sc_sst(3);
    if (ret != UACPI_STATUS_OK) return ret;
    ret = sc_verify_vector();
    if (ret != UACPI_STATUS_OK) return ret;
    sc.prepared = UACPI_TRUE;
    return UACPI_STATUS_OK;
no_snapshot:
    sc_unmap();
    return ret;
}

uacpi_status dross_acpi_s3_arm(struct dross_sleep_values *out)
{
    uacpi_status ret;
    uacpi_u64 a, b, actual;
    unsigned i;
    if (!sc.active || !sc.prepared || sc.armed) return UACPI_STATUS_INVALID_ARGUMENT;
    ret = sc_verify_vector(); if (ret != UACPI_STATUS_OK) return ret;
    ret = uacpi_write_register_field(UACPI_REGISTER_FIELD_WAK_STS, ACPI_PM1_STS_CLEAR);
    if (ret != UACPI_STATUS_OK) return ret;
    ret = uacpi_disable_all_gpes(); if (ret != UACPI_STATUS_OK) return ret;
    ret = uacpi_clear_all_events(); if (ret != UACPI_STATUS_OK) return ret;
    ret = uacpi_enable_all_wake_gpes(); if (ret != UACPI_STATUS_OK) return ret;
    ret = sc_verify_gpes(UACPI_TRUE); if (ret != UACPI_STATUS_OK) return ret;
    a = sc_control_value(0, sc.type[0]);
    b = sc.present[1] ? sc_control_value(1, sc.type[1]) : 0;
    ret = sc_write_types(a,b); if (ret != UACPI_STATUS_OK) return ret;
    for (i=0; i<2; ++i) {
        if (!sc.present[i]) continue;
        ret = sc_read(i,&actual); if (ret != UACPI_STATUS_OK) return ret;
        if ((actual & (ACPI_PM1_CNT_SLP_TYP_MASK|ACPI_PM1_CNT_SLP_EN_MASK)) !=
            ((uacpi_u64)sc.type[i] << ACPI_PM1_CNT_SLP_TYP_IDX)) return UACPI_STATUS_DENIED;
        if (i) b = actual & ~(uacpi_u64)ACPI_PM1_CNT_GBL_RLS_MASK;
        else a = actual & ~(uacpi_u64)ACPI_PM1_CNT_GBL_RLS_MASK;
    }
    out->a = a | ACPI_PM1_CNT_SLP_EN_MASK;
    out->b = sc.present[1] ? b | ACPI_PM1_CNT_SLP_EN_MASK : 0;
    sc.armed = UACPI_TRUE;
    return UACPI_STATUS_OK;
}

uacpi_status dross_acpi_s3_rtc_enable(void)
{
    uacpi_u64 values[2], actual;
    uacpi_status ret;
    unsigned i;
    if (!sc.active || !sc.armed) return UACPI_STATUS_INVALID_ARGUMENT;
    // Mappings were established before _PTS, so this final fixed-register
    // enable/readback performs no AML or mapping after the RTC is armed.
    for (i=0;i<2;++i) {
        ret = sc_read(i+2,&values[i]); if (ret != UACPI_STATUS_OK) return ret;
        if (sc.mapped[i+2]) values[i] |= ACPI_PM1_EN_RTC_EN_MASK;
        ret = sc_write(i+2,values[i]); if (ret != UACPI_STATUS_OK) return ret;
        ret = sc_read(i+2,&actual); if (ret != UACPI_STATUS_OK) return ret;
        if (actual != values[i]) return UACPI_STATUS_DENIED;
    }
    return UACPI_STATUS_OK;
}

uacpi_status dross_acpi_s3_restore_enable(void)
{
    unsigned i;
    uacpi_status first = UACPI_STATUS_OK, ret;
    uacpi_u64 actual;
    if (!sc.active) return UACPI_STATUS_OK;
    for (i=0;i<2;++i) {
        ret = sc_write(i+2,sc.enable[i]); if (!first && ret) first=ret;
        ret = sc_read(i+2,&actual); if (!first && ret) first=ret;
        if (!first && actual != sc.enable[i]) first=UACPI_STATUS_DENIED;
    }
    return first;
}

uacpi_status dross_acpi_s3_finish(void)
{
    volatile struct acpi_facs *facs = g_uacpi_rt_ctx.facs;
    uacpi_status first = UACPI_STATUS_OK, ret;
    uacpi_u64 a,b,actual;
    unsigned i;
    if (!sc.active) return UACPI_STATUS_OK;
#define SC_STEP(expression) do {ret=(expression);if(!first && ret)first=ret;} while(0)
    a = sc_control_value(0,sc.s0_valid?sc.s0[0]:((sc.control[0]&ACPI_PM1_CNT_SLP_TYP_MASK)>>ACPI_PM1_CNT_SLP_TYP_IDX));
    b = sc.present[1] ? sc_control_value(1,sc.s0_valid?sc.s0[1]:((sc.control[1]&ACPI_PM1_CNT_SLP_TYP_MASK)>>ACPI_PM1_CNT_SLP_TYP_IDX)) : 0;
    SC_STEP(sc_write_types(a,b));
    if (sc.pts_started && !sc.sst_waking) {
        ret=sc_sst(2);if(!first && ret)first=ret;if(!ret)sc.sst_waking=UACPI_TRUE;
    }
    SC_STEP(uacpi_disable_all_gpes());
    SC_STEP(uacpi_enable_all_runtime_gpes());
    if (sc.pts_started && !sc.wak_done) {
        ret=sc_eval(uacpi_namespace_root(),"_WAK",3);if(!first && ret)first=ret;if(!ret)sc.wak_done=UACPI_TRUE;
    }
    SC_STEP(uacpi_write_register_field(UACPI_REGISTER_FIELD_WAK_STS,ACPI_PM1_STS_CLEAR));
    SC_STEP(uacpi_write_register_field(UACPI_REGISTER_FIELD_RTC_STS,ACPI_PM1_STS_CLEAR));
    SC_STEP(dross_acpi_s3_restore_enable());
    facs->firmware_waking_vector=sc.vector32;facs->x_firmware_waking_vector=sc.vector64;
    if(facs->version>=1)facs->ospm_flags=sc.ospm;
    if(!first && sc.pts_started)SC_STEP(sc_sst(1));
    SC_STEP(sc_verify_gpes(UACPI_FALSE));
    for(i=0;i<2;++i) {
        SC_STEP(sc_read(i+2,&actual));if(!first && actual!=sc.enable[i])first=UACPI_STATUS_DENIED;
        if(sc.present[i]) {
            SC_STEP(sc_read(i,&actual));
            if(!first && (actual & (ACPI_PM1_CNT_SLP_TYP_MASK|ACPI_PM1_CNT_SLP_EN_MASK)) !=
                ((i?b:a) & (ACPI_PM1_CNT_SLP_TYP_MASK|ACPI_PM1_CNT_SLP_EN_MASK)))first=UACPI_STATUS_DENIED;
        }
    }
    if(facs->firmware_waking_vector!=sc.vector32 || facs->x_firmware_waking_vector!=sc.vector64 ||
       (facs->version>=1 && facs->ospm_flags!=sc.ospm))if(!first)first=UACPI_STATUS_DENIED;
    if(!first) {sc.active=sc.prepared=sc.armed=UACPI_FALSE;sc_unmap();}
#undef SC_STEP
    return first;
}
