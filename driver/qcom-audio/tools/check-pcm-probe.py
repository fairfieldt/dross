#!/usr/bin/env python3
"""Compile pinned original APR C layouts; compare every fixed Rust PCM TX/RX step.
Native ownership, transport and amp effects are not implemented or exercised.
"""
import argparse, hashlib, json, re, subprocess
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--reference',type=Path,required=True);p.add_argument('--apr-header',type=Path,required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args();a.out.mkdir(parents=True,exist_ok=True)
root=Path(__file__).resolve().parents[3];module=root/'driver/qcom-audio/src/pcm_probe.rs'
pins=json.loads((root/'driver/qcom-audio/PROVENANCE.json').read_text())['r11']['files'];pins={f['path']:f['sha256']for f in pins}
f=a.reference/'include/dsp/apr_audio-v2.h';h=a.apr_header
assert hashlib.sha256(f.read_bytes()).hexdigest()==pins['include/dsp/apr_audio-v2.h']
assert hashlib.sha256(h.read_bytes()).hexdigest()==pins['include/ipc/apr.h']
text=f.read_text();flat=re.sub(r'\\\n\s*',' ',text)
# These checked, pinned source branches explain the non-generic completion policy.
asm=a.reference/'dsp/q6asm.c';adm=a.reference/'dsp/q6adm.c'
assert hashlib.sha256(asm.read_bytes()).hexdigest()=='c7886a09955e4494b3a5a20abf7c394327f118b520438607a8ad71b7dc1f8fc9'
assert hashlib.sha256(adm.read_bytes()).hexdigest()=='7e9da345d33786cf23ee8067e70dfe116c6aa55c2f4e69cf0dd7a298c4a51d37'
asmtext=asm.read_text();admtext=adm.read_text()
assert re.search(r'case CMD_EOS:.*?hdr.opcode = ASM_DATA_CMD_EOS;\s*atomic_set\(&ac->cmd_state, 0\)',asmtext,re.S)
assert re.search(r'case ASM_DATA_EVENT_EOS:\s*case ASM_DATA_EVENT_RENDERED_EOS:',asmtext)
assert 'data->opcode != ASM_DATA_EVENT_RENDERED_EOS' in asmtext
assert 'open->copp_id == INVALID_COPP_ID' in admtext
assert '0 <= copp_id < ADM_MAX_COPPS' in text
assert re.search(r'#define\s+ADM_MAX_COPPS\s+5',text)

def definition(s,name):
 m=re.search(r'(?m)^struct '+re.escape(name)+r'\s*\{.*?\}\s*(?:__packed)?;',s,re.S)
 if not m:raise RuntimeError(name)
 return m[0]
