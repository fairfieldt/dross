#!/usr/bin/env python3
"""Build the actual pinned Linux QMI encoder/ath10k element tables for source vectors."""
import argparse, hashlib, json, re, subprocess
from pathlib import Path
HERE=Path(__file__).resolve().parent
p=argparse.ArgumentParser(description=__doc__)
p.add_argument('--reference',type=Path,required=True)
p.add_argument('--out',type=Path,required=True)
a=p.parse_args();ref=a.reference.resolve();out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
for entry in json.loads((HERE.parent/'UPSTREAM.json').read_text()):
    b=(ref/entry['path']).read_bytes()
    if len(b)!=entry['bytes'] or hashlib.sha256(b).hexdigest()!=entry['sha256']:raise ValueError(entry['path'])
shim=out/'include'
def write(name,text):
    target=shim/name;target.parent.mkdir(parents=True,exist_ok=True);target.write_text(text)
write('linux/types.h','''#pragma once
#include <stdint.h>
#include <stddef.h>
#include <sys/types.h>
typedef uint8_t u8;typedef uint16_t u16;typedef uint32_t u32;typedef uint64_t u64;
typedef uint16_t __le16;typedef uint32_t __le32;typedef uint64_t __le64;
#define __packed __attribute__((packed))
''')
# Keep the real QMI wire/element definitions; discard unrelated kernel runtime structures.
header=(ref/'include/linux/soc/qcom/qmi.h').read_text().split('/**\n * struct qmi_service')[0]
header=re.sub(r'^#include.*$', '', header, flags=re.M)
write('linux/soc/qcom/qmi.h','#include <linux/types.h>\n'+header+'\n#endif\n')
write('linux/compat.h','''#pragma once
#include <stdlib.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <errno.h>
#include <limits.h>
#include <linux/types.h>
#define ETOOSMALL 525
#define U8_MAX UINT8_MAX
#define GFP_KERNEL 0
#define kzalloc(n,g) calloc(1,n)
#define kfree free
#define ERR_PTR(n) ((void *)(intptr_t)(n))
#define pr_err(...) fprintf(stderr,__VA_ARGS__)
#define EXPORT_SYMBOL_GPL(x)
#define MODULE_DESCRIPTION(x)
#define MODULE_LICENSE(x)
''')
for name in ['slab.h','uaccess.h','module.h','kernel.h','errno.h','string.h']:
    write('linux/'+name,'#include <linux/compat.h>\n')
# Compile the actual FIFO implementations with only their platform services stubbed.
def struct_source(text, name):
    return re.search(r'struct '+name+r' \{.*?\n\}(?: __packed)?;',text,re.S).group(0)
smem=(ref/'drivers/soc/qcom/smem.c').read_text()
native=(ref/'drivers/rpmsg/qcom_glink_native.c').read_text()
smem_glink=(ref/'drivers/rpmsg/qcom_glink_smem.c').read_text()
group=re.search(r'__struct_group\(glink_msg_hdr, hdr, __packed,(.*?)\n\s*\);',native,re.S).group(1)
transport='#include <linux/compat.h>\n#include <linux/soc/qcom/qmi.h>\n'
transport+=re.search(r'#define SMEM_ITEM_COUNT\s+\d+',smem).group(0)+'\n'
transport+='struct glink_msg_hdr {'+group+'} __packed;\n'
qrtr=(ref/'net/qrtr/af_qrtr.c').read_text()
transport+=struct_source(qrtr,'qrtr_hdr_v1')+'\n'+struct_source(qrtr,'qrtr_hdr_v2')+'\n'
for line in qrtr.splitlines():
    if re.match(r'#define QRTR_PROTO_VER_[12] ',line):transport+=line+'\n'
for name in ['smem_proc_comm','smem_global_entry','smem_header','smem_ptable_entry','smem_ptable','smem_partition_header','smem_private_entry']:
    transport+=struct_source(smem,name)+'\n'
for text in [smem,native,smem_glink]:
    for line in text.splitlines():
        if re.match(r'#define (SMEM_ITEM_COUNT|SMEM_PRIVATE_CANARY|GLINK_CMD_\w+|GLINK_VERSION_1|FIFO_FULL_RESERVE|FIFO_ALIGNMENT|TX_BLOCKED_CMD_RESERVE|SMEM_GLINK_NATIVE_\w+)\b',line):transport+=line+'\n'
