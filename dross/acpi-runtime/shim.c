// Keep uACPI's unions and object representation on the C side of the boundary.
#include <uacpi/uacpi.h>
#include <uacpi/opregion.h>
#include <uacpi/event.h>
#include <uacpi/namespace.h>
#include <uacpi/kernel_api.h>
#include <uacpi/notify.h>
#include <uacpi/utilities.h>
#include <uacpi/tables.h>
#include <uacpi/acpi.h>
#include <uacpi/registers.h>
#include <uacpi/internal/io.h>
#include <uacpi/internal/types.h>
#include <uacpi/internal/event.h>

extern uacpi_status dross_acpi_ec_access(uacpi_u64, uacpi_u8, uacpi_bool, uacpi_u64*);
extern uacpi_status dross_acpi_ec_query(uacpi_u8*);
extern void dross_acpi_power_button(void);
static uacpi_bool power_button_installed;
static uacpi_bool power_notify_installed;
struct power_device {uacpi_namespace_node *node;struct power_device *next;};
static struct power_device *power_devices;
static uacpi_status power_discovery_status;

static void free_power_devices(void)
{
    while (power_devices) {
        struct power_device *next = power_devices->next;
        uacpi_kernel_free(power_devices);
        power_devices = next;
    }
}
static uacpi_iteration_decision find_power_device(void *user, uacpi_namespace_node *node, uacpi_u32 depth)
{
    struct power_device *entry;
    (void)user; (void)depth;
    for (entry = power_devices; entry; entry = entry->next)
        if (entry->node == node)
            return UACPI_ITERATION_DECISION_CONTINUE;
    entry = uacpi_kernel_alloc(sizeof(*entry));
    if (!entry) {
        power_discovery_status = UACPI_STATUS_OUT_OF_MEMORY;
        return UACPI_ITERATION_DECISION_BREAK;
    }
    entry->node = node;
    entry->next = power_devices;
    power_devices = entry;
    return UACPI_ITERATION_DECISION_CONTINUE;
}
static uacpi_status power_notify(uacpi_handle context, uacpi_namespace_node *node, uacpi_u64 value)
{
    struct power_device *entry;
    (void)context;
    // 0x02 is Device Wake, including the Deck's _WAK notification. Only the
    // control-method button's 0x80 means a physical button activation.
    if (value != 0x80)
        return UACPI_STATUS_OK;
    for (entry = power_devices; entry; entry = entry->next) {
        if (entry->node == node) {
            dross_acpi_power_button();
            break;
        }
    }
    return UACPI_STATUS_OK;
}

static uacpi_interrupt_ret power_button(uacpi_handle context)
{
    (void)context;
    dross_acpi_power_button();
    return UACPI_INTERRUPT_HANDLED;
}
uacpi_status dross_acpi_install_power_button(void)
{
    struct acpi_fadt *fadt;
    uacpi_status ret;
    if (power_button_installed || power_notify_installed)
        return UACPI_STATUS_ALREADY_EXISTS;
    power_discovery_status = UACPI_STATUS_OK;
    ret = uacpi_find_devices("PNP0C0C", find_power_device, UACPI_NULL);
    if (ret != UACPI_STATUS_OK || power_discovery_status != UACPI_STATUS_OK) {
        if (ret == UACPI_STATUS_OK) ret = power_discovery_status;
        goto fail;
    }
    if (power_devices) {
        ret = uacpi_install_notify_handler(uacpi_namespace_root(), power_notify, UACPI_NULL);
        if (ret != UACPI_STATUS_OK) goto fail;
        power_notify_installed = UACPI_TRUE;
    }
    ret = uacpi_table_fadt(&fadt);
    if (ret != UACPI_STATUS_OK) goto fail;
    if (!(fadt->flags & ACPI_PWR_BUTTON)) {
        ret = uacpi_install_fixed_event_handler(UACPI_FIXED_EVENT_POWER_BUTTON, power_button, UACPI_NULL);
        if (ret != UACPI_STATUS_OK) goto fail;
        power_button_installed = UACPI_TRUE;
    }
    if (!power_button_installed && !power_notify_installed) {
        ret = UACPI_STATUS_NO_HANDLER;
        goto fail;
    }
    if (power_notify_installed)
        uacpi_kernel_log(UACPI_LOG_INFO, "PNP0C0C power-button Notify handler installed");
    return UACPI_STATUS_OK;
fail:
    if (power_notify_installed) {
        uacpi_uninstall_notify_handler(uacpi_namespace_root(), power_notify);
        power_notify_installed = UACPI_FALSE;
    }
    free_power_devices();
    return ret;
}

