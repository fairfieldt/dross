#!/usr/bin/env python3
"""Compare the speaker tone's APR packets, IDs, PCM and amplifier table with the pinned sources.

Compiles the original R11 apr_audio-v2.h struct definitions (the layouts Linux
v6.12 q6afe.c/q6asm.c/q6adm.c also define) and fills them with the values Linux
uses for PCM playback on QUATERNARY_MI2S_RX; every packet the Rust sequence
emits must equal the C bytes. Opcode and ID constants in tone.rs must equal the
Linux #defines. The MAX98927 table must equal R11 reg_channel_map[0] and
reg_common_map except the documented feedback/speaker-gain rows. The kernel's
speaker pad pages and functions must match R11 pinctrl-sdm845-v2.c, Linux
pinctrl-sdm845.c and the Linux quat_mi2s pin states; the board's one amplifier,
its bus address and the QUAT MI2S RX data line must match the Linux enchilada
device tree; the diagnostic's amplifier reads must be R11 status registers.
Host only; no hardware.

Usage: check-tone.py --reference target/phone-audio/reference --out DIR
(fetch the references with tools/fetch-references.py first).
"""
import argparse, hashlib, json, math, re, subprocess
from pathlib import Path

p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
p.add_argument('--reference', type=Path, required=True)
p.add_argument('--out', type=Path, required=True)
a = p.parse_args()
out = a.out.resolve()
out.mkdir(parents=True, exist_ok=True)
root = Path(__file__).resolve().parents[3]
crate = root / 'driver/qcom-audio'
pins = json.loads((crate / 'PROVENANCE.json').read_text())


def pinned(tree, path):
    f = a.reference / tree / path
    want = {x['path']: x['sha256'] for x in pins[tree]['files']}[path]
    assert hashlib.sha256(f.read_bytes()).hexdigest() == want, f'{tree}/{path} digest'
    return f.read_text(errors='replace')


r11_apr = pinned('r11', 'include/dsp/apr_audio-v2.h')
r11_hdr = pinned('r11', 'include/ipc/apr.h')
r11_max_h = pinned('r11', 'asoc/codecs/max/max98927.h')
r11_max_c = pinned('r11', 'asoc/codecs/max/max98927.c')
linux = {n: pinned('linux', 'sound/soc/qcom/qdsp6/' + n) for n in ['q6afe.c', 'q6asm.c', 'q6adm.c', 'q6adm.h']}
lsdm = pinned('linux', 'sound/soc/qcom/sdm845.c')
ldai = pinned('linux', 'sound/soc/qcom/qdsp6/q6afe-dai.c')
tone_rs = (crate / 'src/tone.rs').read_text()
max_rs = (crate / 'src/max98927.rs').read_text()

# Linux order and choices this sequence follows.
assert re.search(r'case QUATERNARY_MI2S_RX:\s*snd_soc_dai_set_sysclk\(cpu_dai,\s*Q6AFE_LPASS_CLK_ID_QUAD_MI2S_IBIT,\s*MI2S_BCLK_RATE', lsdm)
assert re.search(r'#define\s+MI2S_BCLK_RATE\s+1536000', lsdm)
assert re.search(r'Q6AFE_LPASS_CLK_ID_PRI_MI2S_IBIT \.\.\. Q6AFE_LPASS_CLK_ID_QUI_MI2S_OSR:.*?Q6AFE_LPASS_CLK_ATTRIBUTE_COUPLE_NO', ldai, re.S)
assert 'open->mode_flags |= ASM_LEGACY_STREAM_SESSION;' in linux['q6asm.c']
assert 'open->postprocopo_id = ASM_NULL_POPP_TOPOLOGY;' in linux['q6asm.c']
assert 'open->dec_fmt_id = ASM_MEDIA_FMT_MULTI_CHANNEL_PCM_V2;' in linux['q6asm.c']
assert 'open->flags = ADM_LEGACY_DEVICE_SESSION;' in linux['q6adm.c']
assert 'cmd->mem_pool_id = ADSP_MEMORY_MAP_SHMEM8_4K_POOL;' in linux['q6asm.c']
assert 'buf_sz = ALIGN(buf_sz, 4096);' in linux['q6asm.c']

flat = lambda s: re.sub(r'\\\n\s*', ' ', s)
defines = {}
for text in [*linux.values(), flat(r11_apr)]:
    for m in re.finditer(r'(?m)^#define\s+(\w+)\s+(0x[0-9a-fA-F]+|\d+)\b', text):
        defines.setdefault(m[1], int(m[2], 0))