names=['afe_svc_cmd_set_param','afe_svc_param_data','afe_clk_set','afe_port_cmd_set_param_v2','afe_port_param_data_v2','afe_param_id_i2s_cfg','afe_port_cmd_device_start','afe_port_cmd_device_stop','avs_cmd_shared_mem_map_regions','avs_shared_map_region_payload','avs_cmd_shared_mem_unmap_regions','asm_stream_cmd_open_write_v3','asm_data_cmd_media_fmt_update_v2','asm_multi_channel_pcm_fmt_blk_v4','asm_multi_channel_pcm_fmt_blk_param_v4','adm_cmd_device_open_v5','adm_cmd_matrix_map_routings_v5','adm_session_map_node_v5','asm_session_cmd_run_v2','asm_data_cmd_write_v2','asm_data_event_write_done_v2','adm_cmd_rsp_device_open_v5']
src='#include <stdint.h>\n#include <stdio.h>\n#include <string.h>\n#include <math.h>\ntypedef uint8_t u8; typedef uint16_t u16; typedef uint32_t u32;\n#define __packed __attribute__((packed))\n'+definition(h.read_text(),'apr_hdr')+'\n'+'\n'.join(definition(text,n)for n in names)+'\n'
codes=['AFE_SVC_CMD_SET_PARAM','AFE_MODULE_CLOCK_SET','AFE_PARAM_ID_CLOCK_SET','AFE_PORT_CMD_SET_PARAM_V2','AFE_MODULE_AUDIO_DEV_INTERFACE','AFE_PARAM_ID_I2S_CONFIG','AFE_PORT_CMD_DEVICE_START','AFE_PORT_CMD_DEVICE_STOP','ASM_CMD_SHARED_MEM_MAP_REGIONS','ASM_CMD_SHARED_MEM_UNMAP_REGIONS','ASM_STREAM_CMD_OPEN_WRITE_V3','ASM_ULTRA_LOW_LATENCY_STREAM_SESSION','ASM_STREAM_POSTPROCOPO_ID_NONE','ASM_MEDIA_FMT_MULTI_CHANNEL_PCM_V4','ASM_DATA_CMD_MEDIA_FMT_UPDATE_V2','ADM_CMD_DEVICE_OPEN_V5','ADM_ULTRA_LOW_LATENCY_DEVICE_SESSION','NULL_COPP_TOPOLOGY','ADM_CMD_MATRIX_MAP_ROUTINGS_V5','ASM_SESSION_CMD_RUN_V2','ASM_DATA_CMD_WRITE_V2','ASM_DATA_CMD_EOS','ASM_STREAM_CMD_CLOSE','ADM_CMD_DEVICE_CLOSE_V5','ASM_CMDRSP_SHARED_MEM_MAP_REGIONS','ADM_CMDRSP_DEVICE_OPEN_V5','ASM_DATA_EVENT_WRITE_DONE_V2','ASM_DATA_EVENT_RENDERED_EOS']
for name in codes:
 m=re.search(r'(?m)^#define\s+'+name+r'\s+[^\n]+',flat);assert m,name;src+=m[0]+'\n'