static uacpi_status ec_region(uacpi_region_op op, uacpi_handle data)
{
    switch (op) {
    case UACPI_REGION_OP_ATTACH:
        ((uacpi_region_attach_data*)data)->out_region_context = UACPI_NULL;
        return UACPI_STATUS_OK;
    case UACPI_REGION_OP_DETACH:
        return UACPI_STATUS_OK;
    case UACPI_REGION_OP_READ:
    case UACPI_REGION_OP_WRITE: {
        uacpi_region_rw_data *rw = data;
        return dross_acpi_ec_access(rw->address, rw->byte_width,
                                   op == UACPI_REGION_OP_WRITE, &rw->value);
    }
    default:
        return UACPI_STATUS_UNIMPLEMENTED;
    }
}

static struct {
    uacpi_namespace_node *node;
    uacpi_handle work;
    uacpi_u16 gpe;
    uacpi_bool region_installed;
    uacpi_bool gpe_installed;
    uacpi_bool enabled;
} ec;

static void ec_work(uacpi_handle unused)
{
    static const char hex[] = "0123456789ABCDEF";
    unsigned i;
    (void)unused;
    // Bound each SCI delivery. A still-asserted level event will be delivered
    // again after finish_handling_gpe, without indefinitely chaining work.
    for (i = 0; i < 8; ++i) {
        uacpi_u8 query = 0;
        char method[] = "_Q00";
        uacpi_status ret = dross_acpi_ec_query(&query);
        if (ret != UACPI_STATUS_OK || query == 0)
            break;
        method[2] = hex[query >> 4];
        method[3] = hex[query & 15];
        ret = uacpi_execute_simple(ec.node, method);
        if (ret != UACPI_STATUS_OK && ret != UACPI_STATUS_NOT_FOUND)
            uacpi_kernel_log(UACPI_LOG_WARN, "EC query AML execution failed");
    }
    uacpi_finish_handling_gpe(UACPI_NULL, ec.gpe);
}

static uacpi_interrupt_ret ec_gpe(uacpi_handle context, uacpi_namespace_node *device, uacpi_u16 index)
{
    (void)context; (void)device; (void)index;
    uacpi_kernel_schedule_work(UACPI_WORK_GPE_EXECUTION, ec.work, ec_work, UACPI_NULL);
    return UACPI_INTERRUPT_HANDLED;
}

void dross_acpi_remove_ec(void)
{
    if (ec.enabled)
        uacpi_disable_gpe(UACPI_NULL, ec.gpe);
    if (ec.gpe_installed)
        uacpi_uninstall_gpe_handler(UACPI_NULL, ec.gpe, ec_gpe);
    if (ec.region_installed)
        uacpi_uninstall_address_space_handler(ec.node, UACPI_ADDRESS_SPACE_EMBEDDED_CONTROLLER, ec_region);
    if (ec.work)
        uacpi_kernel_free_work_item(ec.work);
    ec.node = UACPI_NULL;
    ec.work = UACPI_NULL;
    ec.enabled = ec.gpe_installed = ec.region_installed = UACPI_FALSE;
}
// Devices a host watches: each Notify on one reaches the host with its token,
// from deferred work like every other Notify.
extern void dross_acpi_device_notify(uacpi_u32 token, uacpi_u64 value);
struct watch {uacpi_namespace_node *node; struct watch *next;};
static struct watch *watches;

static uacpi_status device_notify(uacpi_handle context, uacpi_namespace_node *node, uacpi_u64 value)
{
    (void)node;
    dross_acpi_device_notify((uacpi_u32)(uacpi_uintptr)context, value);
    return UACPI_STATUS_OK;
}
uacpi_status dross_acpi_watch(const char *path, uacpi_u32 token)
{
    struct watch *entry;
    uacpi_namespace_node *node;
    uacpi_status ret = uacpi_namespace_node_find(UACPI_NULL, path, &node);
    if (ret != UACPI_STATUS_OK)
        return ret;
    entry = uacpi_kernel_alloc(sizeof(*entry));
    if (!entry)
        return UACPI_STATUS_OUT_OF_MEMORY;
    ret = uacpi_install_notify_handler(node, device_notify, (uacpi_handle)(uacpi_uintptr)token);
    if (ret != UACPI_STATUS_OK) {
        uacpi_kernel_free(entry);
        return ret;
    }
    entry->node = node;
    entry->next = watches;
    watches = entry;
    return UACPI_STATUS_OK;
}
static void remove_watches(void)
{
    while (watches) {
        struct watch *next = watches->next;
        uacpi_uninstall_notify_handler(watches->node, device_notify);
        uacpi_kernel_free(watches);
        watches = next;
    }
}