consts = {m[1]: int(m[2].replace('_', ''), 0) for m in re.finditer(r'(?m)^const (\w+): u(?:8|16|32) = (0x[0-9a-fA-F_]+|\d+);', tone_rs)}
compared = 0
for name, value in consts.items():
    if name in ('AFE', 'ASM', 'ADM', 'APPS', 'ADSP', 'ACCEPTED', 'RESET_EVENTS', 'PORT'):
        continue
    key = {'ADM_PATH_PLAYBACK': 'ADM_PATH_PLAYBACK'}.get(name, name)
    assert key in defines, f'no source #define for {name}'
    assert defines[key] == value, f'{name}: Rust {value:#x}, source {defines[key]:#x}'
    compared += 1
assert defines['APR_BASIC_RSP_RESULT'] if 'APR_BASIC_RSP_RESULT' in defines else True

# MAX98927 table against R11 maps.
regs = {m[1]: int(m[2], 16) for m in re.finditer(r'\bMAX98927_(\w+)\s*=\s*(0x[0-9a-fA-F]+)', r11_max_h)}


def r11_rows(name, index=None):
    body = re.search(re.escape(name) + r'[^=]*=\s*\{(.*?)\n\};', r11_max_c, re.S)[1]
    if index is not None:
        body = re.findall(r'\{\s*//[^\n]*\n(.*?)\n\s*\},', body, re.S)[index]
    return [(regs[n], int(v, 16)) for n, v in re.findall(r'\{\s*MAX98927_(\w+)\s*,\s*(0x[0-9a-fA-F]+)\s*\}', body)]


r11 = r11_rows('reg_channel_map', 0) + r11_rows('reg_common_map')
table = [(int(r, 16), int(v, 16)) for r, v, _ in re.findall(r'\((0x[0-9a-f]{4}), (0x[0-9a-f]{2}), (true|false)\)', max_rs.split('pub const TONE_SETUP')[1].split('];')[0])]
brown = re.search(r'pub const BROWNOUT_ENABLES: \(u16, u8\) = \((0x[0-9a-f]+), (0x[0-9a-f]+)\);', max_rs)
table.append((int(brown[1], 16), int(brown[2], 16)))
deviations = {regs['PCM_Tx_Channel_Sources_A']: None, regs['PCM_Tx_Enables_A']: 0x00, regs['PCM_Tx_HiZ_Control_A']: 0xff,
              regs['Measurement_enables']: 0x00, regs['Speaker_Gain']: 0x01}
expected = [(r, deviations.get(r, v)) for r, v in r11 if deviations.get(r, v) is not None]
assert table == expected, f'MAX table differs from R11 maps:\n{table}\n{expected}'
# Digital gain 0x38 is also what Linux max98927_probe writes.
lmax = pinned('linux', 'sound/soc/codecs/max98927.c')
assert 'regmap_write(max98927->regmap, MAX98927_R0036_AMP_VOL_CTRL, 0x38);' in lmax
assert re.search(r'DIGITAL_GAIN_CODE: u8 = 0x38;', max_rs) and re.search(r'SPEAKER_GAIN_CODE: u8 = 0x01;', max_rs)
# The diagnostic reads R11 status registers only, all in max98927_readable_register.
diag = [int(x, 16) if x.startswith('0x') else {'AMPLIFIER': regs['AMP_enables'], 'GLOBAL': regs['Global_Enable']}[x]
        for x in re.search(r'pub const DIAGNOSTIC: \[u16; 13\] =\s*\[([^\]]*)\]', max_rs)[1].replace(' ', '').replace('\n', '').split(',') if x]
names = ['Interrupt_Raw_1', 'Interrupt_Raw_2', 'Interrupt_Raw_3', 'Interrupt_State_1', 'Interrupt_State_2', 'Interrupt_State_3',
         'Interrupt_Flag_1', 'Interrupt_Flag_2', 'Interrupt_Flag_3', 'Clock_monitor_enable', 'Brownout_status', 'AMP_enables', 'Global_Enable']
assert diag == [regs[n] for n in names], diag
readable = r11_max_c.split('max98927_readable_register')[1].split('max98927_volatile_register')[0]
assert all(f'case MAX98927_{n}:' in readable for n in names)

