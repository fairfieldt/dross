#!/usr/bin/env python3
"""Execute exact R11 playback/feedback mute callback with mocked boundary effects.
No phone, I2C, APR, calibration bytes or hardware operation. Success here proves
which source branches require DSM/R0; it is not speaker safety qualification.
"""
import argparse,hashlib,json,re,subprocess
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--reference',type=Path,required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args();a.out.mkdir(parents=True,exist_ok=True)
root=Path(__file__).resolve().parents[3];pins=json.loads((root/'driver/qcom-audio/PROVENANCE.json').read_text())['r11']['files'];pins={f['path']:f['sha256']for f in pins}
pins.update({'dsp/q6asm.c': 'c7886a09955e4494b3a5a20abf7c394327f118b520438607a8ad71b7dc1f8fc9', 'dsp/q6adm.c': '7e9da345d33786cf23ee8067e70dfe116c6aa55c2f4e69cf0dd7a298c4a51d37'})
files=['asoc/codecs/max/max98927.c','asoc/codecs/max/max98927.h','dsp/q6afe.c','dsp/q6asm.c','dsp/q6adm.c','include/dsp/apr_audio-v2.h'];inputs={f:hashlib.sha256((a.reference/f).read_bytes()).hexdigest()for f in files}
assert all(inputs[f]==pins[f]for f in files)
amp=(a.reference/files[0]).read_text();afe=(a.reference/files[2]).read_text()
def block(s,name):
 start=s.index(name);i=s.index('{',start)+1;d=1
 while d:d+=(s[i]=='{')-(s[i]=='}');i+=1
 return s[start:i]
src=r'''#include <stdint.h>
#include <stdbool.h>
#include <stdio.h>
#include <string.h>
#define pr_info(...) ((void)0)
#define pr_err(...) ((void)0)
#define SNDRV_PCM_STREAM_PLAYBACK 0
#define SNDRV_PCM_STREAM_CAPTURE 1
#define PKG_HEADER 48
#define PAYLOAD_COUNT 110
'''+ '#include '+json.dumps(str((a.reference/files[1]).resolve()))+'\n'
src+=r'''
struct snd_soc_codec{struct max98927_priv*private;};struct snd_soc_dai{struct snd_soc_codec*codec;};
static struct max98927_priv*snd_soc_codec_get_drvdata(struct snd_soc_codec*c){return c->private;}
static uint32_t gParam[PKG_HEADER+PAYLOAD_COUNT];static unsigned i2c_states=1;
static unsigned regs[512],cal_reads,cal_sets,ramps,writes;
static void update(unsigned reg,unsigned mask,unsigned v){if(reg>=512)__builtin_trap();regs[reg]=(regs[reg]&~mask)|(v&mask);++writes;}
static void max98927_wrap_update_bits(struct max98927_priv*p,unsigned r,unsigned m,unsigned v){(void)p;update(r,m,v);}
static void regmap_update_bits(struct regmap*p,unsigned r,unsigned m,unsigned v){(void)p;update(r,m,v);}
static void max98927_wrapper_write(struct max98927_priv*p,unsigned r,unsigned v){(void)p;update(r,255,v);}
static bool rdc_check_valid(uint32_t v){return v!=0;}
static int max989xx_calib_get(uint32_t*v){++cal_reads;*v=0;return -1;}
static int max989xx_calib_get_r(uint32_t*v){++cal_reads;*v=0;return -1;}
static int afe_dsm_set_calib(uint8_t*p){(void)p;++cal_sets;return -1;}
static int afe_dsm_ramp_dn_cfg(uint8_t*p,int delay){(void)p;if(delay!=25)__builtin_trap();++ramps;return -1;}
#define mutex_lock(p) ((void)(p))
#define mutex_unlock(p) ((void)(p))
static int dsm_lock;
'''+block(amp,'static int max98927_stream_mute(')+r'''
int main(void){struct max98927_priv priv={0};struct snd_soc_codec codec={&priv};struct snd_soc_dai dai={&codec};
 if(max98927_stream_mute(&dai,0,SNDRV_PCM_STREAM_PLAYBACK)||cal_reads||cal_sets||ramps||writes!=2||regs[MAX98927_AMP_enables]!=1||regs[MAX98927_Global_Enable]!=1)return 1;
 printf("{\"uncalibrated_mono_playback\":{\"cal_reads\":%u,\"dsm_sets\":%u,\"writes\":%u},",cal_reads,cal_sets,writes);
 if(max98927_stream_mute(&dai,1,SNDRV_PCM_STREAM_PLAYBACK)||cal_reads||cal_sets||ramps||regs[MAX98927_AMP_enables]!=1||regs[MAX98927_Global_Enable])return 2;
 printf("\"mute_readbacks\":{\"global\":%u,\"amp\":%u},",regs[MAX98927_Global_Enable],regs[MAX98927_AMP_enables]);
 if(max98927_stream_mute(&dai,0,SNDRV_PCM_STREAM_CAPTURE)||cal_reads!=1||cal_sets!=1||priv.path_status!=1)return 3;
 printf("\"feedback_missing_calibration\":{\"cal_reads\":%u,\"dsm_sets\":%u,\"callback_result\":0},",cal_reads,cal_sets);
 if(max98927_stream_mute(&dai,1,SNDRV_PCM_STREAM_PLAYBACK)||ramps!=1)return 4;
 puts("\"feedback_active_mute_ramp_ms\":25}");return 0;}
'''
c=a.out/'mute.c';binary=a.out/'mute';c.write_text(src)
subprocess.run(['cc','-std=c11','-Wall','-Wextra','-Werror','-Wno-unused-parameter','-Wno-unused-but-set-variable',str(c),'-o',str(binary)],check=True)
result=json.loads(subprocess.check_output([str(binary)],text=True))
# Exact source-level fallthrough: missing or zero topology skips SET_TOPOLOGY;
# the actual AFE open caller invokes this helper without assigning its return.
get=block(afe,'static int afe_get_cal_topology_id(');top=block(afe,'static int afe_send_port_topology_id(');op=block(afe,'int afe_open(')
assert 'this_afe.cal_data[cal_type_index] == NULL' in get and 'return -EINVAL;' in get
assert re.search(r'if \(ret \|\| !topology_id\).*?goto done;',top,re.S)
assert re.search(r'(?m)^\s*afe_send_port_topology_id\(port_id\);',op)
assert op.index('afe_send_port_topology_id(port_id);')<op.index('AFE_PORT_CMD_DEVICE_START')
assert 'DECLARE_TLV_DB_SCALE(max98927_spk_tlv, 300, 300, 0)'in amp
assert 'DECLARE_TLV_DB_SCALE(max98927_digital_tlv, -1600, 25, 0)'in amp
# Execute original selector statements, retaining symbolic perf-mode boundary
# tags. Their numeric host tags are NOT a transmitted ABI or DSP authority.
asm=(a.reference/files[3]).read_text();adm=(a.reference/files[4]).read_text();hdr=(a.reference/files[5]).read_text()
flat=re.sub(r'\\\n\s*',' ',hdr)
code='#include <stdio.h>\n#include <stdint.h>\n#define ULTRA_LOW_LATENCY_PCM_MODE 2\n#define LEGACY_PCM_MODE 0\n'
for name in ['ADM_ULTRA_LOW_LATENCY_DEVICE_SESSION','NULL_COPP_TOPOLOGY','ASM_ULTRA_LOW_LATENCY_STREAM_SESSION','ASM_STREAM_POSTPROCOPO_ID_NONE']:
 m=re.search(r'(?m)^#define\s+'+name+r'\s+[^\n]+',flat);assert m;code+=m[0]+'\n'
