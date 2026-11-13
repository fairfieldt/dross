#!/usr/bin/env python3
"""Compile original pinned MAX/machine/APR C route ingredients.

Source-only: no ALSA, I2C, GPIO, APR transport or phone operation. The original
C wrappers are replaced only at their observable register/PCM boundary. This
qualifies numeric route ingredients, not protection settings or playback.
"""
import argparse, hashlib, json, re, subprocess
from pathlib import Path

p = argparse.ArgumentParser()
p.add_argument('--reference', type=Path, required=True)
p.add_argument('--apr-header', type=Path, required=True)
p.add_argument('--out', type=Path, required=True)
a = p.parse_args()
a.out.mkdir(parents=True, exist_ok=True)
root = Path(__file__).resolve().parents[3]
pins = json.loads((root / 'driver/qcom-audio/PROVENANCE.json').read_text())['r11']['files']
known = {f['path']: f['sha256'] for f in pins}
paths = ['asoc/sdm845.c', 'asoc/codecs/max/max98927.c', 'asoc/codecs/max/max98927.h', 'include/dsp/apr_audio-v2.h']
inputs = {str(a.reference / f): hashlib.sha256((a.reference / f).read_bytes()).hexdigest() for f in paths}
for f in paths:
    assert inputs[str(a.reference / f)] == known[f], f
assert hashlib.sha256(a.apr_header.read_bytes()).hexdigest() == known['include/ipc/apr.h']
inputs[str(a.apr_header)] = known['include/ipc/apr.h']
amp = (a.reference / paths[1]).read_text()
machine = (a.reference / paths[0]).read_text()
audio = (a.reference / paths[3]).read_text()

def block(text, marker):
    start = text.index(marker)
    first = text.index('{', start)
    depth, end = 1, first + 1
    while depth:
        depth += (text[end] == '{') - (text[end] == '}')
        end += 1
    return text[start:end]

def definition(text, name):
    m = re.search(r'(?m)^struct ' + re.escape(name) + r'\s*\{.*?\}\s*(?:__packed)?;', text, re.S)
    if not m:
        raise RuntimeError('Missing actual C definition ' + name)
    return m[0]

# Original MAX tables, hw_params and clock callback. No callback is rewritten.
src = r'''#include <stdint.h>
#include <stdbool.h>
#include <stdio.h>
#include <string.h>
#include <stddef.h>
#define EINVAL 22
#define ARRAY_SIZE(a) (sizeof(a)/sizeof((a)[0]))
#define pr_info(...) ((void)0)
#define pr_err(...) ((void)0)
''' + '#include ' + json.dumps(str((a.reference / paths[2]).resolve())) + '\n'
src += r'''
struct snd_pcm_substream { int unused; };
struct snd_pcm_hw_params { unsigned width, rate; };
struct snd_soc_codec { struct max98927_priv *private; };
struct snd_soc_dai { struct snd_soc_codec *codec; };
static struct max98927_priv *snd_soc_codec_get_drvdata(struct snd_soc_codec *c) { return c->private; }
static unsigned params_format(struct snd_pcm_hw_params *p) { return p->width; }
static unsigned snd_pcm_format_width(unsigned n) { return n; }
static unsigned params_rate(struct snd_pcm_hw_params *p) { return p->rate; }
static unsigned regs[512], writes;
static void max98927_wrap_update_bits(struct max98927_priv *p, unsigned reg, unsigned mask, unsigned value) {
    (void)p;
    if (reg >= 512 || (reg != 0x20 && reg != 0x21 && reg != 0x22 && reg != 0x23 && reg != 0x24)) __builtin_trap();
    regs[reg] = (regs[reg] & ~mask) | (value & mask);
    ++writes;
}
'''
for marker in ['int reg_common_map[][2] =', 'int reg_channel_map[][7][2] =']:
    src += block(amp, marker) + ';\n'
src += re.search(r'static const int rate_table\[\] =.*?};', amp, re.S)[0] + '\n'
src += block(amp, 'static int max98927_set_clock(') + '\n'
src += block(amp, 'static int max98927_dai_hw_params(') + '\n'
src += r'''
int main(void) {
    struct max98927_priv priv = {0};
    struct snd_soc_codec codec = {&priv};
    struct snd_soc_dai dai = {&codec};
    struct snd_pcm_hw_params params = {16, 48000};
    if (max98927_dai_hw_params(0,&params,&dai) || priv.ch_size != 16) return 1;
    if (regs[0x20]!=0x40 || regs[0x22]!=2 || regs[0x23]!=8 || regs[0x24]!=0x88) return 2;
    printf("{\"rate\":48000,\"slot_bits\":16,\"bclk_ratio\":32,\"hw_params_registers\":[%u,%u,%u,%u,%u],",regs[0x20],regs[0x21],regs[0x22],regs[0x23],regs[0x24]);
    printf("\"mono_table\":[");
    for(size_t i=0;i<ARRAY_SIZE(reg_channel_map[0]);++i) printf("%s[%u,%u]",i?",":"",reg_channel_map[0][i][0],reg_channel_map[0][i][1]);
    printf("],\"common_table_rows\":%zu,\"update_calls\":%u}\n",ARRAY_SIZE(reg_common_map),writes);
    params.width=8;if(max98927_dai_hw_params(0,&params,&dai)!=-EINVAL)return 3;
    params.width=16;params.rate=96000;if(max98927_dai_hw_params(0,&params,&dai)!=-EINVAL)return 4;
    return 0;
}
'''

# Extracted original packed structs establish every byte size/offset, without
# importing unrelated kernel types or fabricating returned DSP IDs/map handles.
names = ['afe_clk_set', 'afe_param_id_i2s_cfg', 'afe_port_cmd_device_start', 'afe_port_cmd_device_stop',
         'adm_cmd_device_open_v5', 'adm_cmd_matrix_map_routings_v5', 'adm_session_map_node_v5',
         'asm_stream_cmd_open_write_v3', 'asm_data_cmd_write_v2']
