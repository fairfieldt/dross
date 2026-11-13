#!/usr/bin/env python3
"""Validate inventory offsets against the exact packed lwext4 C type fsd uses."""
import argparse,hashlib,json,pathlib,subprocess
p=argparse.ArgumentParser();p.add_argument('--out',type=pathlib.Path,required=True);a=p.parse_args();a.out.mkdir(parents=True,exist_ok=True)
inc=pathlib.Path(__file__).resolve().parents[2]/'fsd/vendor/lwext4/include'
source='#include <ext4_types.h>\n#include <stdio.h>\n'
fields={'log_block_size':24,'magic':56,'features_compatible':92,'features_incompatible':96,'features_read_only':100}
for field,offset in fields.items():source+=f'_Static_assert(offsetof(struct ext4_sblock,{field})=={offset},"{field}");\n'
source+='int main(void){puts("PASS: fsd actual C superblock offsets");}\n'
c=a.out/'ext4-layout.c';exe=a.out/'ext4-layout';c.write_text(source)
subprocess.run(['cc','-std=c11','-Wall','-Wextra','-Werror','-DCONFIG_USE_DEFAULT_CFG=1','-I'+str(inc),str(c),'-o',str(exe)],check=True)
print(subprocess.check_output([str(exe)],text=True).strip())
print(json.dumps({'ext4_types_sha256':hashlib.sha256((inc/'ext4_types.h').read_bytes()).hexdigest(),'offsets':fields},indent=2))
