"""CPU checks for the installed-boot USB gate, compiled from the patched pinned m1n1 sources."""
import json
from pathlib import Path
import re
import subprocess
import tempfile
import unittest
from m1n1_installed import MARKER, GATE_MS, PRODUCT

ROOT = Path(__file__).resolve().parents[3]
TOOLS = ROOT / 'dross/target/independent-tools'


def body(text, signature):
    start = text.index(signature)
    at = text.index('{', start) + 1
    depth = 1
    while depth:
        depth += {'{': 1, '}': -1}.get(text[at], 0)
        at += 1
    return text[start:at] + '\n'


class InstalledGateTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        host = TOOLS / 'host-tools.json'
        if not host.exists():
            raise unittest.SkipTest('build the pinned tools with host-setup.py --out dross/target/independent-tools')
        cls.manifest = json.loads(host.read_text())
        cls.source = Path(cls.manifest['source_cache']) / 'src'

    def compile_run(self, name, code):
        work = ROOT / 'target/installed-gate-tests'
        work.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=work) as temporary:
            path = Path(temporary) / (name + '.c')
            path.write_text(code)
            subprocess.run(['cc', '-std=gnu11', '-Wall', '-Wextra', '-Werror', path, '-o', path.with_suffix('')], check=True)
            return subprocess.run([path.with_suffix('')], check=True, capture_output=True, text=True).stdout

    def test_build_receipt_and_product(self):
        self.assertEqual(self.manifest['dross_installed_product'], PRODUCT)
        self.assertEqual(self.manifest['dross_installed_gate_ms'], GATE_MS)
        dwc3 = (self.source / 'usb_dwc3.c').read_text()
        self.assertIn('make_usb_string_descriptor("%s")' % PRODUCT, dwc3)
        limit = int(re.search(r'#define DWC3_EP0_MAX_DESC_LEN (\d+)', dwc3).group(1))
        self.assertLessEqual(2 + 2 * len(PRODUCT), limit, 'product string would be cut off')
        self.assertIn('dev->configured = true;', dwc3)
        self.assertIn('dev->configured = false;', dwc3)
        self.assertIn('dev->host_seen = true;', dwc3)
        self.assertIn('return dev && (dev->host_seen || dev->configured);', dwc3)

    def test_gate_waits_for_configuration_and_skips_absent_ports(self):
        usb = (self.source / 'usb.c').read_text()
        gate = body(usb, 'int usb_dross_host_gate(int timeout_ms)')
        prefix = r'''
#include <assert.h>
#include <stdbool.h>
#include <stdio.h>
#include <stddef.h>
typedef struct { int configured_at; } dwc3_dev_t;
#define USB_IODEV_COUNT 2
#define IODEV_USB0 4
static bool dross_installed_stage;static int now,inits,events;static dwc3_dev_t port0;static dwc3_dev_t *ports[2];
static void usb_init(void){inits++;}static void usb_iodev_init(void){ports[0]=&port0;}
static void *iodev_get_opaque(int id){return ports[id-IODEV_USB0];}
static void iodev_handle_events(int id){assert(ports[id-IODEV_USB0]);events++;}
static bool usb_dwc3_host_present(dwc3_dev_t *d){return d->configured_at>=0&&now>=d->configured_at;}
static void mdelay(int ms){now+=ms;}
'''
        main = r'''
int main(void){
  port0.configured_at=120;assert(usb_dross_host_gate(5000)==120&&dross_installed_stage&&inits==1);
  now=0;events=0;port0.configured_at=-1;assert(usb_dross_host_gate(5000)==-1&&now>=5000&&events==501);
  puts("gate PASS");return 0;}
'''
        self.assertIn('gate PASS', self.compile_run('gate', prefix + gate + main))

    def test_payload_flow(self):
        text = (self.source / 'payload.c').read_text()
        admit = body(text, 'static int dross_installed_admit(void)')
        run = body(text, 'int payload_run(void)')
        state = ''.join(line + '\n' for line in text.splitlines() if line.startswith(('static const char dross_installed_marker[]', 'static bool dross_installed ')))
        self.assertEqual(state.count('\n'), 2)
        self.assertIn('IS_VAR("dross.installed=")', text)
        prefix = r'''
#include <assert.h>
#include <stdbool.h>
#include <stddef.h>
#include <string.h>
#include <stdio.h>
#include <ctype.h>
#include <stdint.h>
typedef uint8_t u8;typedef unsigned long u64;
#define MAX_CPUS 1
#define MAX_VAR_NAME 64
static int boot_cpu_idx;static int calls,prepared,booted,phase,gate_result;static bool ready;
static void *adt;static char expect_compatible[256];static char *chainload_spec;static char *chosen[16];static size_t chosen_cnt;static bool enable_tso;
static unsigned char _payload_start[64];static const unsigned char fdt_magic[]={0xd0,0x0d,0xfe,0xed};static void *kernel,*fdt;
static int usb_dross_host_gate(int ms){assert(ms==%d);return gate_result;}
static bool wdt_dross_guard_ready(void){return ready;}static void wdt_dross_phase(u64 p){phase=p;}
static const char *adt_getprop(void *a,int n,const char *s,void *p){(void)a;(void)n;(void)s;(void)p;return "J413";}
static void *load_one_payload(void *p,size_t size){(void)p;(void)size;calls++;kernel=fdt=_payload_start;return NULL;}
static int chainload_load(const char *s,char **v,size_t n){(void)s;(void)v;(void)n;return -1;}
static const char *fdt_getprop(void *f,int n,const char *s,int *len){(void)f;(void)n;(void)s;*len=0;return NULL;}
static void cpufreq_init(void){}static void smp_start_secondaries(void){}static void mitigations_perform(void){}static void do_enable_tso(void){}static int smp_is_alive(int i){(void)i;return 0;}static void smp_call0(int i,void (*f)(void)){(void)i;(void)f;}static void smp_wait(int i){(void)i;}
static int kboot_set_chosen(const char *a,const char *b){(void)a;(void)b;return 0;}
static int kboot_prepare_dt(void *p){(void)p;prepared++;return 0;}
static int kboot_boot(void *p){(void)p;booted++;return 0;}
''' % GATE_MS
        marker = MARKER.replace('\n', '\\n')
        main = r'''
static void reset(const char *start){calls=prepared=booted=phase=0;kernel=fdt=NULL;memset(_payload_start,0,sizeof _payload_start);memcpy(_payload_start,start,strlen(start));}
int main(void){
  /* Installed object, development host attached: proxy, nothing loaded. */
  reset("%s");ready=false;gate_result=40;assert(payload_run()==-1&&!calls&&!booted);
  /* Installed object, no host: boots without the external RAM guard. */
  reset("%s");gate_result=-1;assert(payload_run()==0&&calls==1&&prepared==1&&booted==1&&phase==4);
  /* DTB-first RAM payload still needs the external guard. */
  reset("\xd0\x0d\xfe\xed");assert(payload_run()==-1&&!calls&&!booted);
  reset("\xd0\x0d\xfe\xed");ready=true;assert(payload_run()==0&&booted==1);
  puts("flow PASS");return 0;}
''' % (marker, marker)
        self.assertIn('flow PASS', self.compile_run('flow', prefix + state + admit + run + main))


if __name__ == '__main__':
    unittest.main()
