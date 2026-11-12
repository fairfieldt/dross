#!/usr/bin/env python3
"""Compile actual pinned R11 TLMM and Synaptics cold-power functions in a recording host model."""
import argparse, hashlib, json, pathlib, subprocess, re
p=argparse.ArgumentParser();p.add_argument('--references',type=pathlib.Path,required=True);p.add_argument('--out',type=pathlib.Path,required=True);a=p.parse_args();a.out.mkdir(parents=True,exist_ok=True)
pins={'qcom-geni-se.c':'5c12fcf095cb89ee831b821b946b49105bf644124c49684fe87f2c980e7c8c42','qcom-geni-se.h':'df956a47e00206db42750a1c91e5f0bb7c0e401a44b2ba6e544b0b1578b29a50','pinctrl-msm.c':'a17131366821db3f16a17ab2e76f23d335776a78e2f094008e827059ad7a2bc9','pinctrl-sdm845-v2.c':'c3fcc8d84c04a00c67e8c4ed6284275f0750824df1c0e9d680c5aa608fa6b324','synaptics_driver_s3320.c':'f32fd7613ab83f3bcba675d7407b1ca4731643cca00346203582dd2f5ad628dd'}
s={}
for name,sha in pins.items():
 b=(a.references/name).read_bytes();assert hashlib.sha256(b).hexdigest()==sha,name;s[name]=b.decode()
def extract(text,needle):
 start=text.index(needle);at=text.index('{',start);depth=1;end=at+1
 while depth:depth+=(text[end]=='{')-(text[end]=='}');end+=1
 return text[start:end]
msm=s['pinctrl-msm.c'];syn=s['synaptics_driver_s3320.c'];soc=s['pinctrl-sdm845-v2.c']
assert '.compatible = \"qcom,sdm845-pinctrl-v2\"' in soc
for row in ['[49] = PINGROUP(49, NORTH, qup12,','[50] = PINGROUP(50, NORTH, qup12,','[88] = PINGROUP(88, EAST,','[99] = PINGROUP(99, NORTH,','[125] = PINGROUP(125, EAST,']:assert row in soc,row
assert re.search(r'\.intr_enable_bit\s*=\s*0,',soc)
assert re.search(r'\.dir_conn_en_bit\s*=\s*8,',soc)
assert 'val &= ~BIT(g->intr_enable_bit);' in extract(msm,'static void msm_gpio_irq_mask(')
assert 'val |= BIT(g->dir_conn_en_bit);' in extract(msm,'static void msm_dirconn_cfg_reg(')
functions=[extract(msm,n) for n in ['static int msm_pinmux_set_mux(','static int msm_config_reg(','static int msm_config_group_set(','static int msm_gpio_direction_input(','static int msm_gpio_direction_output(']]
power=extract(syn,'static int tpd_hw_pwron(')
se_init=extract(s['qcom-geni-se.c'],'static void se_io_init(')
se_names=['GENI_CGC_CTRL','SE_DMA_GENERAL_CFG','GENI_OUTPUT_CTRL','GENI_FORCE_DEFAULT_REG','DEFAULT_CGC_EN','DEFAULT_IO_OUTPUT_CTRL_MSK','FORCE_DEFAULT','AHB_SEC_SLV_CLK_CGC_ON','DMA_AHB_SLV_CFG_ON','DMA_TX_CLK_CGC_ON','DMA_RX_CLK_CGC_ON']
se_macros='\n'.join(re.search(r'^#define '+n+r'\s+[^\n]+',s['qcom-geni-se.h'],re.M)[0] for n in se_names)
se_model=r"""
#define __iomem
static u32 se_regs[1024],se_offsets[4],se_values[4];static unsigned se_writes;
static u32 geni_read_reg(void*base,u32 o){assert(base==se_regs);return se_regs[o/4];}
static void geni_write_reg(u32 v,void*base,u32 o){assert(base==se_regs&&se_writes<4);se_offsets[se_writes]=o;se_values[se_writes++]=v;se_regs[o/4]=v;}
"""

