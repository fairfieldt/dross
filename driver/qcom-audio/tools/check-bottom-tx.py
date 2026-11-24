#!/usr/bin/env python3
"""Off-device checks for the A6003 ADC4 path. Arguments: results root, linux612 tree, R11 wcd934x.c."""
from pathlib import Path
import hashlib
import json
import re
import sys
import xml.etree.ElementTree as ET

repo = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(repo/'dross/phone'))
import fdt
results, linux, stock = map(Path, sys.argv[1:])
def pinned(path, sha):
    b = path.read_bytes()
    if hashlib.sha256(b).hexdigest() != sha: raise ValueError(path)
    return b

base = results/'oneplus-6/port-20261111'
lineage = json.loads((base/'touch/ownership/geni-overlay-lineage-4.json').read_bytes())
sha = next(e['overlay_sha256'] for e in lineage if e['overlay']=='entry-05.dtbo')
assert sha == '0905d5482a86ccaf32e5dbf84edcc7522e3e5b8665b1da671f6ca2b4d0999dd5'
stockdt = fdt.parse(pinned(results/'oneplus-6t/firmware/extracted/11.1.2.2/dtbo/entry-09.dtbo', sha))
assert stockdt.root.cells('oem,project-id') == (17819,) and stockdt.root.cells('oem,hw-id') == (22,)
main = fdt.parse(pinned(base/'wifi/rfsa-inputs/mainline-input.dtb', '4cc75600cdf8c543c8d1eae0ced02f8a262164dba72834650cdd31ca9b941109'))
for blob in [stockdt.find('/fragment@57/__overlay__').props['qcom,audio-routing'], main.find('/sound').props['audio-routing']]:
    routes=blob.decode().rstrip('\0').split('\0'); assert [r for n,r in zip(routes[::2],routes[1::2]) if n=='AMIC4']==['MIC BIAS1']
assert stockdt.find('/fragment@48/__overlay__/tavil_codec').cells('qcom,cdc-micbias1-mv')==(1800,)
assert main.find('/soc@0/slim-ngd@171c0000/slim@1/codec@1,0').cells('qcom,micbias1-microvolt')==(1800000,)
mixer=ET.fromstring(pinned(base/'inventory/audio-config/vendor/etc/mixer_paths_tavil.xml','44f1c04e9c3e7aa371e45b85d45db41f6d24ebccdba17e07ca3b9aecffdde090'))
assert mixer.find("path[@name='handset-mic']/path[@name='amic4']") is not None
controls={c.get('name'):c.get('value') for c in mixer.findall("path[@name='amic4']/ctl")}; assert all(controls[k]==v for k,v in [('AMIC4_5 SEL','AMIC4'),('AMIC MUX0','ADC4'),('ADC MUX0','AMIC'),('CDC_IF TX0 MUX','DEC0'),('AIF1_CAP Mixer SLIM TX0','1'),('SLIM_0_TX Channels','One')])
h=pinned(linux/'include/linux/mfd/wcd934x/registers.h','591af760ca1d92d562bc89736cee5d047e3b4054acddf7de070640eccfaa3ef8').decode()
c=pinned(linux/'sound/soc/codecs/wcd934x.c','406523b23fdd6025ec6d1d9aa474a59085b5481ae958cc5043f8ebd72585d432').decode()
s=pinned(stock,'a9e9a3f0d774b320c2253920dd604af424291b654e185c4fa63a3c27939e755a').decode()
r=(repo/'driver/qcom-audio/src/bottom_tx.rs').read_text(); regs={n:int(v,16) for n,v in re.findall(r'const (\w+): u16 = (0x[\da-f]+);',r)}
names=dict(BIAS='ANA_MICB1',ADC='ANA_AMIC4',POWER_PAIR='ANA_AMIC3',SELECT='TX_NEW_AMIC_4_5_SEL',CTL='CDC_TX0_TX_PATH_CTL',CFG='CDC_TX0_TX_PATH_CFG0',GAIN='CDC_TX0_TX_VOL_CTL',GO='CDC_TX0_TX_PATH_SEC2',AMUX='CDC_TX_INP_MUX_ADC_MUX0_CFG0',DMUX='CDC_TX_INP_MUX_ADC_MUX0_CFG1',ROUTER='CDC_IF_ROUTER_TX_MUX_CFG0'); assert regs=={n:int(re.search(r'^#define WCD934X_'+v+r'\s+(0x\w+)$',h,re.M)[1],16) for n,v in names.items()}
for n in ['GENMASK(5, 0)','GENMASK(7, 6)','WCD934X_CDC_TX_PATH_CTL_PCM_RATE_MASK','(0x50 + p)','(0x100 + 4 * p)','(0x101 + 4 * p)']: assert n in h
for n in ['"ZERO", "ADC1", "ADC2", "ADC3", "ADC4"','"ZERO", "RX_MIX_TX0", "DEC0", "DEC0_192"','"AMIC4", "AMIC5"','"DMIC", "AMIC",','WCD934X_TX_NEW_AMIC_4_5_SEL, 7, 2','WCD934X_CDC_TX_INP_MUX_ADC_MUX0_CFG0, 0, 5','mic_sel = val ? 0x0 : 0x1','mic_sel << 7','WCD934X_ANA_AMIC4, 7, 0','WCD934X_CDC_TX0_TX_PATH_CTL, 5, 0','tx_fs_rate = 4;', '(mv - 1000) / 50']: assert n in c,n
for n in ['WCD934X_TX_UNMUTE_DELAY_MS 40','msecs_to_jiffies(300)','go_bit_reg = dec_cfg_reg + 7','go_bit_reg, 0x02, 0x02','tx_vol_ctl_reg, 0x10, 0x00','tx_vol_ctl_reg, 0x10, 0x10','u8 mask = 0x20','WCD934X_ANA_AMIC4, 0, 20','WCD934X_CDC_TX0_TX_VOL_CTL, 0,','-84, 40, digital_gain']: assert n in s,n
print('PASS A6003 overlay lineage, both AMIC4 bias routes and voltages, handset mixer, 11 codec registers, IFC TX0 offsets, analog/DEC muxes and stock TX sequencing references')
