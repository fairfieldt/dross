#!/usr/bin/env python3
"""Compile the pinned Linux btqca.c (whole) and the in-band sleep and baud code of hci_qca.c on
the host, run them on synthetic TLV files and an IBS script, and write vectors.txt for
examples/source-vectors.rs to compare with the Rust code byte for byte."""
import argparse, hashlib, json, re, subprocess
from pathlib import Path

HERE = Path(__file__).resolve().parent
p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--reference', type=Path, required=True, help='directory holding drivers/bluetooth/...')
p.add_argument('--out', type=Path, required=True)
a = p.parse_args()
ref = a.reference.resolve()
out = a.out.resolve()
out.mkdir(parents=True, exist_ok=True)
for entry in json.loads((HERE.parent / 'UPSTREAM.json').read_text()):
    b = (ref / entry['path']).read_bytes()
    if len(b) != entry['bytes'] or hashlib.sha256(b).hexdigest() != entry['sha256']:
        raise ValueError(entry['path'])

shim = out / 'include'


def write(name, text):
    target = shim / name
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(text)


# Kernel services btqca.c uses. The HCI calls are hooks defined by source_fixture.c, which
# records every command and answers as a WCN3990 would.
write('qca_shim.h', r'''#pragma once
#include <errno.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
typedef uint8_t u8; typedef uint8_t __u8; typedef uint16_t u16; typedef uint16_t __u16;
typedef uint16_t __le16; typedef uint32_t u32; typedef uint32_t __le32; typedef uint64_t u64;
#define __packed __attribute__((packed))
typedef struct { __u8 b[6]; } __packed bdaddr_t;
#define IS_ENABLED(x) 1
#define EXPORT_SYMBOL_GPL(x)
#define MODULE_AUTHOR(x)
#define MODULE_DESCRIPTION(x)
#define MODULE_LICENSE(x)
#define GFP_KERNEL 0
#define GFP_ATOMIC 0
#define le32_to_cpu(x) (x)
#define le16_to_cpu(x) (x)
#define cpu_to_le16(x) (x)
#define min(a, b) ((a) < (b) ? (a) : (b))
#define IS_ERR(p) ((uintptr_t)(p) >= (uintptr_t)-4095)
#define PTR_ERR(p) ((long)(intptr_t)(p))
#define ERR_PTR(e) ((void *)(intptr_t)(e))
#define bt_dev_dbg(h, ...) ((void)(h))
#define bt_dev_info(h, ...) ((void)(h))
#define bt_dev_err(h, ...) ((void)(h))
#define bt_dev_warn(h, ...) ((void)(h))
#define BT_DBG(...) ((void)0)
#define BT_ERR(...) ((void)0)
#define HCI_EV_VENDOR 0xff
#define HCI_EV_CMD_COMPLETE 0x0e
#define HCI_INIT_TIMEOUT 10000
#define HCI_OP_RESET 0x0c03
#define HCI_OP_READ_BD_ADDR 0x1009
#define HCI_COMMAND_PKT 0x01
#define HCI_EVENT_PKT 0x04
#define HCI_QUIRK_USE_BDADDR_PROPERTY 0
#define vmalloc malloc
#define vfree free
#define kfree free
#define kstrndup(s, n, g) strndup(s, n)
struct sk_buff { unsigned char head[320]; unsigned char *data; unsigned int len; unsigned char pkt_type; struct sk_buff *next; };
#define hci_skb_pkt_type(skb) ((skb)->pkt_type)
struct hci_dev { int dev; bdaddr_t public_addr; unsigned long quirks; };
struct firmware { size_t size; const u8 *data; };
struct hci_event_hdr { __u8 evt; __u8 plen; } __packed;
struct hci_ev_cmd_complete { __u8 ncmd; __le16 opcode; } __packed;
struct hci_rp_read_bd_addr { __u8 status; bdaddr_t bdaddr; } __packed;
#define BDADDR_ANY (&(bdaddr_t){{0, 0, 0, 0, 0, 0}})
static inline int bacmp(const bdaddr_t *a, const bdaddr_t *b) { return memcmp(a, b, 6); }
static inline void baswap(bdaddr_t *d, const bdaddr_t *s) { for (int i = 0; i < 6; i++) d->b[i] = s->b[5 - i]; }
static inline void set_bit(int nr, unsigned long *a) { *a |= 1ul << nr; }
static inline void clear_bit(int nr, unsigned long *a) { *a &= ~(1ul << nr); }
static inline int test_bit(int nr, const unsigned long *a) { return (*a >> nr) & 1; }
struct sk_buff *__hci_cmd_sync_ev(struct hci_dev *hdev, u16 opcode, u32 plen, const void *param, u8 event, u32 timeout);
#define __hci_cmd_sync(h, o, l, p, t) __hci_cmd_sync_ev(h, o, l, p, 0, t)
int __hci_cmd_send(struct hci_dev *hdev, u16 opcode, u32 plen, const void *param);
int request_firmware(const struct firmware **fw, const char *name, int *dev);
void release_firmware(const struct firmware *fw);
void msleep(unsigned int ms);
void hci_set_fw_info(struct hci_dev *hdev, const char *fmt, ...);
void hci_set_msft_opcode(struct hci_dev *hdev, u16 opcode);
int hci_recv_frame(struct hci_dev *hdev, struct sk_buff *skb);
struct sk_buff *bt_skb_alloc(unsigned int len, int gfp);
void *skb_put(struct sk_buff *skb, unsigned int len);
void skb_put_u8(struct sk_buff *skb, u8 v);
void *skb_pull_data(struct sk_buff *skb, size_t len);
void *skb_push(struct sk_buff *skb, unsigned int len);
void kfree_skb(struct sk_buff *skb);
''')
for name in ['linux/module.h', 'linux/firmware.h', 'linux/vmalloc.h', 'net/bluetooth/bluetooth.h',
             'net/bluetooth/hci_core.h']:
    write(name, '#include "qca_shim.h"\n')