transport+='''
#define to_smem_pipe(p) ((struct glink_smem_pipe *)(p))
#define IS_ERR(p) ((uintptr_t)(p) >= (uintptr_t)-4095)
#define PTR_ERR(p) ((long)(p))
#define le32_to_cpu(x) (x)
#define cpu_to_le32(x) (x)
#define ALIGN(x,n) (((x)+(n)-1)&~((n)-1))
#define min_t(t,a,b) ((a)<(b)?(a):(b))
#define memcpy_fromio memcpy
#define wmb() __sync_synchronize()
struct qcom_glink_pipe {size_t length;};
struct qcom_glink_smem {unsigned remote_pid;};
struct glink_smem_pipe {struct qcom_glink_pipe native;__le32 *tail,*head;void *fifo;struct qcom_glink_smem *smem;};
static void *qcom_smem_get(unsigned pid,unsigned item,size_t *len) {(void)pid;(void)item;(void)len;return (void *)-1;}
'''
transport+='''
#define __iomem
#define __force
#define WARN_ON(x) (x)
#define dev_err(d,...) fprintf(stderr,__VA_ARGS__)
#define le16_to_cpu(x) (x)
#define cpu_to_le16(x) (x)
#define le32_add_cpu(p,n) (*(p)+=(n))
typedef uint64_t phys_addr_t;
struct qcom_smem {void *dev;};
'''
transport+=struct_source(smem,'smem_partition')+'\n'
def function_source(text,name):
    signature=text.index(name+'(')
    start=text.rfind('static ',0,signature)
    begin=text.index('{',signature)
    depth=1;end=begin+1
    while depth:
        depth+=(text[end]=='{')-(text[end]=='}');end+=1
    return text[start:end]
for name in ['phdr_to_last_uncached_entry','phdr_to_last_cached_entry','phdr_to_first_uncached_entry','uncached_entry_next','qcom_smem_alloc_private']:
    transport+=function_source(smem,name)+'\n'
for name in ['glink_smem_tx_avail','glink_smem_tx_write_one','glink_smem_tx_write']:
    match=re.search(r'static (?:size_t|unsigned int|void) '+name+r'\(.*?\n\}',smem_glink,re.S)
    if not match:raise ValueError(name)
    transport+=match.group(0)+'\n'
write('transport-source.h',transport)

ce_h=(ref/'drivers/net/wireless/ath/ath10k/ce.h').read_text()
ce_c=(ref/'drivers/net/wireless/ath/ath10k/ce.c').read_text()
hw_c=(ref/'drivers/net/wireless/ath/ath10k/hw.c').read_text()
ce_source='''
#include <linux/compat.h>
#include <stdbool.h>
#ifndef __counted_by
#define __counted_by(x)
#endif
typedef uint64_t dma_addr_t;
#define BIT(n) (1u<<(n))
#define GENMASK(h,l) (((~0u)<<(l))&((~0u)>>(31-(h))))
#define GENMASK_ULL(h,l) (((~0ull)<<(l))&((~0ull)>>(63-(h))))
#define __cpu_to_le32(x) (x)
#define __cpu_to_le16(x) (x)
#define __cpu_to_le64(x) (x)
#define upper_32_bits(x) ((uint32_t)((x)>>32))
#define unlikely(x) (x)
#ifndef ENOSR
#define ENOSR 63
#endif
#ifndef ESHUTDOWN
#define ESHUTDOWN 108
#endif
#define test_bit(n,p) ((*(p)&(1ul<<(n)))!=0)
#define ATH10K_FLAG_CRASH_FLUSH 0
#define ath10k_warn(ar,...) fprintf(stderr,__VA_ARGS__)
#define SM(v,f) (((v) << f##_LSB)&f##_MASK)
#define lockdep_assert_held(x)
struct ath10k_hw_values {u32 rtc_state_val_on,ce_count,msi_assign_ce_max,num_target_ce_config_wlan,ce_desc_meta_data_mask,ce_desc_meta_data_lsb;};
struct ath10k_hw_params {bool rri_on_ddr,shadow_reg_support;};
struct ath10k {unsigned long dev_flags;struct ath10k_hw_params hw_params;const struct ath10k_hw_values *hw_values;};
struct ath10k_ce {unsigned ce_lock;};
'''
for name in ['ce_desc_64','ath10k_ce_ring','ath10k_ce_pipe']:ce_source+=struct_source(ce_h,name)+'\n'
lines=iter(ce_h.splitlines())
for line in lines:
    if re.match(r'^#define (?:CE_SEND_FLAG_\w+|CE_DESC_FLAGS_\w+|CE_WCN3990_DESC_FLAGS_\w+|CE_DESC_ADDR_\w+|CE_SRC_RING_TO_DESC_64|CE_DEST_RING_TO_DESC_64|CE_RING_DELTA|CE_RING_IDX_INCR)\b',line):
        macro=line+'\n'
        while line.rstrip().endswith(chr(92)):
            line=next(lines);macro+=line+'\n'
        ce_source+=macro