// Present devices with this _HID or _CID, by absolute path.
extern void dross_acpi_found_device(void *user, const char *path);
struct found {void *user; uacpi_status status;};
static uacpi_iteration_decision found_device(void *user, uacpi_namespace_node *node, uacpi_u32 depth)
{
    struct found *found = user;
    const char *path = uacpi_namespace_node_generate_absolute_path(node);
    (void)depth;
    if (!path) {
        found->status = UACPI_STATUS_OUT_OF_MEMORY;
        return UACPI_ITERATION_DECISION_BREAK;
    }
    dross_acpi_found_device(found->user, path);
    uacpi_free_absolute_path(path);
    return UACPI_ITERATION_DECISION_CONTINUE;
}
uacpi_status dross_acpi_find_devices(const char *hid, void *user)
{
    struct found found = {user, UACPI_STATUS_OK};
    uacpi_status ret = uacpi_find_devices(hid, found_device, &found);
    return ret != UACPI_STATUS_OK ? ret : found.status;
}

// The absolute path of the object a path names, through the same callback.
uacpi_status dross_acpi_absolute_path(const char *path, void *user)
{
    uacpi_namespace_node *node;
    const char *absolute;
    uacpi_status ret = uacpi_namespace_node_find(UACPI_NULL, path, &node);
    if (ret != UACPI_STATUS_OK)
        return ret;
    absolute = uacpi_namespace_node_generate_absolute_path(node);
    if (!absolute)
        return UACPI_STATUS_OUT_OF_MEMORY;
    dross_acpi_found_device(user, absolute);
    uacpi_free_absolute_path(absolute);
    return UACPI_STATUS_OK;
}

// A PCI root bridge's _PRT, an entry at a time: the address (device in bits
// 31-16), the pin (0 is INTA), the link device by absolute path (NULL for a
// fixed interrupt) and the index (the interrupt itself when there is no link).
// uACPI resolves each link's name from the bridge's scope, as AML would.
extern void dross_acpi_route(void *user, uacpi_u32 address, uacpi_u8 pin, const char *source, uacpi_u32 index);
uacpi_status dross_acpi_pci_routing(const char *bridge, void *user)
{
    uacpi_namespace_node *node;
    uacpi_pci_routing_table *table;
    uacpi_status ret = uacpi_namespace_node_find(UACPI_NULL, bridge, &node);
    uacpi_size i;
    if (ret != UACPI_STATUS_OK)
        return ret;
    ret = uacpi_get_pci_routing_table(node, &table);
    if (ret != UACPI_STATUS_OK)
        return ret;
    for (i = 0; i < table->num_entries; ++i) {
        uacpi_pci_routing_table_entry *entry = &table->entries[i];
        const char *path = UACPI_NULL;
        if (entry->source) {
            path = uacpi_namespace_node_generate_absolute_path(entry->source);
            if (!path) {
                ret = UACPI_STATUS_OUT_OF_MEMORY;
                break;
            }
        }
        dross_acpi_route(user, entry->address, entry->pin, path, entry->index);
        if (path)
            uacpi_free_absolute_path(path);
    }
    uacpi_free_pci_routing_table(table);
    return ret;
}

// The FADT's SCI_INT: on a machine with the two 8259s, the line the SCI is on.
uacpi_status dross_acpi_sci_interrupt(uacpi_u16 *out)
{
    struct acpi_fadt *fadt;
    uacpi_status ret = uacpi_table_fadt(&fadt);
    if (ret == UACPI_STATUS_OK)
        *out = fadt->sci_int;
    return ret;
}