# Speaker pads against R11 pinctrl-sdm845-v2.c (the FDT's qcom,sdm845-pinctrl-v2).
v2 = pinned('platform', 'drivers/pinctrl/qcom/pinctrl-sdm845-v2.c')
amp_rs = (root / 'dross/kernel/src/platform/aarch64/qcom_speaker_amp.rs').read_text()
tiles = {m[1]: int(m[2], 16) for m in re.finditer(r'#define\s+(NORTH|SOUTH|EAST)\s+(0x[0-9a-fA-F]+)', v2)}
assert re.search(r'#define\s+REG_SIZE\s+0x1000', v2) and re.search(r'\.mux_bit = 2,.*?\.drv_bit = 6,.*?\.oe_bit = 9,', v2, re.S)
pads = {}
for gpio, function in [(58, 'qua_mi2s'), (59, 'qua_mi2s'), (61, 'qua_mi2s'), (69, None), (89, 'qup4'), (90, 'qup4')]:
    m = re.search(r'\[%d\]\s*=\s*PINGROUP\(%d,\s*(NORTH|SOUTH|EAST),([^)]*)\)' % (gpio, gpio), v2)
    funcs = [f.strip() for f in m[2].split(',')]
    page = int(re.search(r'const GPIO%d: u64 = (0x[0-9a-f]+);' % gpio, amp_rs)[1], 16)
    assert page == 0x3400000 + tiles[m[1]] + 0x1000 * gpio, (gpio, hex(page))
    pads[gpio] = {'tile': m[1], 'page': hex(page), 'function': funcs.index(function) + 1 if function else 0}
const = lambda name: re.search(r'const %s: u32 = ([^;]+);' % name, amp_rs)[1]
assert pads[89]['function'] == 2 and const('CTL_QUP4_89') == '2 << 2'
assert pads[90]['function'] == 3 and const('CTL_QUP4_90') == '3 << 2'
assert all(pads[g]['function'] == 1 for g in (58, 59, 61))
# Linux pinctrl-sdm845.c agrees: qua_mi2s is the first function of 58/59/61, all NORTH.
lpin = pinned('linux', 'drivers/pinctrl/qcom/pinctrl-sdm845.c')
for g in (58, 59, 61):
    assert re.search(r'PINGROUP\(%d, NORTH, qua_mi2s,' % g, lpin), g
assert re.search(r'#define NORTH\s+0x00500000', lpin)
# The diagnostic samples a pad by its IO input bit, as Linux msm_gpio_get does for any function.
lmsm = pinned('linux', 'drivers/pinctrl/qcom/pinctrl-msm.c')
assert re.search(r'static int msm_gpio_get\(.*?val = msm_readl_io\(pctrl, g\);\s*return !!\(val & BIT\(g->in_bit\)\);', lmsm, re.S)
# One amplifier on this board: Linux enchilada has exactly one MAX98927, at 0x3a
# on i2c4 (GENI SE4) with reset GPIO69; the speaker link is QUATERNARY_MI2S_RX
# with SD1 and the card selects the quat_mi2s pin states.
lench = pinned('linux', 'arch/arm64/boot/dts/qcom/sdm845-oneplus-enchilada.dts')
lcommon = pinned('linux', 'arch/arm64/boot/dts/qcom/sdm845-oneplus-common.dtsi')
assert lench.count('maxim,max98927') == 1
assert re.search(r'&i2c4 \{\s*status = "okay";\s*max98927_codec: max98927@3a \{\s*compatible = "maxim,max98927";\s*reg = <0x3a>;', lench)
assert 'reset-gpios = <&tlmm 69 GPIO_ACTIVE_LOW>;' in lench
assert re.search(r'dai@22 \{\s*reg = <QUATERNARY_MI2S_RX>;\s*qcom,sd-lines = <1>;', lcommon)
assert 'pinctrl-0 = <&quat_mi2s_active &quat_mi2s_sd0_active &quat_mi2s_sd1_active>;' in lcommon
assert re.search(r'speaker-dai-link \{\s*link-name = "Speaker Playback";\s*cpu \{\s*sound-dai = <&q6afedai QUATERNARY_MI2S_RX>;', lcommon)
assert const('CTL_I2S_CLOCK') == '1 << 9 | 3 << 6 | 1 << 2' and const('CTL_I2S_DATA') == '3 << 6 | 1 << 2'
assert 'const GPIO60' not in amp_rs and '0x393c000' not in amp_rs  # SD0, the amplifier's feedback line, is never touched
# Every early exit of the amplifier set-up names its gate (tone-1 printed a bare
# AccessDenied): inside prepare(), each `?` and each returned Err goes through `.at(`.
body = amp_rs.split('pub(super) fn prepare(')[1].split('\nfn held()')[0]
exits = [l.strip() for l in body.splitlines() if ('?' in l.split('//')[0] or 'return Err' in l) and 'println!' not in l]
unnamed = [l for l in exits if '.at(' not in l and 'Refusal' not in l]
assert exits and not unnamed, unnamed
odts = pinned('linux', 'arch/arm64/boot/dts/qcom/sdm845.dtsi')
assert re.search(r'quat_mi2s_active: quat-mi2s-active-state \{\s*pins = "gpio58", "gpio59";\s*function = "qua_mi2s";\s*drive-strength = <8>;\s*bias-disable;\s*output-high;', odts)
assert re.search(r'quat_mi2s_sd1_active: quat-mi2s-sd1-active-state \{\s*pins = "gpio61";\s*function = "qua_mi2s";\s*drive-strength = <8>;\s*bias-disable;', odts)

