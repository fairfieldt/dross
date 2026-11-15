#!/usr/bin/env python3
"""Compile pinned R11 RCG rate code and check actual GCC/TLMM definitions; no hardware."""
import argparse,hashlib,json,pathlib,re,subprocess
p=argparse.ArgumentParser();p.add_argument('--references',type=pathlib.Path,required=True);p.add_argument('--out',type=pathlib.Path,required=True);a=p.parse_args();a.out.mkdir(parents=True,exist_ok=True)
pins={'qcom-geni-se.h':'df956a47e00206db42750a1c91e5f0bb7c0e401a44b2ba6e544b0b1578b29a50','i2c-qcom-geni.c':'cf15fec54fe6aca13cff75f6d15aa7915d55c7716742e7955d54ef3d4e9481b4','gcc-sdm845.c':'36b1f1c594dc66466ef253dd50679be12246cd3e5af0247b52702efdf54b46bf','clk-rcg2.c':'b15a59e83d0d5a92f6309748805270f25c673d3a79a31996e6df8aba6651ff12','pinctrl-sdm845-v2.c':'c3fcc8d84c04a00c67e8c4ed6284275f0750824df1c0e9d680c5aa608fa6b324'}
s={}
for name,sha in pins.items():
 b=(a.references/name).read_bytes();assert hashlib.sha256(b).hexdigest()==sha,name;s[name]=b.decode()
def balanced(text,start):
 opening=text.index('{',start);depth=1;at=opening+1
 while depth:depth+=(text[at]=='{')-(text[at]=='}');at+=1
 return text[start:at]
gcc=s['gcc-sdm845.c'];rows=[]
for name,root,branch,vote in [('wrap1_s4',0x184d8,0x184d4,26),('wrap0_s4',0x174f4,0x174f0,14)]:
 body=balanced(gcc,gcc.index('static struct clk_rcg2 gcc_qupv3_'+name+'_clk_src'))
 assert int(re.search(r'cmd_rcgr\s*=\s*(0x[0-9a-f]+)',body)[1],16)==root
 assert '.mnd_width = 16' in body and '.hid_width = 5' in body and '.parent_map = gcc_parent_map_0' in body
 body=balanced(gcc,gcc.index('static struct clk_branch gcc_qupv3_'+name+'_clk ='))
 assert int(re.search(r'halt_reg\s*=\s*(0x[0-9a-f]+)',body)[1],16)==branch
 assert '.enable_reg = 0x5200c' in body and f'.enable_mask = BIT({vote})' in body
 rows.append({'name':name,'root':root,'branch':branch,'vote_bit':vote})
assert 'F(19200000, P_BI_TCXO, 1, 0, 0)' in gcc
assert '{ P_BI_TCXO, 0 }' in gcc
rcg=s['clk-rcg2.c'];start=rcg.index('unsigned long\nclk_rcg2_calc_rate(');actual=balanced(rcg,start)
pin=s['pinctrl-sdm845-v2.c'];assert '.compatible = "qcom,sdm845-pinctrl-v2"' in pin
legacy=(a.references/'pinctrl-sdm845.c').read_text();assert '.compatible = "qcom,sdm845-pinctrl-v2"' not in legacy
kernel=(pathlib.Path(__file__).resolve().parents[3]/'dross/kernel/src/platform/aarch64/qcom_touch_power.rs').read_text()
assert 'const PINCTRL_COMPATIBLE: &str = "qcom,sdm845-pinctrl-v2";' in kernel
rows_pin=[]
for gpio,tile,base in [(49,'NORTH',0x3931000),(50,'NORTH',0x3932000),(88,'EAST',0x3558000),(99,'NORTH',0x3963000),(125,'EAST',0x357d000)]:
 match=re.search(r'\['+str(gpio)+r'\]\s*=\s*PINGROUP\('+str(gpio)+r',\s*(\w+),\s*(\w+)',pin);assert match and match[1]==tile
 tile_offset=int(re.search(r'^#define '+tile+r'\s+(0x[0-9a-fA-F]+)',pin,re.M)[1],16);assert 0x3400000+tile_offset+gpio*0x1000==base
 assert hex(base) in kernel
 if gpio in [49,50]:assert match[2]=='qup12'
 rows_pin.append({'gpio':gpio,'tile':tile,'physical_page':hex(base)})
