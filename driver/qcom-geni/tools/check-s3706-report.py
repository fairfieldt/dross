#!/usr/bin/env python3
"""Actual pinned S3706 coordinate expressions and F01/DSX bit layouts versus Rust."""
import argparse,pathlib,re,hashlib,ctypes,subprocess,json,random
p=argparse.ArgumentParser();p.add_argument('--reference',type=pathlib.Path,required=True);p.add_argument('--out',type=pathlib.Path,required=True);a=p.parse_args();root=pathlib.Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
r11=(a.reference/'synaptics_driver_s3320.c').read_text();dsx=(a.reference/'synaptics_dsx-core.c').read_text();f01=(a.reference/'linux-rmi_f01.c').read_text()
assert hashlib.sha256(r11.encode()).hexdigest()=='f32fd7613ab83f3bcba675d7407b1ca4731643cca00346203582dd2f5ad628dd'
assert hashlib.sha256(dsx.encode()).hexdigest()=='8262a8da2bfe550d98193fb61ecb8fd3ee0953e58f403d8c28910a580bafff94'
section=r11[r11.index('void int_touch(void)'):]
x=re.search(r'points\.x = [^;]*buf[^;]*;',section)[0];y=re.search(r'points\.y = [^;]*buf[^;]*;',section)[0]
def extract(s,n):
 start=s.index(n);at=s.index('{',start);depth=1;end=at+1
 while depth:depth+=(s[end]=='{')-(s[end]=='}');end+=1
 return s[start:end]
struct=extract(dsx,'struct synaptics_rmi4_f12_ctrl_23 {')+';'
macros='\n'.join(line for line in dsx.splitlines()if re.match(r'#define RPT_(TYPE|X_LSB|X_MSB|Y_LSB|Y_MSB|Z|WX|WY|DEFAULT)\b',line))
fmacros='\n'.join(line for line in f01.splitlines()if re.match(r'#define RMI_F01_CTRL0_(SLEEP_MODE_MASK|NOSLEEP_BIT|CONFIGURED_BIT)\b',line))
c='#include <stdint.h>\n#include <string.h>\n#define BIT(n) (1u<<(n))\n'+macros+'\n'+fmacros+'\n'+struct+'\n'
c+='uint32_t xy(const unsigned char*buf){int i=0;struct{unsigned short x,y;}points;'+x+y+'return points.x|((uint32_t)points.y<<16);}\n'
c += """
unsigned ctrl(unsigned old){return(old&~RMI_F01_CTRL0_SLEEP_MODE_MASK)|RMI_F01_CTRL0_NOSLEEP_BIT|RMI_F01_CTRL0_CONFIGURED_BIT;}
unsigned readback(unsigned old){return ctrl(old)&~RMI_F01_CTRL0_CONFIGURED_BIT;}
unsigned report_mask(void){return RPT_DEFAULT|RPT_Z|RPT_WX|RPT_WY;}
unsigned objects(const unsigned char*b){struct synaptics_rmi4_f12_ctrl_23 c={0};memcpy(c.data,b,3);return c.finger_enable&&c.max_reported_objects==10;}
"""

(out/'oracle.c').write_text(c);subprocess.run(['cc','-shared','-fPIC','-O2',str(out/'oracle.c'),'-o',str(out/'oracle.dylib')],check=True);lib=ctypes.CDLL(str(out/'oracle.dylib'));lib.xy.argtypes=[ctypes.c_void_p];lib.xy.restype=ctypes.c_uint32;lib.objects.argtypes=[ctypes.c_void_p];assert lib.report_mask()==255
rng=random.Random(3706);body='use qcom_geni::rmi4::reporting::{decode_s3706,configured_control0,configured_readback,object_policy};\n#[test]fn actual_s3706_nibble_coordinate_and_f01_control_corpus(){\n'
for i in range(1024):
 px=rng.randrange(4096);py=rng.randrange(4096);b=bytes([rng.choice([1,6]),px&255,(px>>8)|rng.randrange(16)<<4,py&255,(py>>8)|rng.randrange(16)<<4,rng.randrange(256),255,255]);value=lib.xy(ctypes.create_string_buffer(b));cx=value&65535;cy=value>>16;assert(cx,cy)==(px,py)
 body+='let mut packet=[255;80];for s in packet.chunks_exact_mut(8){s[0]=3;}packet[..8].copy_from_slice(&'+str(list(b))+');'
 if cx<=1079 and cy<=2279:body+=f'let f=decode_s3706(&packet,1079,2279).unwrap();assert_eq!(f.count,1);assert_eq!((f.contacts[0].x,f.contacts[0].y),({cx},{cy}));\n'
 else:body+='assert!(decode_s3706(&packet,1079,2279).is_err());\n'
for old in range(256):body+=f'assert_eq!(configured_control0({old}),{lib.ctrl(old)});assert_eq!(configured_readback({old}),{lib.readback(old)});\n'
for flags in range(256):
 for maximum in [0,1,9,10,11,255]:
  b=bytes([flags,maximum,rng.randrange(256)]);expected=bool(lib.objects(ctypes.create_string_buffer(b)))
  for mask in [31,255]:body+=f'assert_eq!(object_policy({list(b)},{mask}),'+str(expected and mask==lib.report_mask()).lower()+');\n'
body+='}\n';(out/'src').mkdir(exist_ok=True);(out/'src/lib.rs').write_text(body);(out/'Cargo.toml').write_text(f'[package]\nname="s3706-c-source-oracle"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nqcom-geni={{path={json.dumps(str(root/"driver/qcom-geni"))}}}\n')
r=subprocess.run(['cargo','test','--offline','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo')]);print(json.dumps({'actual_s3706_expressions':[x,y],'expression_sha256':hashlib.sha256((x+y).encode()).hexdigest(),'coordinate_cases':1024,'ctrl0_cases':256,'object_prerequisite_cases':3072,'report_mask_from_source':lib.report_mask(),'boundary':'Actual pinned C expressions/struct definitions/macros compiled against host; no physical reporting proof'},indent=2));raise SystemExit(r.returncode)
