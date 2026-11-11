/* SPDX-License-Identifier: GPL-2.0-only */
/* Actual pinned Linux probe/reset/divider functions, ordinary RAM stubs. */
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
typedef uint32_t u32;
#define BIT(n) (1u<<(n))
#define GENMASK(h,l) ((~0u<<(l))&(~0u>>(31-(h))))
#define DIV_ROUND_UP(n,d) (((n)+(d)-1)/(d))
#define THIS_MODULE ((void *)0)
#define EINVAL 22
#define dev_err_probe(...) (-EINVAL)
struct i2c_algorithm{int unused;};
static const struct i2c_algorithm smbus_algorithm={0};
struct i2c_adapter {void *owner;char name[128];const struct i2c_algorithm *algo;void *algo_data;struct{void *parent;}dev;};
struct pasemi_smbus{struct i2c_adapter adapter;void *dev;int use_irq,hw_rev,irq_completion;u32 clk_div;int bus;unsigned writes;};
struct pasemi_platform_i2c_data{struct pasemi_smbus smbus;void *clk_ref;};
static unsigned long clk_get_rate(void *clock){(void)clock;return 24000000;}
static const char *dev_name(void *dev){(void)dev;return "RAM";}
static void init_completion(int *c){*c=0;}
static void reinit_completion(int *c){*c=0;}
static int reg_read(struct pasemi_smbus *s,int reg){(void)s;assert(reg==0x28);return 6;}
static void reg_write(struct pasemi_smbus *s,int reg,int value){assert(reg==0x18||reg==0x1c);s->writes++;printf("W %d %x %08x\n",s->bus,reg,value);}
static int devm_i2c_add_adapter(void *d,struct i2c_adapter *a){(void)d;struct pasemi_smbus*s=a->algo_data;assert(s->writes==2);return 0;}
#include "selected.h"
int main(void){
    for(int index=0;index<2;index++){
        struct pasemi_platform_i2c_data d={0};d.smbus.bus=index?3:1;
        assert(pasemi_platform_i2c_calc_clk_div(&d,100000)==0);assert(d.smbus.clk_div==15);
        assert(pasemi_i2c_common_probe(&d.smbus)==0);assert(d.smbus.hw_rev==6);
    }
    return 0;
}