# hci_qca.c cannot be compiled whole (serdev, regulators, work queues). Take its in-band sleep
# state, the IBS functions and the baud-rate pieces verbatim; source_fixture.c supplies timers,
# an ordered work queue run after each event, and skb queues.
hci = (ref / 'drivers/bluetooth/hci_qca.c').read_text()


def block(text, pattern):
    m = re.search(pattern, text, re.S | re.M)
    if not m:
        raise ValueError(pattern)
    return m.group(0)


def function(text, name):
    m = re.search(r'^static [^\n;]*\b' + name + r'\(', text, re.M)
    if not m:
        raise ValueError(name)
    begin = text.index('{', m.end())
    depth, end = 1, begin + 1
    while depth:
        depth += (text[end] == '{') - (text[end] == '}')
        end += 1
    return text[m.start():end]


source = '/* Extracted verbatim from hci_qca.c by check-source.py. */\n'
for line in hci.splitlines():
    if re.match(r'#define (HCI_IBS_(SLEEP_IND|WAKE_IND|WAKE_ACK)|IBS_(WAKE_RETRANS|BTSOC_TX_IDLE|HOST_TX_IDLE)_TIMEOUT_MS|CMD_TRANS_TIMEOUT_MS)\b', line):
        source += line + '\n'
for name in ['qca_flags', 'tx_ibs_states', 'rx_states', 'hci_ibs_clock_state_vote', 'qca_memdump_states']:
    source += block(hci, r'^enum ' + name + r' \{.*?\n\};') + '\n'
source += block(hci, r'^struct qca_data \{.*?\n\};') + '\n'
for name in ['send_hci_ibs_cmd', 'qca_wq_awake_device', 'qca_wq_awake_rx', 'qca_wq_serial_rx_clock_vote_off',
             'qca_wq_serial_tx_clock_vote_off', 'hci_ibs_tx_idle_timeout', 'hci_ibs_wake_retrans_timeout',
             'device_want_to_wakeup', 'device_want_to_sleep', 'device_woke_up', 'qca_enqueue',
             'qca_get_baudrate_value']:
    source += function(hci, name) + '\n'
baud = function(hci, 'qca_set_baudrate')
cmd = re.search(r'u8 cmd\[\] = (\{[^}]*\});', baud).group(1)
for needed in ['if (baudrate > QCA_BAUDRATE_3200000)', 'cmd[4] = baudrate;', 'hci_skb_pkt_type(skb) = HCI_COMMAND_PKT;']:
    if needed not in baud:
        raise ValueError(needed)
source += 'static const u8 qca_set_baudrate_cmd[] = ' + cmd + ';\n'
init = function(hci, 'qca_open')
for needed in ['qca->tx_ibs_state = HCI_IBS_TX_ASLEEP;', 'qca->rx_ibs_state = HCI_IBS_RX_ASLEEP;',
               'qca->wake_retrans = IBS_WAKE_RETRANS_TIMEOUT_MS;', 'qca->tx_idle_delay = IBS_HOST_TX_IDLE_TIMEOUT_MS;']:
    if needed not in init:
        raise ValueError(needed)
write('hci-qca-source.h', source)

bt = ref / 'drivers/bluetooth'
binary = out / 'source-fixture'
subprocess.run(['cc', '-std=gnu11', '-O1', '-w', '-I', str(shim), '-I', str(bt), '-c', str(bt / 'btqca.c'), '-o',
                str(out / 'btqca.o')], check=True)
subprocess.run(['cc', '-std=gnu11', '-O1', '-Wall', '-Wno-unused-function', '-Wno-unused-variable', '-I', str(shim),
                '-I', str(bt), str(HERE / 'source_fixture.c'), str(out / 'btqca.o'), '-o', str(binary)], check=True)
with (out / 'vectors.txt').open('w') as f:
    subprocess.run([str(binary)], stdout=f, check=True)
print(out / 'vectors.txt')
