"""Rollback for the installed stage 1: `chainload=UUID;CURRENT;MARKER;PREVIOUS`.

m1n1 can read the internal SSD but not write it, so it can't count boot attempts. Instead, a marker file on the
dross-boot partition selects the previous image, and a current image that can't be opened falls back to it. Specs
with only `UUID;PATH` load PATH as before.
"""
VERSION = 'dross-chainload-rollback-v1'
SPEC = '{uuid};dross/boot.bin;dross/rollback;dross/previous.bin'

RUST = r'''    // DROSS-ROLLBACK-V1: a marker file selects the previous image; a current image that can't be opened falls
    // back to it.
    let mut path = path;
    if let (Some(marker), Some(previous)) = (args.next(), args.next()) {
        if fs.root_dir().open_file(marker).is_ok() {
            println!("Rollback marker {} present: loading {}", marker, previous);
            path = previous;
        } else if fs.root_dir().open_file(path).is_err() {
            println!("{} can't be opened: loading {}", path, previous);
            path = previous;
        }
    }
    let mut file = fs.root_dir().open_file(path)?;
'''


def patch_sources(sources):
    result = dict(sources)
    text = result['rust/src/chainload.rs']
    old = '    let mut file = fs.root_dir().open_file(path)?;\n'
    if text.count(old) != 1:
        raise ValueError('pinned m1n1 chainload changed')
    result['rust/src/chainload.rs'] = text.replace(old, RUST)
    return result


# The stub copies the new image to this m1n1's base, over whatever followed it. In an iBoot boot and in a RAM
# chainload that includes the ADT and boot blobs other than SEPFW, so a large stage 2 (the 408 MB desktop) starts
# with a destroyed ADT and hangs before its console or USB. Carry every boot blob the proxy client's chainload moves,
# and the ADT, inside the new image (as ram_payload_client.py does for RAM boots), and point the boot arguments at
# the copies.
ADT_VERSION = 'dross-chainload-adt-v1'

