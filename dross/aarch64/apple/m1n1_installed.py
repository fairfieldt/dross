"""Installed boot gate for the pinned m1n1: proxy when a development host claims it, dross otherwise.

A boot object whose payload starts with MARKER is an installed dross boot with the gate (stage 1). m1n1 brings up
its USB device ports and waits up to GATE_MS for a host: a USB bus reset, which a host controller sends within a
fraction of a second of attach, or a selected configuration. A host alone isn't enough, because the development
cable stays plugged in: m1n1 then waits up to CLAIM_MS more for a proxy client's first request on a port
(claim_proxy, which runners call as soon as the ports appear). Only a claim keeps the proxy, and the request is
served as usual. Without a claim, or without a host, m1n1 boots the payload; the external 60 s watchdog guard
that RAM qualification needs is not required for it.

CHAINED marks an installed object that stage 1 chainloads (DROSSBOOT's boot.bin): installed, so no guard, and no
gate, because stage 1 already decided. Payloads without either marker keep the RAM guard behaviour exactly.
"""
MARKER = 'dross.installed=1\n'
CHAINED = 'dross.installed=chained\n'
GATE_MS = 5000
CLAIM_MS = 3000
# m1n1 sends at most 62 bytes of a descriptor (DWC3_EP0_MAX_DESC_LEN): 30 UTF-16 characters. A longer name is cut
# off and macOS drops it, as the first hardware test of this gate showed.
PRODUCT = 'm1n1 uartproxy dross-gate'
VERSION = 'dross-installed-usb-claim-v4'
ASAHI_STAGE1 = 'm1n1 uartproxy v1.6.1'


def claim_proxy(proxyclient, port):
    """Claims the gate: opens the port and sends a proxy request, which keeps an installed stage 1 in the proxy.
    Call as soon as the installed proxy's ports appear; m1n1 waits CLAIM_MS for it."""
    import sys
    if str(proxyclient) not in sys.path:
        sys.path.insert(0, str(proxyclient))
    from m1n1.proxy import UartInterface
    iface = UartInterface(port)
    try:
        iface.nop()
    finally:
        iface.dev.close()


def installed_proxy(description):
    """The installed proxy: Asahi's v1.6.1 stage 1, or this gate with a development host attached."""
    return description in (ASAHI_STAGE1, PRODUCT)

USB_C = r'''
/* DROSS-INSTALLED-V4: wait up to timeout_ms for a USB host, then up to claim_ms for a proxy client's first bytes.
 * Returns the ms waited when claimed, -1 with no host, -2 with a host that didn't claim. The bytes stay queued for
 * the proxy. */
int usb_dross_host_gate(int timeout_ms, int claim_ms)
{
    dross_installed_stage = true;
    usb_init();
    usb_iodev_init();
    int host_at = -1;
    for (int waited = 0;; waited += 10) {
        if (host_at < 0 && waited > timeout_ms)
            return -1;
        if (host_at >= 0 && waited > host_at + claim_ms)
            return -2;
        for (int i = 0; i < USB_IODEV_COUNT; i++) {
            dwc3_dev_t *dev = iodev_get_opaque(IODEV_USB0 + i);
            if (!dev)
                continue;
            iodev_handle_events(IODEV_USB0 + i);
            if (host_at < 0 && usb_dwc3_host_present(dev))
                host_at = waited;
            if (host_at >= 0 && iodev_can_read(IODEV_USB0 + i) > 0)
                return waited;
        }
        mdelay(10);
    }
}
'''

PAYLOAD_C = r'''
/* DROSS-INSTALLED-V4: installed boot objects start with one of these variables. */
static const char dross_installed_marker[] = "%s";
static const char dross_chained_marker[] = "%s";
static bool dross_installed = false;

static int dross_installed_admit(void)
{
    if (!memcmp(_payload_start, dross_chained_marker, sizeof(dross_chained_marker) - 1)) {
        printf("DROSS-INSTALLED: chained by stage 1; booting payload\n");
        return 1;
    }
    if (memcmp(_payload_start, dross_installed_marker, sizeof(dross_installed_marker) - 1))
        return 0;
    int waited = usb_dross_host_gate(%d, %d);
    if (waited >= 0) {
        printf("DROSS-INSTALLED: proxy claimed after %%d ms; running proxy\n", waited);
        return -1;
    }
    printf(waited == -2 ? "DROSS-INSTALLED: USB host, no proxy claim; booting payload\n"
                        : "DROSS-INSTALLED: no USB host; booting payload\n");
    return 1;
}
''' % (MARKER.replace('\n', '\\n'), CHAINED.replace('\n', '\\n'), GATE_MS, CLAIM_MS)


def _replace_once(text, old, new, what):
    if text.count(old) != 1:
        raise ValueError('pinned m1n1 changed: ' + what)
    return text.replace(old, new)