wire = '#include <stdint.h>\n#include <stdio.h>\n#include <stddef.h>\ntypedef uint8_t u8; typedef uint16_t u16; typedef uint32_t u32;\n#define __packed __attribute__((packed))\n'
wire += definition(a.apr_header.read_text(), 'apr_hdr') + '\n'
wire += '\n'.join(definition(audio, name) for name in names) + '\n'
codes = ['AFE_PORT_ID_QUATERNARY_MI2S_RX','AFE_PORT_ID_QUATERNARY_MI2S_TX','Q6AFE_LPASS_CLK_ID_QUAD_MI2S_IBIT',
         'AFE_MODULE_CLOCK_SET','AFE_PARAM_ID_CLOCK_SET','AFE_SVC_CMD_SET_PARAM','AFE_PORT_CMD_DEVICE_START',
         'AFE_RX_TOPOLOGY_ID_DSM','AFE_TX_TOPOLOGY_ID_DSM','AFE_MODULE_DSM_RX','AFE_MODULE_DSM_TX',
         'AFE_PARAM_ID_CALIB','AFE_PARAM_ID_DSM_CFG','ASM_STREAM_CMD_OPEN_WRITE_V3','ASM_DATA_CMD_WRITE_V2',
         'ADM_CMD_DEVICE_OPEN_V5','ADM_CMD_MATRIX_MAP_ROUTINGS_V5']
for name in codes:
    m = re.search(r'(?m)^#define\s+' + name + r'\s+([^\n]+)', audio)
    assert m, name
    wire += m[0] + '\n'
wire += 'int main(void) { puts(' + json.dumps('{"sizes":{') + ');\n'
for i, name in enumerate(names):
    text = '"' + name + '":%zu' + (',' if i + 1 < len(names) else '')
    wire += 'printf(' + json.dumps(text) + ',sizeof(struct ' + name + '));\n'
wire += 'puts(' + json.dumps('},"codes":{') + ');\n'
for i, name in enumerate(codes):
    text = '"' + name + '":%u' + (',' if i + 1 < len(codes) else '')
    wire += 'printf(' + json.dumps(text) + ',(unsigned)' + name + ');\n'
wire += 'puts("}}"); return 0;}\n'

# Execute the actual machine clock arithmetic over modeled PCM-format tags.
# Tag numeric values are irrelevant to the branch trace and are not ABI pins.
clock = '#include <stdint.h>\n#include <stdio.h>\ntypedef uint32_t u32;\n'
clock += '#define SNDRV_PCM_FORMAT_S16_LE 16\n#define SNDRV_PCM_FORMAT_S24_LE 24\n#define SNDRV_PCM_FORMAT_S24_3LE 25\n#define SNDRV_PCM_FORMAT_S32_LE 32\n#define SNDRV_PCM_STREAM_PLAYBACK 0\n'
clock += block(machine, 'struct dev_config {') + ';\n'
clock += definition(audio, 'afe_clk_set') + '\n'
clock += 'static struct dev_config mi2s_rx_cfg[4], mi2s_tx_cfg[4]; static struct afe_clk_set mi2s_clk[4];\n'
clock += block(machine, 'static u32 get_mi2s_bits_per_sample(') + '\n'
clock += block(machine, 'static void update_mi2s_clk_val(') + '\n'
clock += 'int main(void) { mi2s_rx_cfg[3]=(struct dev_config){48000,SNDRV_PCM_FORMAT_S16_LE,2};update_mi2s_clk_val(3,0);if(mi2s_clk[3].clk_freq_in_hz!=1536000)return 1;printf("{\\"bclk48k16\\":%u",mi2s_clk[3].clk_freq_in_hz);mi2s_rx_cfg[3].bit_format=SNDRV_PCM_FORMAT_S24_LE;update_mi2s_clk_val(3,0);if(mi2s_clk[3].clk_freq_in_hz!=3072000)return 2;printf(",\\"bclk48k24_in32slot\\":%u}\\n",mi2s_clk[3].clk_freq_in_hz);return 0;}\n'
results = {}
for name, code in [('amp',src),('wire',wire),('clock',clock)]:
    c = a.out / (name+'.c'); binary = a.out / name
    c.write_text(code)
    subprocess.run(['cc','-std=c11','-Wall','-Wextra','-Werror','-Wno-unused-parameter','-Wno-sign-compare',str(c),'-o',str(binary)],check=True)
    output = subprocess.check_output([str(binary)],text=True)
    results[name] = json.loads(output)

expected_sizes = dict(zip(names, [20,20,24,24,48,28,4,36,52]))
assert results['wire']['sizes'] == expected_sizes
assert results['amp']['common_table_rows'] == 46
assert results['amp']['mono_table'] == [[0x41,1],[0x1e,1],[0x18,3],[0x1a,3],[0x1c,0xfc],[0x25,0x80],[0x26,0]]

report = {'scope':__doc__,'inputs':inputs,'results':results,
 'qualified':'Original mono channel table, serial hw_params and APR numeric geometry only; no register writes, primary-source overrides, protection/profile or playback qualification.',
 'rust_intersection_note':'Existing configure_muted_48k16 deliberately omits ADC sample-rate low nibble and all mono-routing/common/enable writes. Original R11 full hw_params additionally sets IVADC rate nibble8, so existing muted serial receipt cannot qualify feedback/DSM or playback.',
 'hardware_operations':0}
(a.out/'report.json').write_text(json.dumps(report,indent=2)+'\n')
print(json.dumps(report,indent=2))