src = '#include <stdint.h>\n#include <stdio.h>\n#include <string.h>\n#include <math.h>\ntypedef uint8_t u8; typedef uint16_t u16; typedef uint32_t u32;\n#define __packed __attribute__((packed))\n'


def definition(s, name):
    m = re.search(r'(?m)^struct ' + re.escape(name) + r'\s*\{.*?\}\s*(?:__packed)?;', s, re.S)
    if not m:
        raise RuntimeError(name)
    return m[0]


names = ['afe_svc_cmd_set_param', 'afe_port_param_data_v2', 'afe_clk_set', 'afe_port_cmd_set_param_v2',
         'afe_param_id_i2s_cfg', 'afe_port_cmd_device_start', 'afe_port_cmd_device_stop',
         'avs_cmd_shared_mem_map_regions', 'avs_shared_map_region_payload', 'avs_cmd_shared_mem_unmap_regions',
         'asm_stream_cmd_open_write_v3', 'asm_data_cmd_media_fmt_update_v2', 'asm_multi_channel_pcm_fmt_blk_v2',
         'adm_cmd_device_open_v5', 'adm_cmd_matrix_map_routings_v5', 'adm_session_map_node_v5',
         'asm_session_cmd_run_v2', 'asm_data_cmd_write_v2']
src += definition(r11_hdr, 'apr_hdr') + '\n' + '\n'.join(definition(r11_apr, n) for n in names) + '\n'
for name in ['AFE_SVC_CMD_SET_PARAM', 'AFE_MODULE_CLOCK_SET', 'AFE_PARAM_ID_CLOCK_SET', 'AFE_PORT_CMD_SET_PARAM_V2',
             'AFE_MODULE_AUDIO_DEV_INTERFACE', 'AFE_PARAM_ID_I2S_CONFIG', 'AFE_PORT_CMD_DEVICE_START',
             'AFE_PORT_CMD_DEVICE_STOP', 'ASM_CMD_SHARED_MEM_MAP_REGIONS', 'ASM_CMD_SHARED_MEM_UNMAP_REGIONS',
             'ASM_STREAM_CMD_OPEN_WRITE_V3', 'ASM_MEDIA_FMT_MULTI_CHANNEL_PCM_V2', 'ASM_DATA_CMD_MEDIA_FMT_UPDATE_V2',
             'ADM_CMD_DEVICE_OPEN_V5', 'NULL_COPP_TOPOLOGY', 'ADM_CMD_MATRIX_MAP_ROUTINGS_V5', 'ASM_SESSION_CMD_RUN_V2',
             'ASM_DATA_CMD_WRITE_V2', 'ASM_DATA_CMD_EOS', 'ASM_STREAM_CMD_CLOSE', 'ADM_CMD_DEVICE_CLOSE_V5',
             'Q6AFE_LPASS_CLK_ID_QUAD_MI2S_IBIT', 'Q6AFE_LPASS_CLK_ATTRIBUTE_COUPLE_NO', 'AFE_PORT_ID_QUATERNARY_MI2S_RX',
             'AFE_PORT_I2S_SD1', 'AFE_PORT_I2S_STEREO', 'AFE_PORT_CONFIG_I2S_WS_SRC_INTERNAL', 'ADSP_MEMORY_MAP_SHMEM8_4K_POOL',
             'ASM_NULL_POPP_TOPOLOGY', 'ADM_LEGACY_DEVICE_SESSION', 'ADM_MATRIX_ID_AUDIO_RX', 'PCM_CHANNEL_FL', 'PCM_CHANNEL_FR']:
    src += f'#define {name} {defines[name]:#x}\n' if name in defines else f'#define {name} {next(int(m[1], 0) for t in [flat(r11_apr), *linux.values()] for m in [re.search(r"(?m)^#define\s+" + name + r"\s+(0x[0-9a-fA-F]+|\d+)", t)] if m)}\n'