// Before a service stops: no GPE or fixed event may keep the SCI asserted
// once its handlers are gone, and nothing already latched may raise it again.
uacpi_status dross_acpi_quiesce(void)
{
    uacpi_status ret = uacpi_disable_all_gpes();
    uacpi_status clear;
    if (power_button_installed) {
        uacpi_uninstall_fixed_event_handler(UACPI_FIXED_EVENT_POWER_BUTTON);
        power_button_installed = UACPI_FALSE;
    }
    clear = uacpi_clear_all_events();
    return ret != UACPI_STATUS_OK ? ret : clear;
}

void dross_acpi_remove_handlers(void)
{
    remove_watches();
    if (power_button_installed) {
        uacpi_uninstall_fixed_event_handler(UACPI_FIXED_EVENT_POWER_BUTTON);
        power_button_installed = UACPI_FALSE;
    }
    if (power_notify_installed) {
        uacpi_uninstall_notify_handler(uacpi_namespace_root(), power_notify);
        power_notify_installed = UACPI_FALSE;
    }
    free_power_devices();
    dross_acpi_remove_ec();
}

uacpi_status dross_acpi_install_ec(const char *path, uacpi_u16 gpe)
{
    uacpi_status ret;
    if (ec.node)
        return UACPI_STATUS_ALREADY_EXISTS;
    ret = uacpi_namespace_node_find(UACPI_NULL, path, &ec.node);
    if (ret != UACPI_STATUS_OK)
        return ret;
    ec.gpe = gpe;
    ec.work = uacpi_kernel_create_work_item();
    if (!ec.work) { ret = UACPI_STATUS_OUT_OF_MEMORY; goto fail; }
    // Installation may succeed but its _REG can fail. Keep cleanup enabled
    // for that case too; uninstall validates the callback's exact identity.
    ec.region_installed = UACPI_TRUE;
    ret = uacpi_install_address_space_handler(ec.node, UACPI_ADDRESS_SPACE_EMBEDDED_CONTROLLER, ec_region, UACPI_NULL);
    if (ret != UACPI_STATUS_OK)
        goto fail;
    ret = uacpi_install_gpe_handler(UACPI_NULL, gpe, UACPI_GPE_TRIGGERING_LEVEL, ec_gpe, UACPI_NULL);
    if (ret != UACPI_STATUS_OK)
        goto fail;
    ec.gpe_installed = UACPI_TRUE;
    ret = uacpi_enable_gpe(UACPI_NULL, gpe);
    if (ret != UACPI_STATUS_OK)
        goto fail;
    ec.enabled = UACPI_TRUE;
    return UACPI_STATUS_OK;
fail:
    dross_acpi_remove_ec();
    return ret;
}

uacpi_status dross_acpi_sleep_types(uacpi_u8 state, uacpi_u8 *a, uacpi_u8 *b)
{
    char path[] = "\\_S0";
    uacpi_object *object = UACPI_NULL;
    uacpi_object_array package;
    uacpi_u64 va, vb;
    uacpi_status ret;
    if (state > 5)
        return UACPI_STATUS_INVALID_ARGUMENT;
    path[3] += state;
    ret = uacpi_eval_package(UACPI_NULL, path, UACPI_NULL, &object);
    if (ret != UACPI_STATUS_OK)
        return ret;
    ret = uacpi_object_get_package(object, &package);
    if (ret == UACPI_STATUS_OK && package.count < 2)
        ret = UACPI_STATUS_INVALID_ARGUMENT;
    if (ret == UACPI_STATUS_OK)
        ret = uacpi_object_get_integer(package.objects[0], &va);
    if (ret == UACPI_STATUS_OK)
        ret = uacpi_object_get_integer(package.objects[1], &vb);
    if (ret == UACPI_STATUS_OK) {
        if (va > 7 || vb > 7) ret = UACPI_STATUS_INVALID_ARGUMENT;
        else { *a = va; *b = vb; }
    }
    uacpi_object_unref(object);
    return ret;
}

uacpi_status dross_acpi_read_integer(const char *path, uacpi_u64 *value)
{
    uacpi_object *object = UACPI_NULL;
    uacpi_status ret = uacpi_eval_simple(UACPI_NULL, path, &object);
    if (ret != UACPI_STATUS_OK)
        return ret;
    if (!object)
        return UACPI_STATUS_TYPE_MISMATCH;
    if (uacpi_object_is(object, UACPI_OBJECT_FIELD_UNIT)) {
        uacpi_size bits;
        ret = uacpi_field_unit_get_bit_length(object->field_unit, &bits);
        if (ret == UACPI_STATUS_OK && bits > 64)
            ret = UACPI_STATUS_TYPE_MISMATCH;
        if (ret == UACPI_STATUS_OK) {
            *value = 0;
            ret = uacpi_read_field_unit(object->field_unit, value, sizeof(*value), UACPI_NULL);
        }
    } else {
        ret = uacpi_object_get_integer(object, value);
    }
    uacpi_object_unref(object);
    return ret;
}