ce_source+=re.search(r'const struct ath10k_hw_values wcn3990_values = \{.*?\n\};',hw_c,re.S).group(0)+'\n'
ce_source+='''
static unsigned published_index;
static unsigned ath10k_ce_src_ring_read_index_from_ddr(struct ath10k *ar,unsigned id) {(void)ar;(void)id;return 0;}
static void ath10k_ce_shadow_src_ring_write_index_set(struct ath10k *ar,struct ath10k_ce_pipe *pipe,unsigned index) {(void)ar;(void)pipe;published_index=index;}
static void ath10k_ce_src_ring_write_index_set(struct ath10k *ar,unsigned address,unsigned index) {(void)ar;(void)address;published_index=index;}
static void ath10k_ce_dest_ring_write_index_set(struct ath10k *ar,unsigned address,unsigned index) {(void)ar;(void)address;published_index=index;}
static struct ath10k_ce *ath10k_ce_priv(struct ath10k *ar) {(void)ar;return NULL;}
'''
for name in ['_ath10k_ce_send_nolock_64','__ath10k_ce_rx_post_buf_64']:ce_source+=function_source(ce_c,name)+'\n'
write('ce-source.h',ce_source)

# snoc.c WLAN configuration tables, copied as ath10k_snoc_wlan_enable passes them.
snoc_c=(ref/'drivers/net/wireless/ath/ath10k/snoc.c').read_text()
htc_h=(ref/'drivers/net/wireless/ath/ath10k/htc.h').read_text()
qmi_h=(ref/'drivers/net/wireless/ath/ath10k/qmi.h').read_text()
snoc_source='#include <linux/compat.h>\n#define BIT(n) (1u<<(n))\n#define __cpu_to_le32(x) (x)\n#define __cpu_to_le16(x) (x)\n'
snoc_source+=htc_h[htc_h.index('enum ath10k_htc_svc_gid {'):htc_h.index('#undef SVC')]+'#undef SVC\n'
for line in ce_h.splitlines():
    if re.match(r'#define (CE_ATTR_FLAGS|CE_ATTR_DIS_INTR|PIPEDIR_\w+)\b',line):snoc_source+=line+'\n'
for name in ['ce_pipe_config','ce_service_to_pipe']:snoc_source+=struct_source(ce_h,name)+'\n'
for name in ['ath10k_tgt_pipe_cfg','ath10k_svc_pipe_cfg','ath10k_shadow_reg_cfg']:snoc_source+=struct_source(qmi_h,name)+'\n'
for line in snoc_c.splitlines():
    if re.match(r'#define WCN3990_(SRC|DST)_WR_IDX_OFFSET\b',line):snoc_source+=line+'\n'
for name in ['ath10k_shadow_reg_cfg target_shadow_reg_cfg_map','ce_pipe_config target_ce_config_wlan','ce_service_to_pipe target_service_to_ce_map_wlan']:
    snoc_source+=re.search(r'static struct '+name+r'\[\] = \{.*?\n\};',snoc_c,re.S).group(0)+'\n'
write('snoc-source.h',snoc_source)

# WMI-TLV init command: the real ath10k_wmi_tlv_op_gen_init and its host
# memory chunk writer, with the WCN3990 hw_params/firmware-feature values.
wmi_h=(ref/'drivers/net/wireless/ath/ath10k/wmi.h').read_text()
wtlv_h=(ref/'drivers/net/wireless/ath/ath10k/wmi-tlv.h').read_text()
wtlv_c=(ref/'drivers/net/wireless/ath/ath10k/wmi-tlv.c').read_text()
hw_h=(ref/'drivers/net/wireless/ath/ath10k/hw.h').read_text()
def enum_source(text,name):
    return re.search(r'enum '+name+r' \{.*?\n\};',text,re.S).group(0)
def defines(text,pattern):
    out=''
    lines=iter(text.splitlines())
    for line in lines:
        if re.match(r'#define ('+pattern+r')\b',line):
            out+=line+'\n'
            while line.rstrip().endswith(chr(92)):
                line=next(lines);out+=line+'\n'
    return out