src += r'''
struct clock {struct apr_hdr hdr;struct afe_svc_cmd_set_param param;struct afe_port_param_data_v2 data;struct afe_clk_set cfg;}__packed;
struct i2s {struct apr_hdr hdr;struct afe_port_cmd_set_param_v2 param;struct afe_port_param_data_v2 data;struct afe_param_id_i2s_cfg cfg;}__packed;
struct map {struct avs_cmd_shared_mem_map_regions map;struct avs_shared_map_region_payload region;}__packed;
struct route {struct adm_cmd_matrix_map_routings_v5 route;struct adm_session_map_node_v5 node;uint16_t copp[2];}__packed;
static void hex(const char*name,const void*p,size_t n){printf("TX|%s|",name);for(size_t i=0;i<n;++i)printf("%02x",((const unsigned char*)p)[i]);puts("");}
static void header(void*dst,size_t size,unsigned svc,unsigned src,unsigned dst_port,unsigned token,unsigned op){struct apr_hdr h={0};h.hdr_field=0x250;h.pkt_size=size;h.src_svc=svc;h.src_domain=5;h.src_port=src;h.dest_svc=svc;h.dest_domain=4;h.dest_port=dst_port;h.token=token;h.opcode=op;memcpy(dst,&h,sizeof(h));}
#define PORT 0x0101
#define IOVA 0x10000000u
#define HANDLE 0x76543210u
int main(int argc,char**argv){if(argc!=2)return 1;unsigned t=100;
 struct clock clk={0};header(&clk.hdr,sizeof(clk),4,0,0,t++,AFE_SVC_CMD_SET_PARAM);clk.param.payload_size=sizeof(clk.data)+sizeof(clk.cfg);clk.data.module_id=AFE_MODULE_CLOCK_SET;clk.data.param_id=AFE_PARAM_ID_CLOCK_SET;clk.data.param_size=sizeof(clk.cfg);clk.cfg.clk_set_minor_version=1;clk.cfg.clk_id=Q6AFE_LPASS_CLK_ID_QUAD_MI2S_IBIT;clk.cfg.clk_freq_in_hz=1536000;clk.cfg.clk_attri=Q6AFE_LPASS_CLK_ATTRIBUTE_COUPLE_NO;clk.cfg.clk_root=0;clk.cfg.enable=1;hex("ClockOn",&clk,sizeof(clk));
 struct i2s cfg={0};header(&cfg.hdr,sizeof(cfg),4,0,0,t++,AFE_PORT_CMD_SET_PARAM_V2);cfg.param.port_id=AFE_PORT_ID_QUATERNARY_MI2S_RX;cfg.param.payload_size=sizeof(cfg.data)+sizeof(cfg.cfg);cfg.data.module_id=AFE_MODULE_AUDIO_DEV_INTERFACE;cfg.data.param_id=AFE_PARAM_ID_I2S_CONFIG;cfg.data.param_size=sizeof(cfg.cfg);cfg.cfg.i2s_cfg_minor_version=1;cfg.cfg.bit_width=16;cfg.cfg.channel_mode=AFE_PORT_I2S_SD1;cfg.cfg.mono_stereo=AFE_PORT_I2S_STEREO;cfg.cfg.ws_src=AFE_PORT_CONFIG_I2S_WS_SRC_INTERNAL;cfg.cfg.sample_rate=48000;hex("PortConfig",&cfg,sizeof(cfg));
 struct afe_port_cmd_device_start start={0};header(&start.hdr,sizeof(start),4,0,0,t++,AFE_PORT_CMD_DEVICE_START);start.port_id=AFE_PORT_ID_QUATERNARY_MI2S_RX;hex("PortStart",&start,sizeof(start));
 struct map map={0};header(&map.map.hdr,sizeof(map),7,0,0,t++,ASM_CMD_SHARED_MEM_MAP_REGIONS);map.map.mem_pool_id=ADSP_MEMORY_MAP_SHMEM8_4K_POOL;map.map.num_regions=1;map.region.shm_addr_lsw=IOVA;map.region.shm_addr_msw=0x1821&0xf;map.region.mem_size_bytes=(50*19200+4095)&~4095;hex("Map",&map,sizeof(map));
 struct asm_stream_cmd_open_write_v3 open={0};header(&open.hdr,sizeof(open),7,PORT,PORT,t++,ASM_STREAM_CMD_OPEN_WRITE_V3);open.mode_flags=0;open.sink_endpointype=0;open.bits_per_sample=16;open.postprocopo_id=ASM_NULL_POPP_TOPOLOGY;open.dec_fmt_id=ASM_MEDIA_FMT_MULTI_CHANNEL_PCM_V2;hex("Open",&open,sizeof(open));
 struct adm_cmd_device_open_v5 copp={0};header(&copp.hdr,sizeof(copp),8,AFE_PORT_ID_QUATERNARY_MI2S_RX,AFE_PORT_ID_QUATERNARY_MI2S_RX,t++,ADM_CMD_DEVICE_OPEN_V5);copp.flags=ADM_LEGACY_DEVICE_SESSION;copp.mode_of_operation=1;copp.endpoint_id_1=AFE_PORT_ID_QUATERNARY_MI2S_RX;copp.topology_id=NULL_COPP_TOPOLOGY;copp.dev_num_channel=2;copp.bit_width=16;copp.sample_rate=48000;copp.dev_channel_mapping[0]=PCM_CHANNEL_FL;copp.dev_channel_mapping[1]=PCM_CHANNEL_FR;hex("CoppOpen",&copp,sizeof(copp));
 struct route rt={0};header(&rt.route.hdr,sizeof(rt),8,0,0,t++,ADM_CMD_MATRIX_MAP_ROUTINGS_V5);rt.route.matrix_id=ADM_MATRIX_ID_AUDIO_RX;rt.route.num_sessions=1;rt.node.session_id=1;rt.node.num_copps=1;rt.copp[0]=2;hex("Route",&rt,sizeof(rt));
 /* R11 q6asm.c: fmt_blk_size = sizeof(fmt) - sizeof(fmt.hdr) - sizeof(fmt.fmt_blk) */
 struct asm_multi_channel_pcm_fmt_blk_v2 fm={0};header(&fm.hdr,sizeof(fm),7,PORT,PORT,t++,ASM_DATA_CMD_MEDIA_FMT_UPDATE_V2);fm.fmt_blk.fmt_blk_size=sizeof(fm)-sizeof(fm.hdr)-sizeof(fm.fmt_blk);fm.num_channels=2;fm.bits_per_sample=16;fm.sample_rate=48000;fm.is_signed=1;fm.channel_mapping[0]=PCM_CHANNEL_FL;fm.channel_mapping[1]=PCM_CHANNEL_FR;hex("Format",&fm,sizeof(fm));
 struct asm_session_cmd_run_v2 run={0};header(&run.hdr,sizeof(run),7,PORT,PORT,t++,ASM_SESSION_CMD_RUN_V2);hex("Run",&run,sizeof(run));
 for(unsigned n=0;n<50;++n){struct asm_data_cmd_write_v2 wr={0};header(&wr.hdr,sizeof(wr),7,PORT,PORT,t++,ASM_DATA_CMD_WRITE_V2);wr.buf_addr_lsw=IOVA+n*19200;wr.buf_addr_msw=1;wr.mem_map_handle=HANDLE;wr.buf_size=19200;wr.seq_id=n;hex("Write",&wr,sizeof(wr));}
 struct apr_hdr eos;header(&eos,sizeof(eos),7,PORT,PORT,t++,ASM_DATA_CMD_EOS);hex("Eos",&eos,sizeof(eos));
 struct apr_hdr sc;header(&sc,sizeof(sc),7,PORT,PORT,t++,ASM_STREAM_CMD_CLOSE);hex("Close",&sc,sizeof(sc));
 struct avs_cmd_shared_mem_unmap_regions unmap={0};header(&unmap.hdr,sizeof(unmap),7,0,0,t++,ASM_CMD_SHARED_MEM_UNMAP_REGIONS);unmap.mem_map_handle=HANDLE;hex("Unmap",&unmap,sizeof(unmap));
 struct apr_hdr cc;header(&cc,sizeof(cc),8,AFE_PORT_ID_QUATERNARY_MI2S_RX,2,t++,ADM_CMD_DEVICE_CLOSE_V5);hex("CoppClose",&cc,sizeof(cc));
 struct afe_port_cmd_device_stop stop={0};header(&stop.hdr,sizeof(stop),4,0,0,t++,AFE_PORT_CMD_DEVICE_STOP);stop.port_id=AFE_PORT_ID_QUATERNARY_MI2S_RX;hex("PortStop",&stop,sizeof(stop));
 clk.cfg.enable=0;clk.hdr.token=t++;hex("ClockOff",&clk,sizeof(clk));
 FILE*f=fopen(argv[1],"wb");if(!f)return 2;int frames=50*4800;
 for(int i=0;i<frames;++i){int env=i<frames-1-i?i:frames-1-i;if(env>960)env=960;int s=(int)lround(8231*sin(2*M_PI*(i%48)/48.0))*env/960;unsigned char b[4]={(unsigned char)s,(unsigned char)(s>>8),(unsigned char)s,(unsigned char)(s>>8)};if(fwrite(b,1,4,f)!=4)return 3;}
 static unsigned char zero[4096];if(fwrite(zero,1,((frames*4+4095)&~4095)-frames*4,f)!=(size_t)(((frames*4+4095)&~4095)-frames*4))return 4;return fclose(f);}
'''
c = out / 'oracle.c'
c.write_text(src)
subprocess.run(['cc', '-std=gnu11', '-Wall', '-Wextra', '-Werror', str(c), '-lm', '-o', str(out / 'oracle')], check=True)
cvec = subprocess.check_output([str(out / 'oracle'), str(out / 'pcm-c.bin')], text=True).splitlines()
rust = subprocess.check_output(['cargo', 'run', '--offline', '-q', '-p', 'qcom-audio', '--example', 'tone_wire', '--target-dir',
                                str(out / 'cargo'), '--', str(out / 'pcm-rust.bin')], cwd=root / 'driver', text=True).splitlines()
