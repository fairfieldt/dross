"""Automatic rollback for the installed stage 1: a trial of a new boot.bin that falls back with nobody there.

m1n1 can read the internal SSD but not write it, so the trial state is dross's own marker file on DROSSBOOT
(dross/trial, which boot-update writes when it installs a trial image and removes when that image has booted OK).
What stage 1 needs besides is how the last start ended. iBoot counts watchdog resets and panics in the primary
PMU's scratchpad (info-leg_scrpad + 2), and that count sends the Mac to Recovery Assistant after a few in a row.
Stage 1 reads it once and clears it at once, before it loads anything, so it never builds up, and uses only
"was it nonzero" for this one start.

The spec gains a fifth element, the trial marker: `chainload=UUID;BOOT;ROLLBACK;PREVIOUS;TRIAL`.
  - rollback marker, or BOOT can't be opened: PREVIOUS (as before)
  - trial marker and the last start failed: PREVIOUS
  - trial marker and the last start didn't fail: BOOT, with the hardware watchdog armed at the guard's exact 60 s,
    which the chained stage 2 keeps (wdt_dross_guard_ready) and the kernel's apple-watchdog then owns. A trial that
    never gets that far resets, and the next start loads PREVIOUS.
Stage 1 tells stage 2 which slot it loaded, as /chosen/dross,boot-slot (boot, previous or trial); the kernel
publishes it to init as dross-boot-slot, so boot-update can confirm a trial or put back a failed one.
"""
VERSION = 'dross-chainload-trial-v2'
TRIAL = 'dross/trial'

C_TRIAL = r'''/* DROSS-TRIAL-V1: how the last start ended, and whether this start is a trial (aarch64/apple/m1n1_trial.py). */
static bool dross_last_failed = false;
static bool dross_trial = false;
static bool dross_previous = false;
static char dross_slot_var[48];

bool dross_chainload_last_failed(void)
{
    return dross_last_failed;
}

void dross_chainload_mark_trial(void)
{
    dross_trial = true;
}

void dross_chainload_mark_previous(void)
{
    dross_previous = true;
}

static u32 dross_adt_u32(int node, const char *name, bool *ok)
{
    u32 len = 0;
    const u32 *value = adt_getprop(adt, node, name, &len);
    if (!value || len < 4) {
        *ok = false;
        return 0;
    }
    return value[0];
}

/* The primary PMU's boot-failure count, cleared once read; -1 if it can't be read. */
static int dross_pmu_failures(void)
{
    int arm = adt_path_offset(adt, "/arm-io");
    if (arm < 0)
        return -1;
    int buses = adt_get_child_count(adt, arm);
    int bus = adt_first_child_offset(adt, arm);
    for (int b = 0; b < buses; b++, bus = adt_next_sibling_offset(adt, bus)) {
        const char *name = adt_get_name(adt, bus);
        if (strncmp(name, "nub-spmi", 8) && strncmp(name, "spmi", 4))
            continue;
        int pmus = adt_get_child_count(adt, bus);
        int pmu = adt_first_child_offset(adt, bus);
        for (int p = 0; p < pmus; p++, pmu = adt_next_sibling_offset(adt, pmu)) {
            if (!adt_is_compatible(adt, pmu, "pmu,spmi") && !adt_is_compatible(adt, pmu, "pmu,d2422") &&
                !adt_is_compatible(adt, pmu, "pmu,d2449"))
                continue;
            bool ok = true;
            u32 primary = dross_adt_u32(pmu, "is-primary", &ok);
            u32 address = dross_adt_u32(pmu, "reg", &ok);
            u32 scratch = dross_adt_u32(pmu, "info-leg_scrpad", &ok);
            if (!ok || primary != 1 || address > 0xf)
                continue;
            char path[128];
            int n = snprintf(path, sizeof(path), "/arm-io/%s", name);
            if (n < 0 || (size_t)n >= sizeof(path))
                return -1;
            spmi_dev_t *spmi = spmi_init(path);
            if (!spmi)
                return -1;
            u8 count = 0, zero = 0, after = 0xff;
            int ret = spmi_ext_read_long(spmi, address, scratch + 2, &count, 1);
            if (!ret && count)
                ret = spmi_ext_write_long(spmi, address, scratch + 2, &zero, 1);
            if (!ret)
                ret = spmi_ext_read_long(spmi, address, scratch + 2, &after, 1);
            spmi_shutdown(spmi);
            if (ret || after) {
                printf("chainload: PMU boot failure count %d could not be cleared\n", count);
                return ret ? -1 : count;
            }
            return count;
        }
    }
    return -1;
}

'''

CHAINLOAD_OLD = '''    ret = rust_load_image(spec, &image, &size);
    nvme_shutdown();
    if (ret < 0)
        return ret;

    return chainload_image(image, size, vars, var_cnt);'''