wmi_source='''#include <linux/compat.h>
#include <stdbool.h>
typedef uint64_t dma_addr_t;
#define BIT(n) (1u<<(n))
#define __cpu_to_le32(x) (x)
#define __cpu_to_le16(x) (x)
#define upper_32_bits(x) ((uint32_t)((uint64_t)(x)>>32))
#define test_bit(n,p) ((((const unsigned long *)(p))[(n)/(8*sizeof(unsigned long))]>>((n)%(8*sizeof(unsigned long))))&1)
#define ath10k_dbg(...) do{}while(0)
#define ERR_PTR(n) ((void *)(intptr_t)(n))
'''
wmi_source+=defines(wmi_h,r'WMI_CMD_HDR_CMD_ID_MASK|NUM_UNITS_IS_NUM_\w+|WMI_MAX_MEM_REQS')
wmi_source+=defines(wtlv_h,r'WMI_TLV_CMD|WMI_TLV_EV|WMI_RSRC_CFG_FLAG_TX_ACK_RSSI|WMI_TLV_FLAG_MGMT_BUNDLE_TX_COMPL')
wmi_source+=defines(wtlv_c,r'WMI_TLV_ABI_VER\w*')
wmi_source+=defines(hw_h,r'TARGET_TLV_\w+|TARGET_HL_TLV_\w+')
wmi_source+=enum_source(hw_h,'ath10k_hw_txrx_mode')+'\n'
wmi_source+=enum_source(wmi_h,'wmi_service')+'\n'
for name in ['wmi_tlv_grp_id','wmi_tlv_cmd_id','wmi_tlv_event_id','wmi_tlv_tag','wmi_tlv_service']:
    wmi_source+=enum_source(wtlv_h,name)+'\n'
for name in ['wmi_mac_addr','wlan_host_mem_req','hal_reg_capabilities']:wmi_source+=struct_source(wmi_h,name)+'\n'
for name in ['wmi_tlv','wmi_tlv_abi_version','wmi_tlv_hw_bd_info','wmi_tlv_svc_rdy_ev','wmi_tlv_rdy_ev','wmi_tlv_init_cmd','wmi_tlv_resource_config','host_memory_chunk_tlv']:
    wmi_source+=struct_source(wtlv_h,name)+'\n'
wmi_source+='''
struct sk_buff {unsigned char *data;unsigned len;};
struct ath10k_mem_chunk {void *vaddr;dma_addr_t paddr;u32 len;u32 req_id;};
struct ath10k {
    struct {u32 num_mem_chunks;struct ath10k_mem_chunk mem_chunks[WMI_MAX_MEM_REQS];unsigned long svc_map[8];int rx_decap_mode;} wmi;
    struct {u32 num_peers,ast_skid_limit,num_wds_entries;} hw_params;
    struct {u32 max_num_pending_tx;} htt;
    struct {u32 max_num_patterns;} wow;
};
static struct sk_buff *ath10k_wmi_alloc_skb(struct ath10k *ar,u32 len){
    (void)ar;u32 round_len=(len+3)&~3u;struct sk_buff *skb=calloc(1,sizeof(*skb));
    skb->data=calloc(1,round_len);skb->len=round_len;return skb;}
'''
wmi_source+=function_source(wtlv_c,'ath10k_wmi_tlv_put_host_mem_chunks')+'\n'
wmi_source+=function_source(wtlv_c,'ath10k_wmi_tlv_op_gen_init')+'\n'
write('wmi-source.h',wmi_source)

# Scan start-up commands: the real TLV generators for regdomain, channel list,
# vdev create and start scan, with ath10k_wmi_start_scan_init/put helpers.
wmi_c=(ref/'drivers/net/wireless/ath/ath10k/wmi.c').read_text()
core_h=(ref/'drivers/net/wireless/ath/ath10k/core.h').read_text()
scan_source='''#include <linux/compat.h>
#include <stdbool.h>
typedef uint64_t dma_addr_t;
#define BIT(n) (1u<<(n))
#define __cpu_to_le32(x) (x)
#define __cpu_to_le16(x) (x)
#define ARRAY_SIZE(a) (sizeof(a)/sizeof((a)[0]))
#define roundup(x,y) ((((x)+((y)-1))/(y))*(y))
#define ath10k_dbg(...) do{}while(0)
#define ERR_PTR(n) ((void *)(intptr_t)(n))
#define ETH_ALEN 6
#define IEEE80211_CHAN_RADAR (1<<3)
static void ether_addr_copy(u8 *d,const u8 *s){memcpy(d,s,6);}
'''
scan_source+=defines(wmi_h,r'WMI_HOST_SCAN_\w+|WLAN_SCAN_PARAMS_\w+|WMI_SCAN_FLAG_PASSIVE|WMI_SCAN_CHAN_STAT_EVENT|WMI_SCAN_FILTER_PROBE_REQ|WMI_CHAN_FLAG_\w+')
scan_source+=defines(wtlv_h,r'WMI_TLV_CMD|WMI_TLV_EV|WMI_TLV_MGMT_RX_NUM_RSSI')
scan_source+=defines(core_h,r'ATH10K_SCAN_ID|ATH10K_DEFAULT_NOISE_FLOOR')
for name in ['wmi_phy_mode','wmi_scan_event_type','wmi_scan_priority','wmi_vdev_type','wmi_vdev_subtype']:
    scan_source+=enum_source(wmi_h,name)+'\n'