# Preserve the source caller order: power/reset, active pinctrl,100ms, then first I2C.
caller=syn[syn.index('ret = tpd_power(ts, 1);',syn.index('ts = kzalloc')):]
assert caller.index('pinctrl_select_state')<caller.index('msleep(100)')<caller.index('synaptics_rmi4_i2c_read_byte')
pre=r'''
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <errno.h>
typedef uint32_t u32;
#define ENOTSUPP 524
#define BIT(n) (1u<<(n))
#define GENMASK(h,l) ((UINT32_MAX>>(31-(h))) & (UINT32_MAX<<(l)))
#define WARN_ON(x) (x)
#define spin_lock_irqsave(p,f) ((void)(p),(f)=0)
#define spin_unlock_irqrestore(p,f) ((void)(p),(void)(f))
#define dev_err(...) ((void)0)
#define TPD_DEBUG(...) ((void)0)
#define IS_ERR(p) ((p)==(void*)-1)
#define pinconf_to_config_param(c) ((unsigned)((c)&255))
#define pinconf_to_config_argument(c) ((unsigned)((c)>>8))
enum {PIN_CONFIG_BIAS_DISABLE=1,PIN_CONFIG_BIAS_PULL_DOWN,PIN_CONFIG_BIAS_BUS_HOLD,PIN_CONFIG_BIAS_PULL_UP,PIN_CONFIG_DRIVE_STRENGTH,PIN_CONFIG_OUTPUT,PIN_CONFIG_INPUT_ENABLE};
#define MSM_NO_PULL 0
#define MSM_PULL_DOWN 1
#define MSM_KEEPER 2
#define MSM_PULL_UP 3
struct msm_pingroup {u32 ctl_reg,io_reg;unsigned mux_bit,nfuncs;int funcs[11];unsigned pull_bit,drv_bit,oe_bit,in_bit,out_bit;};
struct soc_data {struct msm_pingroup *groups;};
struct msm_pinctrl {struct soc_data *soc;unsigned char *regs;int lock;void*dev;};
struct pinctrl_dev {int unused;};struct gpio_chip {int unused;};
static u32 registers[256];static struct msm_pingroup groups[126];static struct soc_data soc={groups};
static struct msm_pinctrl ctrl={&soc,(unsigned char*)registers,0,0};
static struct msm_pinctrl *pinctrl_dev_get_drvdata(struct pinctrl_dev*p){(void)p;return &ctrl;}
static struct msm_pinctrl *gpiochip_get_data(struct gpio_chip*p){(void)p;return &ctrl;}
static unsigned order_base_2(unsigned n){unsigned b=0;while((1u<<b)<n)b++;return b;}
static u32 readl(void*p){return *(u32*)p;}
static unsigned writes;static u32 write_offsets[128],write_values[128];
static void writel(u32 v,void*p){assert(writes<128);write_offsets[writes]=(u32)((unsigned char*)p-ctrl.regs);write_values[writes++]=v;*(u32*)p=v;}
'''
post=r'''
static struct gpio_chip chip;
struct synaptics_ts_data {void *vdd_2v8,*vcc_i2c_1v8;int v1p8_gpio,enable2v8_gpio,reset_gpio;};
static unsigned events;static int event_type[32],event_arg[32];
static void event(int t,int a){assert(events<32);event_type[events]=t;event_arg[events++]=a;}
static int regulator_enable(void*p){assert(p==(void*)1);event(1,3008);return 0;}
static void usleep_range(int lo,int hi){assert(lo==hi);event(2,lo);}
static int gpio_direction_output(int gpio,int value){event(3,gpio*2+value);return msm_gpio_direction_output(&chip,(unsigned)gpio,value);}
'''
main=r'''
int main(void){
 se_regs[0x28/4]=0x1000;se_regs[0xe30/4]=0x10;se_io_init(se_regs);
 assert(se_writes==4);u32 expected_offsets[]={0x28,0xe30,0x24,0x20},expected_values[]={0x107f,0x1f,0x7f,1};
 for(unsigned i=0;i<4;i++)assert(se_offsets[i]==expected_offsets[i]&&se_values[i]==expected_values[i]);
 for(unsigned i=0;i<126;i++){groups[i]=(struct msm_pingroup){.ctl_reg=i*8,.io_reg=i*8+4,.mux_bit=2,.nfuncs=11,.pull_bit=0,.drv_bit=6,.oe_bit=9,.in_bit=0,.out_bit=1};groups[i].funcs[0]=100;groups[i].funcs[1]=101;}
 struct pinctrl_dev p={0};
 for(unsigned i=49;i<=50;i++){
  registers[i*2]=1;assert(msm_pinmux_set_mux(&p,101,i)==0);
  unsigned long cfg[]={PIN_CONFIG_DRIVE_STRENGTH|(2ul<<8),PIN_CONFIG_BIAS_DISABLE};
  assert(msm_config_group_set(&p,i,cfg,2)==0);assert(registers[i*2]==4);
 }
 unsigned long bad[]={PIN_CONFIG_DRIVE_STRENGTH|(3ul<<8)};
 writes=0;assert(msm_config_group_set(&p,99,bad,1)==-EINVAL && writes==0);
 registers[99*2]=1;registers[99*2+1]=0;
 assert(msm_gpio_direction_output(&chip,99,0)==0);
 assert(write_offsets[0]==99*8+4 && write_offsets[1]==99*8);
 assert(registers[99*2]==0x201 && registers[99*2+1]==0);
 events=0;writes=0;
 struct synaptics_ts_data ts={(void*)1,(void*)-1,88,-1,99};
 assert(tpd_hw_pwron(&ts)==0);
 int types[]={1,2,3,2,3,2,3,2,3};int args[]={3008,10000,177,10000,199,10000,198,10000,199};
 assert(events==9);for(unsigned i=0;i<events;i++)assert(event_type[i]==types[i]&&event_arg[i]==args[i]);
 assert(registers[88*2]==0x200 && registers[88*2+1]==2);
 assert(registers[99*2]==0x201 && registers[99*2+1]==2);
 for(unsigned k=0;k<2;k++){
  unsigned i=k?125:99;assert(msm_pinmux_set_mux(&p,100,i)==0);
  unsigned long cfg[]={PIN_CONFIG_DRIVE_STRENGTH|(16ul<<8),PIN_CONFIG_BIAS_PULL_UP};
  assert(msm_config_group_set(&p,i,cfg,2)==0);
  assert((registers[i*2]&0x1ff)==0x1c3);
 }
 assert(msm_gpio_direction_input(&chip,125)==0 && (registers[125*2]&0x200)==0);
 assert(registers[99*2]==0x3c3);
 puts("PASS: actual R11 SE IOclock/default-output setup, TLMM mux/drive/pull/direction ordering and Synaptics AVDD/VIO/reset10ms sequence; caller100ms startup order");
}
'''
c=a.out/'cold-init.c';exe=a.out/'cold-init';c.write_text(pre+'\n'.join(functions)+post+power+"\n"+se_macros+se_model+se_init+main)
subprocess.run(['cc','-std=c11','-Wall','-Wextra','-Werror','-Wno-sign-compare','-Wno-unused-parameter',str(c),'-o',str(exe)],check=True)
print(subprocess.check_output([str(exe)],text=True).strip());print(json.dumps({'source_pins':pins,'actual_functions_sha256':[hashlib.sha256(f.encode()).hexdigest() for f in functions+[power,se_init]],'boundary':'recording host model, no physical writes; actual native sequencing/power/readbacks still requires review'},indent=2))