rtx = [l for l in rust if l.startswith('TX|')]
assert rtx == cvec, 'packet mismatch:\n' + '\n'.join(f'C    {x}\nRust {y}' for x, y in zip(cvec, rtx) if x != y)
amps = [l for l in rust if l.startswith('AMP|')]
assert amps == ['AMP|AmpOn|', 'AMP|AmpOff|']
assert rust.index('AMP|AmpOn|') == next(i for i, l in enumerate(rust) if l.startswith('TX|Write|')) - 1
assert rust.index('AMP|AmpOff|') == next(i for i, l in enumerate(rust) if l.startswith('TX|Eos|')) + 1
cb, rb = (out / 'pcm-c.bin').read_bytes(), (out / 'pcm-rust.bin').read_bytes()
assert cb == rb and len(cb) == 962560
samples = [int.from_bytes(cb[i:i + 2], 'little', signed=True) for i in range(0, 960000, 2)]
peak = max(abs(s) for s in samples)
assert peak == 8231 and abs(20 * math.log10(peak / 32768) + 12) < 0.01
report = {'scope': __doc__.split('\n')[0], 'result': 'PASS', 'packets': len(cvec), 'constants_compared': compared, 'pads': pads,
          'amp_rows': len(table), 'pcm_bytes': len(cb), 'pcm_sha256': hashlib.sha256(cb).hexdigest(),
          'peak_dbfs': round(20 * math.log10(peak / 32768), 2), 'duration_ms': 5000,
          'amp_gains': {'speaker_db': 3, 'digital_db': -2}, 'diagnostic_registers': [hex(r) for r in diag],
          'source_sha256': {str(q.relative_to(root)): hashlib.sha256(q.read_bytes()).hexdigest()
                            for q in [crate / 'src/tone.rs', crate / 'src/max98927.rs', crate / 'src/speaker_diag.rs', crate / 'examples/tone_wire.rs', Path(__file__).resolve(),
                                      root / 'dross/kernel/src/platform/aarch64/qcom_speaker_amp.rs']},
          'hardware_operations': 0}
(out / 'report.json').write_text(json.dumps(report, indent=1) + '\n')
print(json.dumps(report, indent=1))