scan_source+=defines(wmi_h,r'WMI_MAX_SPATIAL_STREAM')
htt_h=(ref/'drivers/net/wireless/ath/ath10k/htt.h').read_text()
for name in ['htt_h2t_msg_type','htt_tlv_t2h_msg_type']:
    scan_source+=enum_source(htt_h,name)+'\n'
for name in ['wmi_tlv_pdev_param','wmi_tlv_service']:
    scan_source+=enum_source(wtlv_h,name)+'\n'
for name in ['wmi_tlv_grp_id','wmi_tlv_cmd_id','wmi_tlv_event_id','wmi_tlv_tag']:
    scan_source+=enum_source(wtlv_h,name)+'\n'
for name in ['wmi_mac_addr','wmi_ssid_arg','wmi_bssid_arg','wmi_start_scan_arg','wmi_start_scan_common','wmi_ssid','wmi_channel','wmi_channel_arg','wmi_scan_chan_list_arg','wmi_vdev_create_cmd','wmi_scan_event']:
    scan_source+=struct_source(wmi_h,name)+'\n'
for name in ['wmi_tlv','wmi_tlv_start_scan_cmd','wmi_tlv_scan_chan_list_cmd','wmi_tlv_pdev_set_rd_cmd','wmi_tlv_mgmt_rx_ev','wmi_tlv_pdev_set_param_cmd','wmi_tlv_chan_info_event']:
    scan_source+=struct_source(wtlv_h,name)+'\n'
scan_source+='''
struct sk_buff {unsigned char *data;unsigned len;};
struct ieee80211_channel {u32 flags;};
struct wiphy {int unused;};
struct ieee80211_hw {struct wiphy *wiphy;};
struct ath10k {struct ieee80211_hw *hw;};
static struct ieee80211_channel *ieee80211_get_channel(struct wiphy *w,int f){(void)w;(void)f;return NULL;}
enum wmi_dfs_region {WMI_UNINIT_DFS_DOMAIN=0};
static struct sk_buff *ath10k_wmi_alloc_skb(struct ath10k *ar,u32 len){
    (void)ar;u32 round_len=(len+3)&~3u;struct sk_buff *skb=calloc(1,sizeof(*skb));
    skb->data=calloc(1,round_len);skb->len=round_len;return skb;}
'''
def definition(text,name):
    # The definition (not a prototype or call): optional return-type line, then
    # name(...) and an opening brace; braces matched to the end.
    m=re.search(r'^(?:[A-Za-z_][^\n;{}()]*\n)?[A-Za-z_][^\n;{}]*?\b'+name+r'\([^;{}]*?\)\s*\{',text,re.M)
    depth=1;end=m.end()
    while depth:
        depth+=(text[end]=='{')-(text[end]=='}');end+=1
    body=text[m.start():end]
    return body if body.startswith('static') else 'static '+body
for name in ['ath10k_wmi_start_scan_verify','ath10k_wmi_put_start_scan_common','ath10k_wmi_start_scan_init','ath10k_wmi_put_wmi_channel']:
    scan_source+=definition(wmi_c,name)+'\n'
for name in ['ath10k_wmi_tlv_op_gen_pdev_set_rd','ath10k_wmi_tlv_op_gen_pdev_set_param','ath10k_wmi_tlv_op_gen_scan_chan_list','ath10k_wmi_tlv_op_gen_vdev_create','ath10k_wmi_tlv_op_gen_start_scan']:
    scan_source+=function_source(wtlv_c,name)+'\n'
write('scan-source.h',scan_source)
# Station bring-up to association (ath10k_add_interface vdev params,
# ath10k_vdev_start_restart, ath10k_sta_state peer create, WMI management TX):
# the real wmi-tlv.c generators over scan-source.h.
sta_source='#include "scan-source.h"\n#define __cpu_to_le64(x) (x)\n#define WARN_ON(x) (x)\n#define WARN_ON_ONCE(x) (x)\n'
sta_source+=defines(wmi_h,r'WMI_VDEV_START_HIDDEN_SSID|WMI_VDEV_START_PMF_ENABLED')
sta_source+=defines(wtlv_h,r'WMI_TLV_MGMT_TX_FRAME_MAX_LEN')
sta_source+=enum_source(wtlv_h,'wmi_tlv_vdev_param')+'\n'
sta_source+=enum_source(wmi_h,'wmi_peer_type')+'\n'
for name in ['wmi_vdev_start_request_arg','wmi_vdev_set_param_cmd','wmi_vdev_start_response_event']:
    sta_source+=struct_source(wmi_h,name)+'\n'
for name in ['wmi_tlv_vdev_start_cmd','wmi_tlv_peer_create_cmd','wmi_tlv_mgmt_tx_cmd','wmi_tlv_mgmt_tx_compl_ev']:
    sta_source+=struct_source(wtlv_h,name)+'\n'
