#!/usr/bin/env python3
"""Execute the exact R11 server-arrival body with instrumented hardware/QMI calls."""
import argparse,hashlib,subprocess
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--source',type=Path,required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args();out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
b=a.source.read_bytes();assert hashlib.sha256(b).hexdigest()=='06fa48ac57265cded6dfb1f05273e8d3a40fc4fde189dcb066f2a801a42bdec6'
s=b.decode();body=s[s.index('static int icnss_driver_event_server_arrive('):s.index('static int icnss_driver_event_server_exit(')]
probe=s[s.index('static int icnss_probe('):s.index('static int icnss_remove(')]
assert 'icnss_hw_power_on(' not in probe and 'qmi_svc_event_notifier_register(' in probe
recovery=s[s.index('static int icnss_enable_recovery('):s.index('int __icnss_register_driver(')]
assert all(x not in recovery for x in ['icnss_hw_power_on(', 'rproc_boot(', 'subsystem_get('])
c=r'''#include <assert.h>
#include <errno.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
struct platform_device { int dev; };
struct icnss_priv {unsigned long state;void*wlfw_clnt,*msa_va;int dynamic_feature_mask,fw_error_fatal_irq,fw_early_crash_irq;struct platform_device*pdev;};
static struct icnss_priv *penv;
static unsigned dynamic_feature_mask;
static unsigned stage,fail_at,powered,off,destroyed,assigned,reclaimed;
static int step(unsigned n){assert(n>stage);stage=n;return n==fail_at?-EIO:0;}
enum {ICNSS_WLFW_EXISTS,ICNSS_FW_DOWN,ICNSS_WLFW_QMI_CONNECTED,ICNSS_MSA0_ASSIGNED};
enum {ICNSS_MSA_PERM_WLAN_HW_RW,ICNSS_MSA_PERM_HLOS_ALL};
enum {WLFW_SERVICE_ID_V01=69,WLFW_SERVICE_VERS_V01=1,WLFW_SERVICE_INS_ID_V01=0};
#define set_bit(n,p) (*(p)|=1ul<<(n))
#define clear_bit(n,p) (*(p)&=~(1ul<<(n)))
#define test_bit(n,p) ((*(p)&(1ul<<(n)))!=0)
#define icnss_pr_err(...) ((void)0)
#define icnss_pr_info(...) ((void)0)
#define ICNSS_ASSERT(...) ((void)0)
static void icnss_ignore_qmi_timeout(bool b){assert(!b);assert(!step(1));}
static void*icnss_qmi_wlfw_clnt_notify,*icnss_qmi_wlfw_clnt_ind;
static void*qmi_handle_create(void*cb,void*p){return step(2)?NULL:(void*)1;}
static int qmi_connect_to_service(void*h,int service,int version,int instance){assert(h==(void*)1&&service==69&&version==1&&instance==0);return step(3);}
static int qmi_register_ind_cb(void*h,void*cb,void*p){return step(4);}
static int icnss_hw_power_on(void*p){int r=step(5);if(!r)powered++;return r;}
static int wlfw_ind_register_send_sync_msg(void){return step(6);}
static int wlfw_msa_mem_info_send_sync_msg(void){return step(7);}
static int icnss_assign_msa_perm_all(void*p,int perm){if(perm==ICNSS_MSA_PERM_HLOS_ALL){reclaimed++;return 0;}assigned++;return step(8);}
static int wlfw_msa_ready_send_sync_msg(void){return step(9);}
static int wlfw_cap_send_sync_msg(void){return step(10);}
static void wlfw_dynamic_feature_mask_send_sync_msg(void*p,int m){assert(!step(11));}
static void icnss_init_vph_monitor(void*p){assert(!step(12));}
static void register_fw_error_notifications(void*p){assert(!step(13));}
static void register_early_crash_notifications(void*p){assert(!step(14));}
static void icnss_hw_power_off(void*p){off++;}
static void qmi_handle_destroy(void*h){destroyed++;}
'''+body+r'''
static void run(unsigned failure,bool msa){struct platform_device dev={0};struct icnss_priv priv={.msa_va=msa?(void*)1:NULL,.pdev=&dev};penv=&priv;stage=powered=off=destroyed=assigned=reclaimed=0;fail_at=failure;
 int r=icnss_driver_event_server_arrive(NULL);
 if(!failure&&msa){assert(r==0&&powered==1&&off==0&&destroyed==0&&stage==14);return;}
 assert(r<0&&destroyed==(failure!=2));
 if(failure>=2&&failure<=4){assert(!powered&&!off&&!assigned);}
 if(failure==5){assert(!powered&&!off);}
 if((failure>=6&&failure<=10)||!msa){assert(powered==1&&off==1);}
 if(failure==9||failure==10)assert(reclaimed==1);
}
int main(void){run(0,true);for(unsigned i=2;i<=10;i++)run(i,true);run(0,false);penv=NULL;assert(icnss_driver_event_server_arrive(NULL)==-ENODEV);puts("12 actual R11 ICNSS server-arrival success/failure paths PASS:69/connect/register precede power; no pre-advertisement power trigger in probe/recovery body.");}
'''
(out/'oracle.c').write_text(c);subprocess.run(['cc','-std=gnu11','-w',str(out/'oracle.c'),'-o',str(out/'oracle')],check=True);subprocess.run([str(out/'oracle')],check=True)
print('Source:OnePlusOSS/android_kernel_oneplus_sdm845@1f584f0fefc7a67853f95b00880847a0d4302d1c/drivers/soc/qcom/icnss.c; hardware/QMI boundaries instrumented, no physical power or firmware readiness claim.')