for name in ['ULL_SUPPORTED_BITS_PER_SAMPLE','ULL_SUPPORTED_SAMPLE_RATE']:
 m=re.search(r'(?m)^#define\s+'+name+r'\s+[^\n]+',adm);assert m;code+=m[0]+'\n'
branch=block(adm,'else if (perf_mode == ULTRA_LOW_LATENCY_PCM_MODE)')
assign=re.search(r'if \(ac->perf_mode != LEGACY_PCM_MODE\)\s+open.postprocopo_id = ASM_STREAM_POSTPROCOPO_ID_NONE;',asm)[0]
no_cal=block(block(asm,'int q6asm_send_cal('),'if (ac->perf_mode == ULTRA_LOW_LATENCY_PCM_MODE)')
# The first such brace-form occurrence is the explicit no-cal branch.
assert 'rc = 0;' in no_cal and 'goto free;'in no_cal
code+='struct client{int perf_mode;};\nint no_cal(struct client *ac){int rc=99;'+no_cal+'return 99;free:return rc;}\n'
code+='int main(void){int perf_mode=2;unsigned flags=0,topology=0xdeadbeef,rate=96000,bit_width=24;struct client c={2},*ac=&c;struct{unsigned mode_flags,postprocopo_id;}open={0,0xdeadbeef};if(0){}'+branch+'\n'
code+=re.search(r'open.mode_flags \|= ASM_ULTRA_LOW_LATENCY_STREAM_SESSION;',asm)[0]+assign+'\n'
code+='if(flags!=0x4000||topology!=0x10312||rate!=48000||bit_width!=16||open.mode_flags!=0x20000000||open.postprocopo_id!=0x10c68||no_cal(ac)!=0)return 1;printf('+json.dumps('{"adm_flags":%u,"copp_topology":%u,"rate":%u,"bits":%u,"asm_flags":%u,"asm_postprocessing":%u,"no_cal_result":0}\n')+',flags,topology,rate,bit_width,open.mode_flags,open.postprocopo_id);return 0;}\n'
c2=a.out/'ull.c';b2=a.out/'ull';c2.write_text(code);subprocess.run(['cc','-std=c11','-Wall','-Wextra','-Werror',str(c2),'-o',str(b2)],check=True)
result['ull_original_selectors']=json.loads(subprocess.check_output([str(b2)],text=True))
assert re.search(r'if \(\(perf_mode != ULTRA_LOW_LATENCY_PCM_MODE\) &&.*?send_adm_cal\(',adm,re.S)
report={'scope':__doc__,'source_sha256':inputs,'actual_callback_result':result,'afe_source_rule':'Missing calibration or zero topology means no SET_TOPOLOGY packet; original afe_open discards helper return and proceeds to I2S config/device-start. No DSP behavior was simulated here.','documented_gain_controls':{'speaker_codes':'0=mute;1=+3dB;2=+6dB through6=+18dB;7reserved','digital_codes':'0=-16dB,127=+15.75dB,0.25dB step'},'supported_minimum':'R11 intentionally selects ASM ULL/no-postprocessing and ADM null COPP48k16; ASM no-cal branch returns0 and ADM matrix route skips calibration. Missing AFE topology is tolerated. This is an explicit calibration-free bring-up path, not protected normal playback.', 'mute_source_bug':'Original mute clears AMP register-address mask0x3a rather than SPK_EN bit0; global0 but Amp1 remains. Native healthy stop must clear defined bit0 and verify both0, rather than copying this typo.', 'unsupported_claim':'No matching R11/OEM policy defines a safe short/quiet duration or amplitude. Reviewed fixed control values and bounded PCM are still required before an audible test.','hardware_operations':0}
(a.out/'report.json').write_text(json.dumps(report,indent=2)+'\n');print(json.dumps(report,indent=2))