sta_source+=struct_source(htt_h,'htt_rx_peer_map')+'\n'
sta_source+='''
#define IEEE80211_CCMP_MIC_LEN 8
#define min_t(t,a,b) ((t)(a)<(t)(b)?(t)(a):(t)(b))
#define round_up(x,y) ((((x)+((y)-1))/(y))*(y))
struct ieee80211_vif {char drv_priv[16];};
struct ath10k_vif {u32 vdev_id;};
struct ath10k_skb_cb {struct ieee80211_vif *vif; int msdu_id;};
struct ieee80211_hdr {u16 frame_control;};
#define ATH10K_SKB_CB(skb) ((struct ath10k_skb_cb *)(skb)->cb)
static bool ieee80211_is_mgmt(u16 fc){return (fc&0xc)==0;}
static bool ieee80211_is_nullfunc(u16 fc){return (fc&0xfc)==0x48;}
static bool ieee80211_is_qos_nullfunc(u16 fc){return (fc&0xfc)==0xc8;}
static bool ieee80211_is_action(u16 fc){return (fc&0xfc)==0xd0;}
static bool ieee80211_is_deauth(u16 fc){return (fc&0xfc)==0xc0;}
static bool ieee80211_is_disassoc(u16 fc){return (fc&0xfc)==0xa0;}
static bool ieee80211_has_protected(u16 fc){return fc&0x4000;}
struct sta_skb {unsigned char *data;unsigned len;char cb[64];};
static void *skb_put_sta(struct sta_skb *s,unsigned n){void *p=s->data+s->len;s->len+=n;return p;}
static int sta_next_desc;
static int ath10k_wmi_mgmt_tx_alloc_msdu_id(struct ath10k *ar,void *msdu,dma_addr_t paddr){(void)ar;(void)msdu;(void)paddr;return sta_next_desc;}
static void dev_kfree_skb(struct sk_buff *s){(void)s;}
'''
for name in ['ath10k_wmi_tlv_op_gen_vdev_start','ath10k_wmi_tlv_op_gen_vdev_set_param','ath10k_wmi_tlv_op_gen_peer_create']:
    sta_source+=function_source(wtlv_c,name)+'\n'
# The management TX generator takes the frame skb; it only uses data, len,
# the control block and skb_put, so a frame buffer type stands in for it.
mgmt=function_source(wtlv_c,'ath10k_wmi_tlv_op_gen_mgmt_tx_send')
mgmt=mgmt.replace('struct sk_buff *msdu','struct sta_skb *msdu',1).replace('skb_put(msdu,','skb_put_sta(msdu,')
sta_source+=mgmt+'\n'
# Association to keys: peer assoc, vdev up, peer authorize and key install
# (ath10k_bss_assoc, ath10k_station_authorize, ath10k_send_key).
sta_source+=defines(wmi_h,r'MAX_SUPPORTED_RATES|WMI_KEY_PAIRWISE|WMI_KEY_GROUP|WMI_KEY_TX_USAGE')
sta_source+=enum_source(wmi_h,'wmi_cipher_suites')+'\n'
sta_source+=enum_source(wmi_h,'wmi_tlv_cipher_suites')+'\n'
sta_source+=enum_source(wtlv_h,'wmi_tlv_peer_param')+'\nenum wmi_peer_param {WMI_PEER_PARAM_UNUSED};\n'
sta_source+=enum_source(wtlv_h,'wmi_tlv_peer_flags')+'\n'
for name in ['wmi_rate_set_arg','wmi_vht_rate_set','wmi_vht_rate_set_arg','wmi_peer_assoc_complete_arg','wmi_vdev_up_cmd','wmi_peer_set_param_cmd','wmi_key_seq_counter','wmi_vdev_install_key_cmd','wmi_vdev_install_key_arg']:
    sta_source+=struct_source(wmi_h,name)+'\n'
sta_source+=struct_source(wtlv_h,'wmi_tlv_peer_assoc_cmd')+'\n'
sta_source+='static const u8 sta_key_cipher[] = {[WMI_CIPHER_NONE] = WMI_TLV_CIPHER_NONE, [WMI_CIPHER_AES_CCM] = WMI_TLV_CIPHER_AES_CCM};\n'
for name in ['ath10k_wmi_tlv_op_gen_peer_assoc','ath10k_wmi_tlv_op_gen_vdev_up','ath10k_wmi_tlv_op_gen_peer_set_param','ath10k_wmi_tlv_op_gen_vdev_install_key']:
    sta_source+=function_source(wtlv_c,name).replace('ar->wmi_key_cipher','sta_key_cipher')+'\n'
