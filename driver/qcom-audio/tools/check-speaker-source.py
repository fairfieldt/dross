#!/usr/bin/env python3
"""Original R11 MAX/regmap C read protocol and exact v2 GPIO/GCC source checks. No physical operations."""
import argparse,pathlib,re,hashlib,json,subprocess
p=argparse.ArgumentParser();p.add_argument('--reference',type=pathlib.Path,required=True);p.add_argument('--geni-reference',type=pathlib.Path,required=True);p.add_argument('--out',type=pathlib.Path,required=True);a=p.parse_args();a.out.mkdir(parents=True,exist_ok=True)
pins={'asoc/codecs/max/max98927.c':'95a508f601be459649aecf484e197cc8122a0554ebad45be3a845496ad2f3e09','asoc/codecs/max/max98927.h':'fe54d44a88faeeb2682e73f921c0079801a012ab4c7a5852d6625eb3db61c56d','regmap-i2c.c':'7c55d66f3401471dc138e048ec45e36a53735641f3e6ca9a9f80d15370a6b7f6'}
gpins={'pinctrl-sdm845-v2.c':'c3fcc8d84c04a00c67e8c4ed6284275f0750824df1c0e9d680c5aa608fa6b324','gcc-sdm845.c':'36b1f1c594dc66466ef253dd50679be12246cd3e5af0247b52702efdf54b46bf'}
s={}
for directory,group in [(a.reference,pins),(a.geni_reference,gpins)]:
 for name,sha in group.items():b=(directory/name).read_bytes();assert hashlib.sha256(b).hexdigest()==sha;s[name]=b.decode()
def extract(s,marker):
 st=s.index(marker);at=s.index('{',st);end=at+1;depth=1
 while depth:depth+=(s[end]=='{')-(s[end]=='}');end+=1
 return s[st:end]
amp=s['asoc/codecs/max/max98927.c'];regmap=s['regmap-i2c.c'];pin=s['pinctrl-sdm845-v2.c'];gcc=s['gcc-sdm845.c']
assert '.reg_format_endian_default = REGMAP_ENDIAN_BIG' in regmap
assert '.val_format_endian_default = REGMAP_ENDIAN_BIG' in regmap
assert '#if 0' in amp[amp.index('static int max98927_i2c_probe'):amp.index('static int max98927_i2c_probe')+5000]
rows=[]
for gpio,tile,base,mux in [(89,'SOUTH',0x3d59000,2),(90,'SOUTH',0x3d5a000,3),(69,'EAST',0x3545000,0)]:
 row=re.search(r'\['+str(gpio)+r'\]\s*=\s*PINGROUP\((.*?)\)',pin,re.S)[1]
 fields=[v.strip()for v in row.split(',')];assert fields[1]==tile
 if mux:assert fields[mux+1]=='qup4'
 offset=int(re.search(r'^#define '+tile+r'\s+(0x[0-9a-f]+)',pin,re.M)[1],16);assert 0x3400000+offset+gpio*4096==base
 rows.append({'gpio':gpio,'page':hex(base),'mux':mux,'tile':tile})
assert '.compatible = "qcom,sdm845-pinctrl-v2"' in pin
for name,halt,bit in [('wrap_0_m_ahb',0x17004,6),('wrap_0_s_ahb',0x17008,7),('wrap0_s4',0x174f0,14)]:
 body=extract(gcc,'static struct clk_branch gcc_qupv3_'+name+'_clk =');assert '.enable_reg = 0x5200c' in body;assert '.enable_mask = BIT('+str(bit)+')' in body;assert int(re.search(r'halt_reg\s*=\s*(0x[0-9a-f]+)',body)[1],16)==halt
body=extract(gcc,'static struct clk_rcg2 gcc_qupv3_wrap0_s4_clk_src');assert '.cmd_rcgr = 0x174f4' in body
src=r'''
#include <stdint.h>
#include <stdbool.h>
#include <stdio.h>
#include <assert.h>
#include <errno.h>
struct device {int unused;};struct i2c_client{unsigned addr;void*adapter;};
struct i2c_msg{unsigned addr,flags,len;void*buf;};
#define I2C_M_RD 1
#define to_i2c_client(p) ((struct i2c_client*)(p))
#define REGCACHE_RBTREE 1
struct regmap_config{unsigned reg_bits,val_bits,max_register,cache_type;bool(*readable_reg)(struct device*,unsigned);bool(*volatile_reg)(struct device*,unsigned);};
static int result=2;static unsigned expect_reg;
static int i2c_transfer(void*adapter,struct i2c_msg*x,unsigned n){assert(adapter==(void*)1&&n==2);assert(x[0].addr==0x3a&&x[1].addr==0x3a);assert(x[0].flags==0&&x[1].flags==I2C_M_RD);assert(x[0].len==2&&x[1].len==1);unsigned char*b=x[0].buf;assert(b[0]==(expect_reg>>8)&&b[1]==(expect_reg&255));*(unsigned char*)x[1].buf=0x43;return result;}
'''
src+='#include '+json.dumps(str((a.reference/'asoc/codecs/max/max98927.h').resolve()))+'\n'
for marker in ['static bool max98927_readable_register(','static bool max98927_volatile_register(','static const struct regmap_config max98927_regmap =']:
 src+=extract(amp,marker)+(';'if'regmap_config'in marker else'')+'\n'
src+=extract(regmap,'static int regmap_i2c_read(')
src+=r'''
int main(void){assert(max98927_regmap.reg_bits==16&&max98927_regmap.val_bits==8&&max98927_regmap.max_register==0x1ff);unsigned regs[]={MAX98927_Global_Enable,MAX98927_AMP_enables,MAX98927_REV_ID};assert(regs[0]==0xff&&regs[1]==0x3a&&regs[2]==0x1ff);struct i2c_client client={0x3a,(void*)1};for(unsigned i=0;i<3;i++){assert(max98927_readable_register(0,regs[i]));expect_reg=regs[i];unsigned char addr[2]={regs[i]>>8,regs[i]},v=0;result=2;assert(regmap_i2c_read(&client,addr,2,&v,1)==0&&v==0x43);result=1;assert(regmap_i2c_read(&client,addr,2,&v,1)==-EIO);result=-ENXIO;assert(regmap_i2c_read(&client,addr,2,&v,1)==-ENXIO);}puts("PASS original MAX readable/config and I2C two-message BE16/read8; partial transfer/NACK refusal");}
'''
c=a.out/'speaker-source.c';exe=a.out/'speaker-source';c.write_text(src);subprocess.run(['cc','-std=c11','-Wall','-Wextra','-Werror','-Wno-unused-parameter',str(c),'-o',str(exe)],check=True);trace=subprocess.check_output([str(exe)],text=True).strip();print(json.dumps({'result':'PASS','scope':__doc__,'trace':trace,'pins':rows,'input_pins':pins|gpins,'hardware_operations':0},indent=2))
