#!/usr/bin/env python3
"""Compile pinned R11 RCG rate code and check actual GCC/TLMM definitions; no hardware."""
import argparse,hashlib,json,pathlib,re,subprocess
p=argparse.ArgumentParser();p.add_argument('--references',type=pathlib.Path,required=True);p.add_argument('--out',type=pathlib.Path,required=True);a=p.parse_args();a.out.mkdir(parents=True,exist_ok=True)
pins={'gcc-sdm845.c':'36b1f1c594dc66466ef253dd50679be12246cd3e5af0247b52702efdf54b46bf','clk-rcg2.c':'b15a59e83d0d5a92f6309748805270f25c673d3a79a31996e6df8aba6651ff12','pinctrl-sdm845.c':'2f36e5adfbdff65deccb46563f5810ee601065d13b13e9bd7297f467c06ffcf5'}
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
pin=s['pinctrl-sdm845.c'];defs='\n'.join(re.search(r'^#define '+name+r'\s+[^\n]+',pin,re.M)[0] for name in ['NORTH','SOUTH','REG_SIZE'])
source='#include <assert.h>\n#include <stdint.h>\n#include <stdio.h>\ntypedef uint32_t u32;typedef uint64_t u64;\n#define do_div(n,d) ((n)/=(d))\n'+actual+'\n'+defs+'''
int main(void){
 for(u32 hid=0;hid<32;hid++){
  unsigned long actual=clk_rcg2_calc_rate(19200000,0,0,0,hid);
  assert((actual==19200000)==(hid<=1));
 }
 assert(clk_rcg2_calc_rate(300000000,8,125,2,1)==19200000);
 assert(NORTH+REG_SIZE*49==0x531000 && NORTH+REG_SIZE*50==0x532000);
 assert(SOUTH+REG_SIZE*88==0x958000 && NORTH+REG_SIZE*99==0x563000 && NORTH+REG_SIZE*125==0x57d000);
 puts("PASS: actual R11 RCG calc32divisors, fractionalvector and TLMM tiles");
}
'''
c=a.out/'geni-platform.c';exe=a.out/'geni-platform';c.write_text(source);subprocess.run(['cc','-std=c11','-Wall','-Wextra','-Werror',str(c),'-o',str(exe)],check=True);print(subprocess.check_output([str(exe)],text=True).strip());print(json.dumps({'source_pins':pins,'actual_rate_function_sha256':hashlib.sha256(actual.encode()).hexdigest(),'GCC':rows},indent=2))