# STA powersave as ath10k_add_interface / ath10k_mac_vif_setup_ps send it.
for name in ['wmi_sta_ps_mode','wmi_sta_ps_param_rx_wake_policy','wmi_sta_ps_param_tx_wake_threshold','wmi_sta_ps_param_pspoll_count','wmi_sta_powersave_param']:
    sta_source+=enum_source(wmi_h,name)+'\n'
for name in ['wmi_sta_powersave_mode_cmd','wmi_sta_powersave_param_cmd']:
    sta_source+=struct_source(wmi_h,name)+'\n'
for name in ['ath10k_wmi_tlv_op_gen_set_psmode','ath10k_wmi_tlv_op_gen_set_sta_ps']:
    sta_source+=function_source(wtlv_c,name)+'\n'
write('sta-source.h',sta_source)
# ath regulatory tables (regd_common.h), as ath_regd_init reads them.
athdir=ref/'drivers/net/wireless/ath'
regd_h=(athdir/'regd.h').read_text()
regd_common=(athdir/'regd_common.h').read_text()
ath_h=(athdir/'ath.h').read_text()
regd_source='#include <linux/compat.h>\n'
regd_source+=defines(regd_h,r'NO_CTL|SD_NO_CTL|CTRY_DEFAULT|CTRY_DEBUG|COUNTRY_ERD_FLAG|WORLDWIDE_ROAMING_FLAG|WORLD_SKU_MASK|WORLD_SKU_PREFIX')
regd_source+=enum_source(regd_h,'ctl_group')+'\n'+struct_source(regd_h,'country_code_to_enum_rd')+'\n'
regd_source+=enum_source(regd_h,'CountryCode')+'\n'
regd_source+=struct_source(ath_h,'reg_dmn_pair_mapping')+'\n'
regd_source+=regd_common[regd_common.index('enum EnumRd {'):regd_common.rindex('#endif')]
write('regd-source.h',regd_source)
# HTT set-up after the version exchange (ath10k_htt_setup on 64-bit targets):
# the real frag-desc bank, RX ring and aggregation generators, the WCN3990
# rx descriptor (htt_rx_desc_v2 over rx_desc.h) and its offsets function.
htt_c=(ref/'drivers/net/wireless/ath/ath10k/htt.c').read_text()
htt_tx_c=(ref/'drivers/net/wireless/ath/ath10k/htt_tx.c').read_text()
rx_desc_h=(ref/'drivers/net/wireless/ath/ath10k/rx_desc.h').read_text()
htt_source='''#include <linux/compat.h>
#include <stdbool.h>
#include <stddef.h>
typedef uint64_t dma_addr_t;
#define BIT(n) (1u<<(n))
#define GENMASK(h,l) (((~0u)<<(l))&((~0u)>>(31-(h))))
#define __cpu_to_le64(x) (x)
#define __cpu_to_le32(x) (x)
#define __cpu_to_le16(x) (x)
#define cpu_to_le32(x) (x)
#define cpu_to_le16(x) (x)
#define __le32_to_cpu(x) (x)
#define BUILD_BUG_ON(x)
#define IS_ALIGNED(x,a) (((x)&((a)-1))==0)
#define SM(v,f) (((v) << f##_LSB)&f##_MASK)
#define ath10k_dbg(...) do{}while(0)
#define ath10k_warn(...) do{}while(0)
#define container_of(p,t,m) ((t *)((char *)(p)-offsetof(t,m)))
#define DECLARE_FLEX_ARRAY(t,n) struct { struct {} __empty_##n; t n[]; }
'''
htt_source+=rx_desc_h[rx_desc_h.index('enum rx_attention_flags'):rx_desc_h.rindex('#endif')]
htt_source+=defines(htt_h,r'RX_HTT_HDR_STATUS_LEN|HTT_FRAG_DESC_BANK_MAX|HTT_FRAG_DESC_BANK_CFG_INFO_\w+|HTT_TX_Q_STATE_\w+|HTT_RX_BUF_SIZE|HTT_RX_RING_SIZE\w*|HTT_RX_RING_FILL_LEVEL\w*|HTT_LOG2_MAX_CACHE_LINE_SIZE|HTT_MAX_CACHE_LINE_SIZE_MASK|HTT_RX_DESC_ALIGN|HTT_RX_IN_ORD_IND_INFO_\w+|HTT_DATA_TX_DESC_FLAGS\w+|HTT_INVALID_PEERID')
for name in ['htt_h2t_msg_type','htt_q_depth_type','htt_rx_ring_flags','htt_data_tx_desc_flags0','htt_data_tx_desc_flags1','htt_data_tx_ext_tid']:
    htt_source+=enum_source(htt_h,name)+'\n'