assert '.ctl_reg = base + REG_SIZE * id,' in pin;assert '.io_reg = base + 0x4 + REG_SIZE * id,' in pin
defs='\n'.join(re.search(r'^#define '+name+r'\s+[^\n]+',pin,re.M)[0] for name in ['NORTH','SOUTH','EAST','REG_SIZE'])
header=s['qcom-geni-se.h'];i2c=s['i2c-qcom-geni.c']
macros=['SE_PERF_DFSR','SE_PERF_M_DFSR','SE_PERF_N_DFSR']
dfs='\n'.join(re.search(r'^#define '+name+r'\(level\)[^\n]+',rcg,re.M)[0] for name in macros)
se_defs='\n'.join(re.search(r'^#define '+name+r'\s+[^\n]+',header,re.M)[0] for name in ['GENI_SER_M_CLK_CFG','SE_GENI_CLK_SEL','CLK_SEL_MSK','CLK_DIV_MSK','CLK_DIV_SHFT','SER_CLK_EN'])
clk_struct=balanced(i2c,i2c.index('struct geni_i2c_clk_fld {'))+';'
clk_map=balanced(i2c,i2c.index('static struct geni_i2c_clk_fld geni_i2c_clk_map[]'))+';'
conf=balanced(i2c,i2c.index('static inline void qcom_geni_i2c_conf('))
assert 'qcom_geni_i2c_conf(gi2c, 0);' in i2c
scl=re.search(r'^#define SE_I2C_SCL_COUNTERS[^\n]+',i2c,re.M)[0]
extra='''
typedef uint8_t u8;
#define BIT(n) (1u<<(n))
#define GENMASK(h,l) ((UINT32_MAX>>(31-(h))) & (UINT32_MAX<<(l)))
#define KHz(n) ((n)*1000)
#define mb() ((void)0)
'''+dfs+'\n'+se_defs+'\n'+scl+'\n'+clk_struct+'\n'+clk_map+'''
struct geni_i2c_dev {int clk_fld_idx; void *base;};
static u32 writes[3][2];static unsigned count;
static void geni_write_reg(u32 value,void *base,u32 offset){assert(base==0);assert(count<3);writes[count][0]=offset;writes[count++][1]=value;}
'''+conf
source='#include <assert.h>\n#include <stdint.h>\n#include <stdio.h>\ntypedef uint32_t u32;typedef uint64_t u64;\n#define do_div(n,d) ((n)/=(d))\n'+actual+'\n'+defs+'\n'+extra+'''
int main(void){
 assert(GENI_SER_M_CLK_CFG==0x48 && SE_GENI_CLK_SEL==0x7c);
 assert(CLK_SEL_MSK==7 && CLK_DIV_MSK==0xfff0 && CLK_DIV_SHFT==4 && SER_CLK_EN==1);
 for(u32 n=0;n<8;n++){assert(SE_PERF_DFSR(n)==0x1c+4*n);assert(SE_PERF_M_DFSR(n)==0x5c+4*n);assert(SE_PERF_N_DFSR(n)==0x9c+4*n);}
 struct geni_i2c_dev controller={.clk_fld_idx=1,.base=0};qcom_geni_i2c_conf(&controller,0);
 assert(count==3 && writes[0][0]==0x7c && writes[0][1]==0);
 assert(writes[1][0]==0x48 && writes[1][1]==0x21);
 assert(writes[2][0]==0x278 && writes[2][1]==((5u<<20)|(12u<<10)|24u));
 for(u32 hid=0;hid<32;hid++){
  unsigned long actual=clk_rcg2_calc_rate(19200000,0,0,0,hid);
  assert((actual==19200000)==(hid<=1));
 }
 assert(clk_rcg2_calc_rate(300000000,8,125,2,1)==19200000);
 assert(NORTH+REG_SIZE*49==0x531000 && NORTH+REG_SIZE*50==0x532000);
 assert(EAST+REG_SIZE*88==0x158000 && NORTH+REG_SIZE*99==0x563000 && EAST+REG_SIZE*125==0x17d000);
 puts("PASS: actual R11 DFS offsets/selector, I2C configure/timing, RCG calc32divisors, fractionalvector and TLMM tiles");
}
'''
c=a.out/'geni-platform.c';exe=a.out/'geni-platform';c.write_text(source);subprocess.run(['cc','-std=c11','-Wall','-Wextra','-Werror',str(c),'-o',str(exe)],check=True);print(subprocess.check_output([str(exe)],text=True).strip());print(json.dumps({'source_pins':pins,'actual_rate_function_sha256':hashlib.sha256(actual.encode()).hexdigest(),'GCC':rows,'matched_pin_rows':rows_pin,'wrong_v1_rejected':True},indent=2))