C_IMAGE = r'''/* DROSS-CHAINLOAD-ADT-V1: the stub copies the new image to this m1n1's base, over the ADT and boot blobs that
 * follow it. Carry them in the new image, as proxyclient's chainload tool does for the blobs, and point the boot
 * arguments at the ADT copy. */
static const char *const dross_boot_blobs[] = {
    "SEPFW", "SEPPatches", "uStuff", "preoslog", "RTBuddySeg", "RAMDisk",
    "SPTMDebug", "ExclaveOSIntegrityCatalog", "ExclaveOSTrustCache", "TrustCache",
};
#define DROSS_BLOBS     (sizeof(dross_boot_blobs) / sizeof(dross_boot_blobs[0]))
#define DROSS_ADT_SLACK 0x10000

int chainload_image(void *image, size_t size, char **vars, size_t var_cnt)
{
    u64 new_base = (u64)_base;
    size_t image_size = size;

    printf("chainload: Preparing image...\n");

    // m1n1 variables
    for (size_t i = 0; i < var_cnt; i++)
        image_size += strlen(vars[i]) + 1;

    // pad to end payload
    image_size += 4;
    image_size = ALIGN_UP(image_size, SZ_16K);

    int anode = adt_path_offset(adt, "/chosen/memory-map");
    if (anode < 0) {
        printf("chainload: /chosen/memory-map not found\n");
        return -1;
    }

    // Boot blobs
    u64 blob[DROSS_BLOBS][2];
    size_t blob_off[DROSS_BLOBS];
    bool have[DROSS_BLOBS];
    for (size_t i = 0; i < DROSS_BLOBS; i++) {
        have[i] = ADT_GETPROP_ARRAY(adt, anode, dross_boot_blobs[i], blob[i]) == sizeof(blob[i]) &&
                  blob[i][1];
        blob_off[i] = 0;
        if (!have[i])
            continue;
        blob_off[i] = image_size;
        image_size = ALIGN_UP(image_size + blob[i][1], SZ_16K);
    }
    if (!have[0]) {
        printf("chainload: Failed to find SEPFW\n");
        return -1;
    }

    // Bootargs
    size_t bootargs_off = image_size;
    const size_t bootargs_size = SZ_16K;
    image_size += bootargs_size;

    // ADT, with room for later property changes
    size_t adt_size = cur_boot_args.devtree_size;
    size_t adt_off = image_size;
    image_size = ALIGN_UP(image_size + adt_size + DROSS_ADT_SLACK, SZ_16K);

    printf("chainload: Total image size: 0x%lx\n", image_size);

    size_t stub_size = _chainload_stub_end - _chainload_stub_start;

    void *new_image = malloc(image_size + stub_size);
    if (!new_image) {
        printf("chainload: out of memory\n");
        return -1;
    }

    // Copy m1n1
    memcpy(new_image, image, size);

    // Add vars
    u8 *p = new_image + size;
    for (size_t i = 0; i < var_cnt; i++) {
        size_t len = strlen(vars[i]);

        memcpy(p, vars[i], len);
        p[len] = '\n';
        p += len + 1;
    }

    // Add end padding
    memset(p, 0, 4);

    // Copy the blobs and adjust their ADT addresses
    for (size_t i = 0; i < DROSS_BLOBS; i++) {
        if (!have[i])
            continue;
        memcpy(new_image + blob_off[i], (void *)blob[i][0], blob[i][1]);
        u64 moved[2] = {new_base + blob_off[i], blob[i][1]};
        if (adt_setprop(adt, anode, dross_boot_blobs[i], moved, sizeof(moved)) < 0) {
            printf("chainload: Failed to set %s prop\n", dross_boot_blobs[i]);
            free(new_image);
            return -1;
        }
    }
    u64 bootargs_map[2];
    if (ADT_GETPROP_ARRAY(adt, anode, "BootArgs", bootargs_map) == sizeof(bootargs_map)) {
        bootargs_map[0] = new_base + bootargs_off;
        bootargs_map[1] = bootargs_size;
        if (adt_setprop(adt, anode, "BootArgs", bootargs_map, sizeof(bootargs_map)) < 0) {
            printf("chainload: Failed to set BootArgs prop\n");
            free(new_image);
            return -1;
        }
    }

    // Copy the ADT after its last change
    memcpy(new_image + adt_off, adt, adt_size);

    // Copy bootargs
    struct boot_args *new_boot_args = new_image + bootargs_off;
    *new_boot_args = cur_boot_args;
    new_boot_args->top_of_kernel_data = new_base + image_size;
    new_boot_args->devtree =
        (void *)(new_base + adt_off - cur_boot_args.phys_base + cur_boot_args.virt_base);
    new_boot_args->devtree_size = adt_size;
    printf("chainload: ADT at 0x%lx (0x%lx bytes)\n", new_base + adt_off, adt_size);

    // Copy chainload stub
    void *stub = new_image + image_size;
    memcpy(stub, _chainload_stub_start, stub_size);
    dc_cvau_range(stub, stub_size);
    ic_ivau_range(stub, stub_size);

    // Set up next stage
    next_stage.entry = stub;
    next_stage.args[0] = new_base + bootargs_off;
    next_stage.args[1] = (u64)new_image;
    next_stage.args[2] = new_base;
    next_stage.args[3] = image_size;
    next_stage.args[4] = new_base + 0x800; // m1n1 entrypoint
    next_stage.restore_logo = false;

    return 0;
}
'''


def patch_image_sources(sources):
    """Replace chainload_image in src/chainload.c."""
    result = dict(sources)
    text = result['src/chainload.c']
    start = text.find('int chainload_image(void *image, size_t size, char **vars, size_t var_cnt)\n{\n')
    end = text.find('\n}\n', start)
    if start < 0 or end < 0 or text.count('int chainload_image(') != 1 or 'sepfw_off' not in text[start:end]:
        raise ValueError('pinned m1n1 chainload_image changed')
    result['src/chainload.c'] = text[:start] + C_IMAGE.rstrip('\n') + text[end + 2:]
    return result
