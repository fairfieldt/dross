#!/usr/bin/env python3
"""Independently compile pinned C definitions and compare with Rust codecs.

--reference is an explicit task-owned narrow source cache, never another
checkout's target. Download identities are checked against UPSTREAM.json.
"""
import argparse, hashlib, json, pathlib, re, subprocess, sys

HERE=pathlib.Path(__file__).resolve().parent
def definition(text,name):
    match=re.search(r"\bstruct\s+"+re.escape(name)+r"\s*\{",text)
    if not match: raise ValueError(name)
    depth=1; end=match.end()
    while depth:
        if text[end]=='{': depth+=1
        elif text[end]=='}': depth-=1
        end+=1
    end=text.index(';',end)+1
    return text[match.start():end]

def macro(text,name):
    match=re.search(r"^#define\s+"+re.escape(name)+r"(?:\s|\()",text,re.M)
    if not match:raise ValueError('macro '+name)
    end=text.index('\n',match.start())
    while text[end-1]=='\\':end=text.index('\n',end+1)
    return text[match.start():end]

def main():
    if sys.byteorder!='little':raise ValueError('fixture requires a little-endian host')
    p=argparse.ArgumentParser();p.add_argument('--reference',type=pathlib.Path,required=True);p.add_argument('--output',type=pathlib.Path,required=True)
    a=p.parse_args();a.output.mkdir(parents=True,exist_ok=True)
    manifest=json.loads((HERE.parent/'UPSTREAM.json').read_text())
    source={}
    for path,item in manifest['files'].items():
        name=pathlib.PurePosixPath(path).name
        data=(a.reference/name).read_bytes()
        if hashlib.sha256(data).hexdigest()!=item['sha256']:raise ValueError('source identity '+name)
        source[name]=data.decode()
    prelude='''#include <stdint.h>\n#include <stddef.h>\n#include <arpa/inet.h>\n#define BE16 htons\n#define BE32 htonl\n#define __packed __attribute__((packed))\n#define ETH_ALEN 6\n#define ETH_FRAME_LEN 1514\n#define ETH_FCS_LEN 4\n#define IFNAMSIZ 16\n#define IEEE80211_MAX_SSID_LEN 32\n#define BIT(n) (1u << (n))\ntypedef uint8_t u8; typedef int8_t s8; typedef uint16_t __le16; typedef uint32_t __le32; typedef uint16_t __be16; typedef uint32_t __be32;\n'''
    macros={'msgbuf.c':['MSGBUF_TYPE_IOCTLPTR_REQ','MSGBUF_TYPE_IOCTL_CMPLT','BRCMF_IOCTL_REQ_PKTID'],'core.h':['BRCMF_TX_IOCTL_MAX_MSG_SIZE','BRCMF_DCMD_MAXLEN'],'fwil.h':['BRCMF_C_GET_VAR'],'fwil_types.h':['BRCMF_MCSSET_LEN','BRCMF_WSEC_MAX_SAE_PASSWORD_LEN','BRCMF_SCANTYPE_PASSIVE','DOT11_BSSTYPE_ANY'],'cfg80211.h':['WL_ESCAN_ACTION_START'],'fweh.h':['BRCMF_ABSTRACT_EVENT_BIT','BRCMF_ABSTRACT_ENUM_DEF','BRCMF_FWEH_EVENT_ENUM_DEFLIST','BRCMF_E_STATUS_FWSUP_COMPLETED'],'brcm_hw_ids.h':['BRCM_CC_4387_CHIP_ID','BRCM_PCIE_4387_DEVICE_ID']}
    prelude+='\n'.join(macro(source[file],name) for file,names in macros.items() for name in names)+'\n'
    prelude+='#define BRCMF_ENUM_DEF(id,val) BRCMF_E_##id = (val),\nenum { BRCMF_FWEH_EVENT_ENUM_DEFLIST };\n'
    groups={'msgbuf.h':['msgbuf_buf_addr'],'msgbuf.c':['msgbuf_common_hdr','msgbuf_ioctl_req_hdr','msgbuf_completion_hdr','msgbuf_ioctl_resp_hdr'],'fweh.h':['brcmf_event_msg_be'],'fwil_types.h':['brcmf_ssid_le','brcmf_scan_params_le','brcmf_scan_params_v2_le','brcmf_scan_params_v3_le','brcmf_scan_params_v4_le','brcmf_escan_params_le','brcmf_bss_info_le','brcmf_escan_result_le','brcmf_wsec_pmk_le']}
    header=prelude+'\n'.join(definition(source[file],name) for file,names in groups.items() for name in names)+'\n'
    (a.output/'upstream-layout.h').write_text(header)
    exe=a.output/'source-fixture'
    subprocess.run(['cc','-std=gnu11','-Wall','-Wextra','-Werror','-I'+str(a.output),str(HERE/'source_fixture.c'),'-o',str(exe)],check=True)
    result=subprocess.check_output([str(exe)])
    (a.output/'c-vectors.txt').write_bytes(result)
    print(result.decode().splitlines()[-1])
    print('C vector SHA256',hashlib.sha256(result).hexdigest())

if __name__=='__main__':main()
