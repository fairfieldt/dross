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
#include <uacpi/internal/io.h>
#include <uacpi/internal/types.h>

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
void dross_acpi_remove_handlers(void)
{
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