// Evaluate with plain integer/buffer arguments; the result reaches the host as
// a walk of plain values, so no uACPI object crosses into Rust.
struct dross_arg {uacpi_u32 kind; uacpi_u64 integer; const uacpi_u8 *bytes; uacpi_size length;};
extern void dross_acpi_value_integer(void *user, uacpi_u64 value);
extern void dross_acpi_value_bytes(void *user, uacpi_u32 type, const uacpi_u8 *bytes, uacpi_size length);
extern void dross_acpi_value_package(void *user, uacpi_size count);
extern void dross_acpi_value_other(void *user, uacpi_u32 type);

static uacpi_status walk_value(uacpi_object *object, void *user, unsigned depth)
{
    uacpi_object_type type;
    if (!object) {
        dross_acpi_value_other(user, UACPI_OBJECT_UNINITIALIZED);
        return UACPI_STATUS_OK;
    }
    type = uacpi_object_get_type(object);
    switch (type) {
    case UACPI_OBJECT_INTEGER: {
        uacpi_u64 value;
        uacpi_status ret = uacpi_object_get_integer(object, &value);
        if (ret != UACPI_STATUS_OK)
            return ret;
        dross_acpi_value_integer(user, value);
        return UACPI_STATUS_OK;
    }
    case UACPI_OBJECT_STRING:
    case UACPI_OBJECT_BUFFER: {
        uacpi_data_view view;
        uacpi_status ret = uacpi_object_get_string_or_buffer(object, &view);
        if (ret != UACPI_STATUS_OK)
            return ret;
        dross_acpi_value_bytes(user, type, view.const_bytes, view.length);
        return UACPI_STATUS_OK;
    }
    case UACPI_OBJECT_PACKAGE: {
        uacpi_object_array package;
        uacpi_size i;
        uacpi_status ret = uacpi_object_get_package(object, &package);
        if (ret != UACPI_STATUS_OK)
            return ret;
        if (depth >= 8)
            return UACPI_STATUS_AML_CALL_STACK_DEPTH_LIMIT;
        dross_acpi_value_package(user, package.count);
        for (i = 0; i < package.count; ++i) {
            ret = walk_value(package.objects[i], user, depth + 1);
            if (ret != UACPI_STATUS_OK)
                return ret;
        }
        return UACPI_STATUS_OK;
    }
    default:
        dross_acpi_value_other(user, type);
        return UACPI_STATUS_OK;
    }
}

uacpi_status dross_acpi_evaluate(const char *path, const struct dross_arg *args, uacpi_size count, void *user)
{
    uacpi_object *objects[7] = {0};
    uacpi_object_array array = {objects, count};
    uacpi_object *result = UACPI_NULL;
    uacpi_status ret = UACPI_STATUS_OK;
    uacpi_size i;
    if (count > 7)
        return UACPI_STATUS_INVALID_ARGUMENT;
    for (i = 0; i < count && ret == UACPI_STATUS_OK; ++i) {
        if (args[i].kind == 0) {
            objects[i] = uacpi_object_create_integer(args[i].integer);
        } else {
            uacpi_data_view view;
            view.const_bytes = args[i].bytes;
            view.length = args[i].length;
            objects[i] = uacpi_object_create_buffer(view);
        }
        if (!objects[i])
            ret = UACPI_STATUS_OUT_OF_MEMORY;
    }
    if (ret == UACPI_STATUS_OK)
        ret = uacpi_eval(UACPI_NULL, path, count ? &array : UACPI_NULL, &result);
    if (ret == UACPI_STATUS_OK)
        ret = walk_value(result, user, 0);
    if (result)
        uacpi_object_unref(result);
    for (i = 0; i < count; ++i)
        if (objects[i])
            uacpi_object_unref(objects[i]);
    return ret;
}

uacpi_bool dross_acpi_sci_enabled(void)
{
    uacpi_u64 value = 0;
    return uacpi_read_register_field(UACPI_REGISTER_FIELD_SCI_EN, &value) == UACPI_STATUS_OK && value;
}