CHAINLOAD_NEW = '''    int failures = dross_pmu_failures();
    dross_last_failed = failures > 0;
    printf("chainload: PMU boot failure count %d%s\\n", failures, failures > 0 ? ", now cleared" : "");

    ret = rust_load_image(spec, &image, &size);
    nvme_shutdown();
    if (ret < 0)
        return ret;

    /* Which slot this is, for stage 2's /chosen and the kernel's dross-boot-slot. */
    snprintf(dross_slot_var, sizeof(dross_slot_var), "chosen.dross,boot-slot=%s",
             dross_trial ? "trial" : dross_previous ? "previous" : "boot");
    char **slot_vars = malloc((var_cnt + 1) * sizeof(char *));
    if (!slot_vars)
        return -1;
    for (size_t i = 0; i < var_cnt; i++)
        slot_vars[i] = vars[i];
    slot_vars[var_cnt] = dross_slot_var;
    ret = chainload_image(image, size, slot_vars, var_cnt + 1);
    if (!ret && dross_trial) {
        /* The guard's exact values, so the chained stage 2 keeps the timer for the kernel's apple-watchdog. */
        wdt_dross_arm_guard();
        printf("chainload: trial boot under a 60 s watchdog\\n");
    }
    return ret;'''

WDT_NEW = '''void wdt_dross_phase(u64 phase) { dross_ram_phase = phase; }

/* DROSS-TRIAL-V1: a trial boot's recovery timer, with exactly the values wdt_dross_guard_ready admits. */
void wdt_dross_arm_guard(void)
{
    if (chip_id != T8112 || wdt_base != 0x23d2b0000)
        return;
    write32(wdt_base + WDT_ALARM, 1440000000);
    write32(wdt_base + WDT_COUNT, 0);
    write32(wdt_base + WDT_CTL, 4);
}'''

RUST_EXTERN = '''extern "C" {
    // DROSS-TRIAL-V1, in chainload.c.
    fn dross_chainload_last_failed() -> bool;
    fn dross_chainload_mark_trial();
    fn dross_chainload_mark_previous();
}

fn load_image(spec: &str) -> Result<Vec<u8>, Error> {'''

RUST_OLD = '''    if let (Some(marker), Some(previous)) = (args.next(), args.next()) {
        if fs.root_dir().open_file(marker).is_ok() {
            println!("Rollback marker {} present: loading {}", marker, previous);
            path = previous;
        } else if fs.root_dir().open_file(path).is_err() {
            println!("{} can't be opened: loading {}", path, previous);
            path = previous;
        }
    }'''
RUST_NEW = '''    if let (Some(marker), Some(previous)) = (args.next(), args.next()) {
        let trial = args.next();
        if fs.root_dir().open_file(marker).is_ok() {
            println!("Rollback marker {} present: loading {}", marker, previous);
            path = previous;
            unsafe { dross_chainload_mark_previous() };
        } else if fs.root_dir().open_file(path).is_err() {
            println!("{} can't be opened: loading {}", path, previous);
            path = previous;
            unsafe { dross_chainload_mark_previous() };
        } else if let Some(trial) = trial.filter(|trial| fs.root_dir().open_file(trial).is_ok()) {
            // DROSS-TRIAL-V1
            if unsafe { dross_chainload_last_failed() } {
                println!("Trial marker {} present and the last start failed: loading {}", trial, previous);
                path = previous;
                unsafe { dross_chainload_mark_previous() };
            } else {
                println!("Trial marker {} present: loading {} as a trial", trial, path);
                unsafe { dross_chainload_mark_trial() };
            }
        }
    }'''


def _once(text, old, new, what):
    if text.count(old) != 1:
        raise ValueError('pinned m1n1 changed: ' + what)
    return text.replace(old, new)


def patch_sources(sources):
    """Apply after m1n1_guard, m1n1_chainload (rollback and image) patches."""
    result = dict(sources)
    c = result['src/chainload.c']
    c = _once(c, '#include "nvme.h"\n', '#include "nvme.h"\n#include "spmi.h"\n#include "wdt.h"\n', 'chainload includes')
    c = _once(c, '#ifdef CHAINLOADING\n\nint chainload_load(', '#ifdef CHAINLOADING\n\n' + C_TRIAL + 'int chainload_load(',
              'chainload_load')
    c = _once(c, CHAINLOAD_OLD, CHAINLOAD_NEW, 'chainload_load body')
    result['src/chainload.c'] = c
    result['src/wdt.c'] = _once(result['src/wdt.c'], 'void wdt_dross_phase(u64 phase) { dross_ram_phase = phase; }',
                                WDT_NEW, 'guard phase (apply m1n1_guard first)')
    result['src/wdt.h'] = _once(result['src/wdt.h'], 'void wdt_dross_phase(u64 phase);\n',
                                'void wdt_dross_phase(u64 phase);\nvoid wdt_dross_arm_guard(void);\n', 'wdt header')
    rust = result['rust/src/chainload.rs']
    rust = _once(rust, 'fn load_image(spec: &str) -> Result<Vec<u8>, Error> {', RUST_EXTERN, 'load_image')
    rust = _once(rust, RUST_OLD, RUST_NEW, 'rollback (apply m1n1_chainload first)')
    result['rust/src/chainload.rs'] = rust
    return result