src+=r'''
struct clock {struct apr_hdr hdr;struct afe_svc_cmd_set_param param;struct afe_svc_param_data data;struct afe_clk_set cfg;}__packed;
struct i2s {struct apr_hdr hdr;struct afe_port_cmd_set_param_v2 param;struct afe_port_param_data_v2 data;struct afe_param_id_i2s_cfg cfg;}__packed;
struct map {struct avs_cmd_shared_mem_map_regions map;struct avs_shared_map_region_payload region;}__packed;
struct route {struct adm_cmd_matrix_map_routings_v5 route;struct adm_session_map_node_v5 node;uint16_t copp,pad;}__packed;
static void hex(const char*type,const char*name,const void*p,size_t n){printf("%s|%s|",type,name);for(size_t i=0;i<n;++i)printf("%02x",((const unsigned char*)p)[i]);puts("");}
static void header(void*dst,size_t size,unsigned svc,unsigned port,unsigned dest,unsigned token,unsigned op){struct apr_hdr value={0};struct apr_hdr*h=&value;h->hdr_field=0x250;h->pkt_size=size;h->src_svc=svc;h->src_domain=5;h->src_port=port;h->dest_svc=svc;h->dest_domain=4;h->dest_port=dest;h->token=token;h->opcode=op;memcpy(dst,h,sizeof(*h));}
static void response(void*dst,const void*src,unsigned kind,unsigned opcode,size_t bytes){struct apr_hdr req,out;memcpy(&req,src,sizeof(req));out=req;out.hdr_field=0x50|(kind<<8);out.pkt_size=bytes;out.src_port=req.dest_port;out.dest_port=req.src_port;out.src_domain=4;out.dest_domain=5;out.opcode=opcode;memcpy(dst,&out,sizeof(out));}
static void basic(const char*name,const void*src){struct apr_hdr h;memcpy(&h,src,sizeof(h));struct{struct apr_hdr h;u32 op,status;}__packed r={0};response(&r.h,&h,1,0x110e8,sizeof(r));r.op=h.opcode;hex("RX",name,&r,sizeof(r));}
int main(int argc,char**argv){if(argc!=2)return 1;
 struct clock clk={0};header(&clk.hdr,sizeof(clk),4,0,0,101,AFE_SVC_CMD_SET_PARAM);clk.param.payload_size=sizeof(clk.data)+sizeof(clk.cfg);clk.data.module_id=AFE_MODULE_CLOCK_SET;clk.data.param_id=AFE_PARAM_ID_CLOCK_SET;clk.data.param_size=sizeof(clk.cfg);clk.cfg.clk_set_minor_version=1;clk.cfg.clk_id=0x106;clk.cfg.clk_freq_in_hz=1536000;clk.cfg.enable=1;hex("TX","ClockOn",&clk,sizeof(clk));basic("ClockOn",&clk.hdr);
 struct i2s cfg={0};header(&cfg.hdr,sizeof(cfg),4,0,0,102,AFE_PORT_CMD_SET_PARAM_V2);cfg.param.port_id=0x1006;cfg.param.payload_size=sizeof(cfg.data)+sizeof(cfg.cfg);cfg.data.module_id=AFE_MODULE_AUDIO_DEV_INTERFACE;cfg.data.param_id=AFE_PARAM_ID_I2S_CONFIG;cfg.data.param_size=sizeof(cfg.cfg);cfg.cfg.i2s_cfg_minor_version=1;cfg.cfg.bit_width=16;cfg.cfg.channel_mode=2;cfg.cfg.mono_stereo=1;cfg.cfg.ws_src=1;cfg.cfg.sample_rate=48000;hex("TX","I2sConfig",&cfg,sizeof(cfg));basic("I2sConfig",&cfg.hdr);
 struct afe_port_cmd_device_start start={0};header(&start.hdr,sizeof(start),4,0,0,103,AFE_PORT_CMD_DEVICE_START);start.port_id=0x1006;hex("TX","AfeStart",&start,sizeof(start));basic("AfeStart",&start.hdr);
 struct map map={0};header(&map.map.hdr,sizeof(map),7,0,0,104,ASM_CMD_SHARED_MEM_MAP_REGIONS);map.map.mem_pool_id=3;map.map.num_regions=1;map.region.shm_addr_lsw=0x12345000;map.region.shm_addr_msw=1;map.region.mem_size_bytes=20480;hex("TX","Map",&map,sizeof(map));struct{struct apr_hdr h;u32 map;}__packed mr={0};response(&mr.h,&map.map.hdr,1,ASM_CMDRSP_SHARED_MEM_MAP_REGIONS,sizeof(mr));mr.map=0x76543210;hex("RX","Map",&mr,sizeof(mr));
 struct asm_stream_cmd_open_write_v3 open={0};header(&open.hdr,sizeof(open),7,0x101,0x101,105,ASM_STREAM_CMD_OPEN_WRITE_V3);open.mode_flags=ASM_ULTRA_LOW_LATENCY_STREAM_SESSION;open.bits_per_sample=16;open.postprocopo_id=ASM_STREAM_POSTPROCOPO_ID_NONE;open.dec_fmt_id=ASM_MEDIA_FMT_MULTI_CHANNEL_PCM_V4;hex("TX","StreamOpen",&open,sizeof(open));basic("StreamOpen",&open.hdr);
 struct asm_multi_channel_pcm_fmt_blk_param_v4 fmt={0};header(&fmt.hdr,sizeof(fmt),7,0x101,0x101,106,ASM_DATA_CMD_MEDIA_FMT_UPDATE_V2);fmt.fmt_blk.fmt_blk_size=sizeof(fmt.param);fmt.param.num_channels=2;fmt.param.bits_per_sample=16;fmt.param.sample_rate=48000;fmt.param.is_signed=1;fmt.param.sample_word_size=16;fmt.param.channel_mapping[0]=1;fmt.param.channel_mapping[1]=2;hex("TX","MediaFormat",&fmt,sizeof(fmt));basic("MediaFormat",&fmt.hdr);
 struct adm_cmd_device_open_v5 copp={0};header(&copp.hdr,sizeof(copp),8,0x1006,0x1006,107,ADM_CMD_DEVICE_OPEN_V5);copp.flags=ADM_ULTRA_LOW_LATENCY_DEVICE_SESSION;copp.mode_of_operation=1;copp.endpoint_id_1=0x1006;copp.endpoint_id_2=0xffff;copp.topology_id=NULL_COPP_TOPOLOGY;copp.dev_num_channel=2;copp.bit_width=16;copp.sample_rate=48000;copp.dev_channel_mapping[0]=1;copp.dev_channel_mapping[1]=2;hex("TX","CoppOpen",&copp,sizeof(copp));struct{struct apr_hdr h;struct adm_cmd_rsp_device_open_v5 p;}__packed cr={0};response(&cr.h,&copp.hdr,1,ADM_CMDRSP_DEVICE_OPEN_V5,sizeof(cr));cr.p.copp_id=2;hex("RX","CoppOpen",&cr,sizeof(cr));
 struct route rt={0};header(&rt.route.hdr,sizeof(rt),8,0,0,108,ADM_CMD_MATRIX_MAP_ROUTINGS_V5);rt.route.num_sessions=1;rt.node.session_id=1;rt.node.num_copps=1;rt.copp=2;hex("TX","MatrixMap",&rt,sizeof(rt));basic("MatrixMap",&rt.route.hdr);
 struct asm_session_cmd_run_v2 run={0};header(&run.hdr,sizeof(run),7,0x101,0x101,109,ASM_SESSION_CMD_RUN_V2);hex("TX","Run",&run,sizeof(run));basic("Run",&run.hdr);
 struct asm_data_cmd_write_v2 wr={0};header(&wr.hdr,sizeof(wr),7,0x101,0x101,111,ASM_DATA_CMD_WRITE_V2);wr.buf_addr_lsw=0x12345000;wr.buf_addr_msw=1;wr.mem_map_handle=0x76543210;wr.buf_size=19200;wr.seq_id=1;wr.flags=(1u<<30)|(1u<<4);hex("TX","Write",&wr,sizeof(wr));struct{struct apr_hdr h;struct asm_data_event_write_done_v2 p;}__packed wd={0};response(&wd.h,&wr.hdr,0,ASM_DATA_EVENT_WRITE_DONE_V2,sizeof(wd));wd.p.buf_addr_lsw=wr.buf_addr_lsw;wd.p.buf_addr_msw=wr.buf_addr_msw;wd.p.mem_map_handle=wr.mem_map_handle;hex("RX","Write",&wd,sizeof(wd));
 struct apr_hdr eos;header(&eos,sizeof(eos),7,0x101,0x101,112,ASM_DATA_CMD_EOS);hex("TX","Eos",&eos,sizeof(eos));struct apr_hdr er;response(&er,&eos,0,ASM_DATA_EVENT_RENDERED_EOS,sizeof(er));er.token=0;hex("RX","Eos",&er,sizeof(er));
 struct apr_hdr sc;header(&sc,sizeof(sc),7,0x101,0x101,114,ASM_STREAM_CMD_CLOSE);hex("TX","StreamClose",&sc,sizeof(sc));basic("StreamClose",&sc);
 struct apr_hdr cc;header(&cc,sizeof(cc),8,0x1006,2,115,ADM_CMD_DEVICE_CLOSE_V5);hex("TX","CoppClose",&cc,sizeof(cc));basic("CoppClose",&cc);
 struct afe_port_cmd_device_stop stop={0};header(&stop.hdr,sizeof(stop),4,0,0,116,AFE_PORT_CMD_DEVICE_STOP);stop.port_id=0x1006;hex("TX","AfeStop",&stop,sizeof(stop));basic("AfeStop",&stop.hdr);
 clk.cfg.enable=0;clk.hdr.token=117;hex("TX","ClockOff",&clk,sizeof(clk));basic("ClockOff",&clk.hdr);
 struct avs_cmd_shared_mem_unmap_regions unmap={0};header(&unmap.hdr,sizeof(unmap),7,0,0,118,ASM_CMD_SHARED_MEM_UNMAP_REGIONS);unmap.mem_map_handle=0x76543210;hex("TX","Unmap",&unmap,sizeof(unmap));basic("Unmap",&unmap.hdr);
 FILE*f=fopen(argv[1],"wb");if(!f)return 2;for(int i=0;i<4800;++i){int env=i<4799-i?i:4799-i;if(env>480)env=480;int sample=(int)lround(32*sin(2*3.14159265358979323846*(i%48)/48))*env/480;unsigned char b[4]={(unsigned char)sample,(unsigned char)(sample>>8),(unsigned char)sample,(unsigned char)(sample>>8)};if(fwrite(b,1,4,f)!=4)return 3;}return fclose(f);}
'''
c=a.out/'oracle.c';binary=a.out/'oracle';c.write_text(src);subprocess.run(['cc','-std=c11','-Wall','-Wextra','-Werror',str(c),'-lm','-o',str(binary)],check=True)
vectors=subprocess.check_output([str(binary),str(a.out/'pcm-c.bin')],text=True);(a.out/'vectors.txt').write_text(vectors)
rust=r'''#[path=MODULE]mod p;
use p::*;
fn decode(s:&str)->Vec<u8>{s.as_bytes().chunks_exact(2).map(|c|u8::from_str_radix(core::str::from_utf8(c).unwrap(),16).unwrap()).collect()}
fn main(){let args:Vec<_>=std::env::args().collect();let records=std::fs::read_to_string(&args[1]).unwrap();let mut plan=Plan::new(7,AudioIova::new(0x12345000,MAPPING_BYTES,AUDIO_SID).unwrap(),100,0,3_000_000).unwrap();let mut now=1;let mut packets=0;while let Some(step)=plan.next(now,7).unwrap(){match &step.work{Work::Amp(_)=>{let bit=u8::from(step.stage==Stage::Unmute);plan.amplifier(step.ticket,AmpReadback{global:bit,amplifier:bit,speaker_gain:1,digital_gain:0},now,7).unwrap()},Work::Apr(packet)=>{let name=format!("{:?}",step.stage);let tx=records.lines().find(|l|l.starts_with(&format!("TX|{name}|"))).unwrap().split('|').nth(2).unwrap();assert_eq!(packet.bytes(),decode(tx),"outgoing{name}");plan.published(step.ticket,now,7).unwrap();let rx=records.lines().find(|l|l.starts_with(&format!("RX|{name}|"))).unwrap().split('|').nth(2).unwrap();assert!(plan.accept(&decode(rx),now,7).unwrap(),"response{name}");packets+=1;}}now+=1;}assert!(plan.complete());let mut pcm=vec![0;PCM_BYTES];fill_pcm(&mut pcm).unwrap();std::fs::write(&args[2],pcm).unwrap();println!("PASS {packets} exact C/Rust packet+response pairs; private map/COPP/write/EOS dependencies completed");}
'''.replace('MODULE',json.dumps(str(module)))
r=a.out/'runner.rs';runner=a.out/'runner';r.write_text(rust);subprocess.run(['rustc','--edition=2024','-Awarnings',str(r),'-o',str(runner)],check=True)
trace=subprocess.check_output([str(runner),str(a.out/'vectors.txt'),str(a.out/'pcm-rust.bin')],text=True)
cb=(a.out/'pcm-c.bin').read_bytes();rb=(a.out/'pcm-rust.bin').read_bytes();assert cb==rb and len(cb)==19200
lib=a.out/'lib.rs';lib.write_text('#![no_std]\n#[path='+json.dumps(str(module))+']pub mod pcm_probe;\n');subprocess.run(['rustc','--edition=2024','--crate-type=lib','--target','aarch64-unknown-none-softfloat','-C','panic=abort','--emit=obj',str(lib),'-o',str(a.out/'pcm-a64.o')],check=True)
report={'scope':__doc__,'result':'PASS','packets':16,'responses':16,'pcm_bytes':len(cb),'pcm_sha256':hashlib.sha256(cb).hexdigest(),'trace':trace.strip(),'source_sha256':{str(q):hashlib.sha256(q.read_bytes()).hexdigest()for q in [module,Path(__file__).resolve(),f,h,asm,adm]},'vectors_sha256':hashlib.sha256(vectors.encode()).hexdigest(),'aarch64_no_std':'PASS actual isolated module, no registration/ownership backend','hardware_operations':0};(a.out/'report.json').write_text(json.dumps(report,indent=2)+'\n');print(json.dumps(report,indent=2))