for name in ['htt_data_tx_desc_64','htt_cmd_hdr','htt_data_tx_desc_frag','htt_msdu_ext_desc_64','htt_rx_ring_setup_hdr','htt_rx_ring_rx_desc_offsets','htt_rx_ring_setup_ring64','htt_rx_ring_setup_64','htt_frag_desc_bank_id','htt_q_state_conf','htt_frag_desc_bank_cfg64','htt_aggr_conf_v2','htt_rx_desc','htt_rx_desc_v2','htt_rx_in_ord_msdu_desc_ext']:
    htt_source+=struct_source(htt_h,name)+'\n'
htt_source+='''
struct htt_cmd {struct htt_cmd_hdr hdr; union {struct htt_rx_ring_setup_64 rx_setup_64; struct htt_frag_desc_bank_cfg64 frag_desc_bank_cfg64; struct htt_aggr_conf_v2 aggr_conf_v2;} __packed;} __packed;
struct sk_buff {unsigned char *data;unsigned len;};
struct htt_rx_ring_rx_desc_offsets;
struct ath10k_htt_rx_desc_ops {size_t rx_desc_size; void (*rx_desc_get_offsets)(struct htt_rx_ring_rx_desc_offsets *);};
struct ath10k_hw_params {bool continuous_frag_desc; const struct ath10k_htt_rx_desc_ops *rx_desc_ops;};
struct ath10k {int htc; struct ath10k_hw_params hw_params; struct {struct {unsigned long fw_features[1];} fw_file;} *running_fw; struct ath10k_htt *htt;};
struct ath10k_htt {struct ath10k *ar; int eid; u32 max_num_pending_tx;
    struct {dma_addr_t paddr;} frag_desc;
    struct {int type; dma_addr_t paddr; u16 num_peers, num_tids;} tx_q_state;
    struct {struct {u32 *vaddr; dma_addr_t paddr;} alloc_idx; dma_addr_t base_paddr; int size;} rx_ring;};
#define test_bit(n,p) 0
#define ATH10K_FW_FEATURE_PEER_FLOW_CONTROL 0
static struct sk_buff *htt_last;
static struct sk_buff *ath10k_htc_alloc_skb(struct ath10k *ar,int size){(void)ar;struct sk_buff *s=calloc(1,sizeof(*s));s->data=calloc(1,size+64);return s;}
static void skb_put(struct sk_buff *s,int n){s->len+=n;}
static int ath10k_htc_send(void *htc,int eid,struct sk_buff *s){(void)htc;(void)eid;htt_last=s;return 0;}
static void dev_kfree_skb_any(struct sk_buff *s){(void)s;}
static void ath10k_htt_rx_desc_get_offsets(struct ath10k_hw_params *hw, struct htt_rx_ring_rx_desc_offsets *off){hw->rx_desc_ops->rx_desc_get_offsets(off);}
'''
htt_source+=definition(htt_c,'ath10k_rx_desc_wcn3990_get_offsets')+'\n'
for name in ['ath10k_htt_send_frag_desc_bank_cfg_64','ath10k_htt_fill_rx_desc_offset_64','ath10k_htt_send_rx_ring_cfg_64','ath10k_htt_h2t_aggr_cfg_msg_v2']:
    htt_source+=definition(htt_tx_c,name)+'\n'
# wcn3990 hw_params: rx ring fill level HTT_RX_RING_FILL_LEVEL_DUAL_MAC (size - 1),
# which htt_fixture.c uses as the alloc index after the refill.
core_c=(ref/'drivers/net/wireless/ath/ath10k/core.c').read_text()
wcn=core_c[core_c.index('.id = WCN3990_HW_1_0_DEV_VERSION'):]
wcn=wcn[:wcn.index('\n\t},')]
if '.rx_ring_fill_level = HTT_RX_RING_FILL_LEVEL_DUAL_MAC,' not in wcn:raise ValueError('wcn3990 rx_ring_fill_level')
write('htt-source.h',htt_source)
ath=ref/'drivers/net/wireless/ath/ath10k'
command=['cc','-std=gnu11','-O2','-I',str(shim),'-I',str(ath),str(ref/'drivers/soc/qcom/qmi_encdec.c'),str(ath/'qmi_wlfw_v01.c'),str(HERE/'source_fixture.c'),str(HERE/'transport_fixture.c'),str(HERE/'ce_fixture.c'),str(HERE/'snoc_fixture.c'),str(HERE/'wmi_fixture.c'),str(HERE/'scan_fixture.c'),str(HERE/'regd_fixture.c'),str(HERE/'htt_fixture.c'),str(HERE/'sta_fixture.c'),'-o',str(out/'source-fixture')]
subprocess.run(command,check=True)
with (out/'vectors.txt').open('w') as f:subprocess.run([str(out/'source-fixture')],stdout=f,check=True)
print(out/'vectors.txt')
