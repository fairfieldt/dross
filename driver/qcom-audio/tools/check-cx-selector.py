#!/usr/bin/env python3
"""Run original R11 ARC mapping/selection on captured CX metadata, on CPU.

The regulator/core routines are extracted unchanged. CMDDB access, aggregate
submission, allocation, locks and rdev scaffolding are host stubs. No power or
target accesses execute; the captured metadata is pinned in CX-REGULATOR.json.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--reference', type=Path, required=True)
p.add_argument('--out', type=Path, required=True)
a = p.parse_args()
root = Path(__file__).resolve().parents[3]
out = a.out.resolve()
out.mkdir(parents=True, exist_ok=True)
pins = json.loads((root / 'driver/qcom-audio/CX-REGULATOR.json').read_text())
texts = {}
for pin in pins['source']:
    raw = (a.reference / pin['path']).read_bytes()
    assert len(raw) == pin['bytes'] and hashlib.sha256(raw).hexdigest() == pin['sha256']
    texts[pin['path']] = raw.decode()
driver = texts['drivers/regulator/rpmh-regulator.c']
helpers = texts['drivers/regulator/helpers.c']
header = texts['include/dt-bindings/regulator/qcom,rpmh-regulator.h']

def function(text, name):
    m = re.search(r'^(?:static\s+)?int\s+' + name + r'\([^;]*?\n\{', text, re.M | re.S)
    if not m: raise ValueError(name)
    end, depth = m.end(), 1
    while depth:
        depth += (text[end] == '{') - (text[end] == '}')
        end += 1
    return text[m.start():end]

functions = {name: function(driver, name) for name in [
    'rpmh_regulator_load_arc_level_mapping', 'rpmh_regulator_arc_list_voltage',
    'rpmh_regulator_arc_set_voltage_sel']}
functions['regulator_map_voltage_iterate'] = function(helpers, 'regulator_map_voltage_iterate')
assert 'vreg->rdesc.n_voltages = vreg->aggr_vreg->level_count;' in driver
assert re.search(r'RPMH_REGULATOR_REG_ARC_LEVEL\s*=\s*0', driver)
code = r'''#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <stdio.h>
#include <limits.h>
#include <errno.h>
typedef uint32_t u32; typedef uint8_t u8;
#define GFP_KERNEL 0
#define kzalloc(n,g) calloc(1,n)
#define kfree free
#define aggr_vreg_err(...) ((void)0)
#define aggr_vreg_debug(...) ((void)0)
#define vreg_err(...) ((void)0)
#define mutex_lock(...) ((void)0)
#define mutex_unlock(...) ((void)0)
#define RPMH_REGULATOR_REG_ARC_LEVEL 0
'''+header+'\n'
for name in ['RPMH_ARC_MAX_LEVELS', 'RPMH_ARC_LEVEL_SIZE']:
    code += re.search(r'^#define\s+' + name + r'\s+[^\n]+', driver, re.M)[0] + '\n'
code += r'''
struct rpmh_aggr_vreg {int lock;const char *resource_name;u32 level[RPMH_ARC_MAX_LEVELS];int level_count;};
struct rpmh_vreg {struct rpmh_aggr_vreg *aggr_vreg;};
struct regulator_dev;
struct regulator_ops {int (*list_voltage)(struct regulator_dev *,unsigned);};
struct regulator_desc {int n_voltages;const struct regulator_ops *ops;};
struct regulator_dev {const struct regulator_desc *desc;struct rpmh_vreg *data;};
static struct rpmh_vreg *rdev_get_drvdata(struct regulator_dev *r){return r->data;}
static u8 captured[32];static u32 vote;static unsigned submissions;
static int cmd_db_get_aux_data_len(const char *name){return strcmp(name,"cx.lvl")?-EINVAL:32;}
static int cmd_db_get_aux_data(const char *name,void *out,int len){if(strcmp(name,"cx.lvl")||len!=32)return-EINVAL;memcpy(out,captured,32);return 32;}
static u32 rpmh_regulator_set_reg(struct rpmh_vreg *v,unsigned reg,u32 value){(void)v;if(reg)return UINT32_MAX;u32 old=vote;vote=value;return old;}
static int rpmh_regulator_send_aggregate_requests(struct rpmh_vreg *v){(void)v;submissions++;return 0;}
'''
code += '\n'.join(functions.values()) + '\n'
words = pins['capture']['aux_u32_le']
code += 'int main(void) {\nuint32_t words[8] = {' + ','.join(hex(v) for v in words) + '};\n'
code += r'''
for(unsigned i=0;i<8;i++)for(unsigned j=0;j<4;j++)captured[4*i+j]=(words[i]>>(8*j))&255;
struct rpmh_aggr_vreg aggr={.resource_name="cx.lvl"};
if(rpmh_regulator_load_arc_level_mapping(&aggr))return 2;
if(aggr.level_count!=8||aggr.level[0]!=1||aggr.level[7]!=385)return 3;
struct rpmh_vreg vreg={.aggr_vreg=&aggr};
const struct regulator_ops ops={.list_voltage=rpmh_regulator_arc_list_voltage};
struct regulator_desc desc={.n_voltages=aggr.level_count,.ops=&ops};
struct regulator_dev rdev={.desc=&desc,.data=&vreg};
int selector=regulator_map_voltage_iterate(&rdev,385,INT_MAX);
if(selector!=7||rpmh_regulator_arc_set_voltage_sel(&rdev,selector)||vote!=7||submissions!=1)return 4;
if(regulator_map_voltage_iterate(&rdev,386,INT_MAX)!=-EINVAL)return 5;
if(regulator_map_voltage_iterate(&rdev,385,384)!=-EINVAL)return 6;
if(rpmh_regulator_arc_list_voltage(&rdev,8)!=0)return 7;
printf("original R11: rawlevel384 + offset%d = consumer%d; selector%d; emitted ARC word%u; levels%d; padding ignored; no-clamp negatives passed\n",RPMH_REGULATOR_LEVEL_OFFSET,aggr.level[7],selector,vote,aggr.level_count);
return 0;}
'''
(out / 'selector.c').write_text(code)
subprocess.run(['cc', '-std=gnu11', '-O2', str(out / 'selector.c'), '-o', str(out / 'selector')], check=True)
subprocess.run([str(out / 'selector')], check=True)
record = {'pass': True, 'scope': __doc__, 'source': pins['source'],
          'captured_aux_u32_le': words, 'raw_level': 384, 'consumer_offset': 1,
          'requested_consumer_level': 385, 'selected_index': 7, 'emitted_ARC_word': 7,
          'level_count': 8, 'negative_cases': ['consumer386 has no supported selector', 'consumer385 capped below385 refused', 'zero padding is not a level'],
          'extracted_sha256': {name: hashlib.sha256(body.encode()).hexdigest() for name, body in functions.items()},
          'hardware_operations': 0}
(out / 'validation.json').write_text(json.dumps(record, indent=2) + '\n')
print(json.dumps(record, indent=2))