def patch_sources(sources):
    """Apply after m1n1_guard.patch_sources; needs payload.c, usb.c, usb.h, usb_dwc3.c and usb_dwc3.h."""
    result = dict(sources)

    dwc3 = result['src/usb_dwc3.c']
    dwc3 = _replace_once(dwc3, '        u8 cdc_line_coding[7];\n    } pipe[CDC_ACM_PIPE_MAX];\n',
                         '        u8 cdc_line_coding[7];\n    } pipe[CDC_ACM_PIPE_MAX];\n\n    bool configured;\n    bool host_seen;\n',
                         'dwc3 device state')
    dwc3 = _replace_once(dwc3, '                    for (int i = 0; i < CDC_ACM_PIPE_MAX; i++)\n                        dev->pipe[i].ready = false;\n                    break;\n                case 1:\n',
                         '                    for (int i = 0; i < CDC_ACM_PIPE_MAX; i++)\n                        dev->pipe[i].ready = false;\n                    dev->configured = false;\n                    break;\n                case 1:\n                    dev->configured = true;\n',
                         'SET_CONFIGURATION')
    dwc3 = _replace_once(dwc3, 'static const struct usb_string_descriptor str_product =\n',
                         'bool dross_installed_stage = false;\n'
                         'static const struct usb_string_descriptor str_product_installed =\n'
                         '    make_usb_string_descriptor("%s");\n'
                         'static const struct usb_string_descriptor str_product =\n' % PRODUCT,
                         'product string')
    dwc3 = _replace_once(dwc3, '            *descriptor = &str_product;\n            *descriptor_len = str_product.bLength;\n',
                         '            *descriptor = dross_installed_stage ? &str_product_installed : &str_product;\n'
                         '            *descriptor_len = ((const struct usb_string_descriptor *)*descriptor)->bLength;\n',
                         'product descriptor')
    dwc3 = _replace_once(dwc3, '        case DWC3_DEVT_USBRST:\n            usb_dwc3_handle_event_usbrst(dev);\n',
                         '        case DWC3_DEVT_USBRST:\n            dev->host_seen = true;\n            usb_dwc3_handle_event_usbrst(dev);\n',
                         'bus reset event')
    dwc3 = _replace_once(dwc3, 'void usb_dwc3_handle_events(dwc3_dev_t *dev)\n',
                         'bool usb_dwc3_host_present(dwc3_dev_t *dev)\n{\n    return dev && (dev->host_seen || dev->configured);\n}\n\n'
                         'void usb_dwc3_handle_events(dwc3_dev_t *dev)\n', 'dwc3 events')
    result['src/usb_dwc3.c'] = dwc3
    result['src/usb_dwc3.h'] = _replace_once(
        result['src/usb_dwc3.h'], 'void usb_dwc3_handle_events(dwc3_dev_t *dev);\n',
        'void usb_dwc3_handle_events(dwc3_dev_t *dev);\nbool usb_dwc3_host_present(dwc3_dev_t *dev);\n'
        'extern bool dross_installed_stage;\n', 'dwc3 header')

    usb = result['src/usb.c']
    # The proxy path after a gated boot calls usb_iodev_init again; keep the ports it brought up.
    usb = _replace_once(usb, '        opaque = usb_iodev_bringup(i);\n',
                        '        if (iodev_get_opaque(IODEV_USB0 + i))\n            continue;\n\n'
                        '        opaque = usb_iodev_bringup(i);\n', 'usb_iodev_init')
    usb = _replace_once(usb, 'void usb_iodev_shutdown(void)\n', USB_C.lstrip('\n') + '\nvoid usb_iodev_shutdown(void)\n',
                        'usb_iodev_shutdown')
    result['src/usb.c'] = usb
    result['src/usb.h'] = _replace_once(result['src/usb.h'], 'void usb_iodev_shutdown(void);\n',
                                        'void usb_iodev_shutdown(void);\nint usb_dross_host_gate(int timeout_ms, int claim_ms);\n',
                                        'usb header')

    payload = result['src/payload.c']
    payload = _replace_once(payload, '#include "payload.h"\n', '#include "payload.h"\n#include "usb.h"\n', 'payload includes')
    payload = _replace_once(payload, '\nint payload_run(void)\n{\n',
                            '\n' + PAYLOAD_C + '\nint payload_run(void)\n{\n'
                            '    int installed = dross_installed_admit();\n'
                            '    if (installed < 0)\n        return -1;\n'
                            '    dross_installed = installed > 0;\n', 'payload_run entry')
    payload = _replace_once(payload, '    } else if (IS_VAR("chainload=")) {\n',
                            '    } else if (IS_VAR("dross.installed=")) {\n        /* consumed by dross_installed_admit */\n'
                            '    } else if (IS_VAR("chainload=")) {\n', 'check_var')
    guard = '        if (!wdt_dross_guard_ready())\n            return -1;\n'
    if payload.count(guard) != 2:
        raise ValueError('RAM guard patch must be applied first')
    payload = payload.replace(guard, '        if (!dross_installed && !wdt_dross_guard_ready())\n            return -1;\n')
    result['src/payload.c'] = payload
    return result
