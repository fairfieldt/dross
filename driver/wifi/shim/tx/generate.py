#!/usr/bin/env python3
"""Host-only independent descriptor oracle from unchanged upstream tx.c."""
from pathlib import Path
import re
import sys
root=Path(__file__).resolve().parents[2]
source=(root/'linux/tx.c').read_text()
header=(root/'linux/tx.h').read_text()
start=source.index('void rtw_tx_fill_tx_desc(')
end=source.index('EXPORT_SYMBOL(rtw_tx_fill_tx_desc);',start)
function=source[start:end]
macros='\n'.join(line for line in header.splitlines() if line.startswith('#define RTW_TX_DESC_W'))
bridge=r'''
#include <stdint.h>
#include <stdbool.h>
typedef uint8_t u8; typedef uint32_t u32; typedef uint32_t __le32;
#define BIT(n) (1U<<(n))
#define GENMASK(h,l) ((~0U<<(l))&(~0U>>(31-(h))))
#define le32_encode_bits(v,m) (((u32)(v)<<__builtin_ctz(m))&(m))
#define TX_DESC_QSEL_HIGH 17
#define DESC_RATE24M 8
struct rtw_tx_desc {u32 w0,w1,w2,w3,w4,w5,w6,w7,w8,w9;};
struct rtw_tx_pkt_info {
 u32 tx_pkt_size,offset,bmc,ls,dis_qselseq,mac_id,qsel,rate_id,sec_type,pkt_offset;
 u32 ampdu_en,report,ampdu_density,bt_null,hw_ssn_sel,use_rate,dis_rate_fallback;
 u32 rts,nav_use_hdr,ampdu_factor,rate,short_gi,bw,ldpc,stbc,sn,en_hwseq,seq,tim_offset;
};
struct chip {bool old_datarate_fb_limit;};
struct rtw_dev {const struct chip *chip;};
struct sk_buff {void *data;};
'''
entry=r'''
void deck_tx_descriptor_oracle(u8 *out, uint16_t size, u8 multicast) {
 for (u32 i=0;i<48;i++)out[i]=0;
 const struct chip chip={0};
 struct rtw_dev device={.chip=&chip};
 struct sk_buff skb={.data=out};
 struct rtw_tx_pkt_info info={.tx_pkt_size=size,.offset=48,.bmc=multicast,
 .ls=1,.dis_qselseq=1,.qsel=18,.rate_id=7,.use_rate=1,
 .dis_rate_fallback=1,.rate=4,.en_hwseq=1};
 rtw_tx_fill_tx_desc(&device,&info,&skb);
}
'''
Path(sys.argv[1]).write_text(bridge+'\n'+macros+'\n#line '+str(source[:start].count('\n')+1)+' "linux/tx.c"\n'+function+'\n'+entry)
