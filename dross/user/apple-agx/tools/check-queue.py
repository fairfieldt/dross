#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
"""Offline G14/13.5 queue/compute source layout and Python encoder comparison.

No network, m1n1.setup, hardware-facing constructors or device connection. The
Rust layout probe preserves pinned repr/fields, selects G14/V13.5 conditions and
erases only pointer pointees while retaining the source NonZeroU64 packed ABI.
"""
import argparse
from collections import Counter
from hashlib import sha256
from pathlib import Path
import re
import subprocess
import sys

def check(actual, expected, label):
    if actual != expected:
        if isinstance(actual, bytes) and isinstance(expected, bytes):
            offset = next((i for i, (a,b) in enumerate(zip(actual,expected)) if a != b), min(len(actual),len(expected)))
            raise SystemExit(f"FAIL {label}: byte {offset:#x}, lengths {len(actual):#x}/{len(expected):#x}")
        raise SystemExit(f"FAIL {label}: {actual!r} != {expected!r}")

def item(source, name):
    match = re.search(r"#\[repr\([^\]]+\)\]\s*pub\(crate\) struct " + name + r"\b", source)
    if not match:
        raise SystemExit(f"Missing pinned layout {name}")
    begin=source.index("{",match.start()); end=begin+1; depth=1
    while depth:
        depth += (source[end]=="{")-(source[end]=="}"); end+=1
    return source[match.start():end]

def selected(text):
    versions={"G":14,"G14":14,"G14X":15,"V":13500,"V13_0B4":13004,"V13_2":13200,"V13_3":13300,"V13_5":13500}
    lines=[]; skip=False
    for line in text.splitlines():
        match=re.search(r"#\[ver\((.*?)\)\]",line)
        if match:
            condition=match[1].replace("&&"," and ").replace("||"," or ")
            for name in sorted(versions,key=len,reverse=True):
                condition=re.sub(r"\b"+name+r"\b",str(versions[name]),condition)
            if not re.fullmatch(r"[0-9\s<>=!andor()]+",condition):
                raise SystemExit(f"Unrecognized pinned version expression {condition}")
            skip=not eval(condition,{"__builtins__":{}},{})
            continue
        if skip:
            if line.strip().endswith(","): skip=False
            continue
        lines.append(line)
    return "\n".join(lines)

def erase_pointees(text):
    for kind in ["GpuWeakPointer","GpuPointer"]:
        pattern=re.compile(r"\b"+kind+r"<"); at=0
        while match:=pattern.search(text,at):
            begin=match.end(); end=begin; depth=1
            while depth:
                depth+=(text[end]=="<")-(text[end]==">");end+=1
            target=text[begin:end-1]
            replacement=("GpuPointer<'a, ()>" if kind=="GpuPointer" else
                "GpuWeakPointer<&'a ()>" if "'a" in target else "GpuWeakPointer<()>")
            text=text[:match.start()]+replacement+text[end:];at=match.start()+len(replacement)
    return text

def layouts(m1n1, reference, out):
    if not out.resolve().is_relative_to((Path.cwd()/"target").resolve()):
        raise SystemExit("--probe-out must be under this checkout's target/")
    out.mkdir(parents=True,exist_ok=True)
    names=[("fw-workqueue.rs",name) for name in ["GpuContextData","RingState","QueueInfo"]]
    names += [("fw-channels.rs","RunWorkQueueMsg")]
    names += [("fw-event.rs",name) for name in ["LinkedListHead","NotifierList","NotifierState","Notifier"]]
    names += [("fw-job.rs",name) for name in ["JobMeta","EncoderParams","TimestampPointers"]]
    names += [("fw-compute.rs",name) for name in ["JobParameters1","JobParameters2","RunCompute"]]
    names += [("fw-microseq.rs",name) for name in ["Attachment","Attachments","StartCompute","FinalizeCompute","Timestamp"]]
    program='''#![allow(dead_code)]
use core::{marker::PhantomData,num::NonZeroU64,sync::atomic::{AtomicU32,AtomicI32,AtomicU64}};
#[repr(C,packed(1))] struct U64(u64);
#[repr(C,packed(1))] struct U32(u32);
#[repr(C,packed(1))] struct Pad<const N:usize>([u8;N]);
#[repr(C)] struct Array<const N:usize,T>([T;N]);
#[repr(C,packed(1))] struct GpuPointer<'a,T:?Sized>(NonZeroU64,PhantomData<&'a T>);
#[repr(C,packed(1))] struct GpuWeakPointer<T:?Sized>(NonZeroU64,PhantomData<*const T>);
#[repr(transparent)] struct EventValue(u32);
#[repr(transparent)] struct OpHeader(u32);
#[repr(u32)] enum CommandType {RunVertex=0,RunFragment=1,RunBlitter=2,RunCompute=3,Barrier=4,InitBuffer=6}
#[repr(u32)] enum PipeType {Vertex=0,Fragment=1,Compute=2}
#[repr(C)] struct Priority(u32,u32,U64,u32,u32,u32);
const MAX_ATTACHMENTS:usize=16;
'''
    measures=[]
    for filename,name in names:
        body=erase_pointees(selected(item((reference/filename).read_text(),name)))
        body=body.replace("::ver","").replace("job::raw::","").replace("workqueue::","").replace("event::","")
        body=re.sub(r"op::[A-Za-z0-9_]+","OpHeader",body)
        fields=re.findall(r"^\s*(?:pub\(crate\) )?([A-Za-z0-9_]+):",body,re.MULTILINE)
        typ=name+("<'static>" if re.search(r"struct "+name+r"<'a>",body) else "")
        program+="\n"+body+"\n"
        measures.append(f'println!("{name}.bytes\\t{{:x}}",core::mem::size_of::<{typ}>());')
        measures += [f'println!("{name}.{field}\\t{{:x}}",core::mem::offset_of!({typ},{field}));' for field in fields]
    program+='fn main(){\n'+'\n'.join(measures)+'\n}'
    source=out/"queue-layout.rs";source.write_text(program)
    subprocess.run(["rustc","--edition=2024",str(source),"-o",str(out/"queue-layout")],check=True,capture_output=True)
    result=subprocess.check_output([str(out/"queue-layout")],text=True)
    (out/"queue-layout.tsv").write_text(result)
    values={name:int(value,16) for name,value in (line.split("\t") for line in result.splitlines())}
    # Compile the unchanged pinned calibration definition for the live vote offset.
    source=out/"globals-layout.rs"
    source.write_text('''#![allow(dead_code)]
#[path="FLOAT"] mod float;
mod gpu {#[path="TYPES"] pub(crate) mod types; #[path="RAW"] pub(crate) mod raw;}
fn main(){println!("{:x}",core::mem::offset_of!(gpu::raw::GlobalsG14V13_5,pending_submissions));}
'''.replace("FLOAT",str((m1n1/"rust/src/float.rs").resolve())).replace("TYPES",str((m1n1/"rust/src/gpu/types.rs").resolve())).replace("RAW",str((m1n1/"rust/src/gpu/raw.rs").resolve())))
    library_name=subprocess.check_output(["rustc","--print","file-names","--crate-name","versions","--crate-type","proc-macro","-"],input=b"",stderr=subprocess.PIPE).decode().strip()
    library=out/library_name
    subprocess.run(["rustc","--crate-name","versions","--crate-type","proc-macro","--edition=2021","--extern","proc_macro",str(m1n1/"rust/versions/src/lib.rs"),"-o",str(library)],check=True,capture_output=True)
    subprocess.run(["rustc","--edition=2021","--extern",f"versions={library}",str(source),"-o",str(out/"globals-layout")],check=True,capture_output=True)
    values["Globals.pending_submissions"]=int(subprocess.check_output([str(out/"globals-layout")],text=True),16)
    expected={"GpuContextData.bytes":0x40,"RingState.bytes":0x70,"QueueInfo.bytes":0xb8,"QueueInfo.gpu_context":0xa4,"RunWorkQueueMsg.bytes":0x40,"RunWorkQueueMsg.work_queue":4,"RunWorkQueueMsg.is_new":0x14,"Notifier.bytes":0xb0,"Notifier.state":0x14,"NotifierState.unk_buf":0x94,"JobParameters1.bytes":0x160,"JobParameters2.bytes":0x60,"RunCompute.bytes":0x31c,"RunCompute.job_params1":0x70,"RunCompute.job_params2":0x1fc,"RunCompute.microsequence":0x1f0,"RunCompute.encoder_params":0x25c,"RunCompute.meta":0x284,"RunCompute.command_time":0x2b0,"RunCompute.timestamp_pointers":0x2b8,"RunCompute.user_timestamp_pointers":0x2c8,"RunCompute.client_sequence":0x2d8,"RunCompute.context_store_req":0x2e1,"RunCompute.unk_flag":0x305,"StartCompute.bytes":0x16c,"StartCompute.unk_flag":0x154,"StartCompute.notifier_buf":0x164,"Timestamp.bytes":0x3c,"FinalizeCompute.bytes":0x7c,"FinalizeCompute.restart_branch_offset":0x58,"FinalizeCompute.unk_flag":0x6d,"Globals.pending_submissions":0x8974}
    for key,value in expected.items():check(values[key],value,key)
    print(f"PASS: {len(values)} compiled primary layout measurements; {len(expected)} required layout assertions")
    return values

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--m1n1",required=True,type=Path)
    parser.add_argument("--aurora-reference",required=True,type=Path)
    parser.add_argument("--probe-out",required=True,type=Path)
    parser.add_argument("--vectors",required=True,type=Path)
    parser.add_argument("--mesa-include",required=True,type=Path)
    args=parser.parse_args()
    for root,files in [(args.m1n1,M1N1_FILES),(args.aurora_reference,AURORA_FILES)]:
        for name,digest in files.items():check(sha256((root/name).read_bytes()).hexdigest(),digest,name)
    probe=layouts(args.m1n1,args.aurora_reference,args.probe_out)
    check(sha256((args.mesa_include/'asahi_drm.h').read_bytes()).hexdigest(),
          '69fe416b7294dfec4794217bd11379effd53caff4e86010bb803f1b34bdf5e89','qualified Mesa UAPI')
    c_fixture=args.probe_out/'compute-uapi-fixture'
    subprocess.run(['cc','-std=c11','-Wall','-Wextra','-Werror','-I',str(args.mesa_include),
                    str(Path(__file__).with_name('compute-uapi-fixture.c')),'-o',str(c_fixture)],check=True,capture_output=True)
    c_records=subprocess.check_output([str(c_fixture)])
    check(len(c_records),128,'actual C compute records')
    sys.dont_write_bytecode=True
    sys.path.insert(0,str((args.m1n1/"proxyclient").resolve()))
    from m1n1.constructutils import Ver, ConstructClass
    from construct import Struct
    Ver.set_version_key("V","V13_5");Ver.set_version_key("G","G14")
    from m1n1.fw.agx import cmdqueue as q,channels as c,microsequence as m
    # The Python class reuses unk_pad twice. Rename only the dictionary key so
    # every unchanged subcon can be built; no byte layout or value is altered.
    fields=[]; count=0
    for field in q.WorkCommandCP.subcon.subcons:
        if field.name=="unk_pad":
            field=(f"unique_pad_{count}" / field.subcon);count+=1
        fields.append(field)
    PrimaryCommand=type("PrimaryCommand",(ConstructClass,),{"subcon":Struct(*fields)})
    def zeroed(cls,tag=None):
        data=bytearray(cls.sizeof())
        if tag is not None:data[:4]=tag.to_bytes(4,"little")
        return cls.parse(bytes(data))
    cases={};counts=Counter()
    for line in args.vectors.read_text().splitlines():
        kind,number,data=line.split("\t");number=int(number)
        if kind=="inputs":cases[number]=[int(v,16) for v in data.split(",")];continue
        counts[kind]+=1
        if kind=="globals-pending":check(int(data,16),probe["Globals.pending_submissions"],kind);continue
        actual=bytes.fromhex(data)
        if kind=='full-params':
            check(actual,c_records[number*64:(number+1)*64],kind+str(number));continue
        if kind=="shared-stamps":
            check(actual,b"".join((slot<<24).to_bytes(4,"little") for slot in range(128)),kind);continue
        private,shared,command,lower,slot,generation,counter,sequence,priority=cases[number]
        entries=256 if number==0 else 0x500
        context=1 if number==0 else 63
        if kind=="ring-state":
            obj=q.CommandQueuePointers();obj.rb_size=entries;expected=obj.build()+bytes(16)
        elif kind=="context":expected=q.GPUContextData().build()
        elif kind=="notifier-list":
            obj=q.JobList();obj.first_job=0;obj.last_head=shared+0xc000;obj.unkptr_10=0;expected=obj.build()
        elif kind=="notifier":
            obj=q.EventControl();obj.event_count_addr=shared+0x14000;obj.submission_id=generation;obj.cur_count=0;obj.unk_10=0x50;expected=obj.build()
        elif kind=="queue-info":
            obj=q.CommandQueueInfo();obj.pointers_addr=shared+0x4000;obj.rb_addr=shared+0x8000;obj.job_list_addr=shared+0xc000;obj.gpu_buf_addr=private+0x18000;obj.gpu_context_addr=shared+0x10000;obj.uuid=generation;obj.set_prio(priority);obj.priority=0;obj.prio5=1;expected=obj.build()
        elif kind=="run-queue":
            obj=c.RunCmdQueueMsg();obj.queue_type=2;obj.cmdqueue_addr=private+0xc000;obj.head=1 if number==0 else 0x4ff;obj.event_number=slot;obj.new_queue=int(number==0);expected=obj.build()
        elif kind in ["command","full-command"]:
            obj=zeroed(PrimaryCommand,3);obj.counter=counter;obj.context_id=context;obj.event_control_addr=private+0x8000
            ci=obj.compute_info;ci.iogpu_deflake_1=lower;ci.encoder=lower+0x20000
            for index in range(2,6):setattr(ci,f"iogpu_deflake_{index}",lower+0x10000+(index-2)*8)
            ci.pipeline_base=0x1100000000;ci.unk_38=0x8c60;ci.unk_58=1
            obj.microsequence_ptr=private+0x4000;obj.microsequence_size=0x268;obj.compute_info2.iogpu_deflake_1=lower;obj.compute_info2.encoder_end=lower+0x2002c
            obj.encoder_params.iogpu_compute_unk44=0xffffffff;obj.encoder_params.unk_1c=1<<32
            obj.job_meta.stamp_addr=m.WrappedPointer(shared+0x18000+slot*4);obj.job_meta.fw_stamp_addr=m.WrappedPointer(private+0x14000+slot*4);obj.job_meta.stamp_value=(slot<<24)+0x100;obj.job_meta.stamp_slot=slot;obj.job_meta.unk_20=1;obj.job_meta.queue_cmd_count=sequence&0xffffffff
            obj.ts_pointers=m.TimeStampPointers(shared+0x1c000,shared+0x1c008);obj.client_sequence=generation&255
            if kind=='full-command':
                record=c_records[number*64:(number+1)*64]
                w=lambda at:int.from_bytes(record[at:at+4],'little')
                d=lambda at:int.from_bytes(record[at:at+8],'little')
                ci.helper_program=w(32);ci.helper_cfg=w(36);ci.helper_arg=d(40)
                ci.encoder=d(8);obj.compute_info2.encoder_end=d(16)
                obj.encoder_params.seq_buffer=d(24);obj.encoder_params.unk_1c=w(4)|((w(4)+1)<<32)
                obj.job_meta.unk_20=int(number!=0)
                obj.user_ts_pointers=m.TimeStampPointers(0xffffffae10001010 if number==0 else 0,0xffffffae10005018 if number==0 else 0)
            expected=obj.build()
            check(len(expected),0x320,"Python tail extent")
            check(actual+bytes(4),expected,kind+str(number));continue
        elif kind in ["microsequence","full-microsequence"]:
            start=zeroed(m.StartComputeCmd,0x29);start.unk_buf_addr=command+0x1c;start.computeinfo_addr=command+0x70;start.stats_ptr=private+0x10000;start.cmdqueue_ptr=private+0xc000;start.context_id=context;start.unk_28=1;start.counter1=generation;start.counter2=sequence&0xffffffff;start.unk_34=sequence>>32;start.computeinfo2_addr=command+0x1fc
            start.attachments[0].address=lower+0x40000;start.attachments[0].size=2;start.attachments[0].unk_c=0x17;start.attachments[0].unk_e=1;start.num_attachments=1;start.unk_flag_addr=command+0x305;start.counter=counter;start.event_ctrl_buf_addr=private+0x80a8
            ts=[]
            for begin in [True,False]:
                obj=zeroed(m.TimestampCmd,0x19);obj.unk_3=0x80 if begin else 0;obj.ts0_addr=command+0x2b0;obj.ts_pointers_addr=command+0x2b8;obj.unk_addr=command+(0x2b8 if begin else 0x2c0);obj.cmdqueue_ptr=private+0xc000;obj.user_ts_pointers_addr=command+0x2c8;obj.unk_ts_addr=command+0x2e1;ts.append(obj.build())
            final=zeroed(m.FinalizeComputeCmd,0x2a);final.unkptr_4=private+0x10000;final.cmdqueue_ptr=private+0xc000;final.context_id=context;final.computeinfo2_addr=command+0x1fc;final.stamp=private+0x14000+slot*4;final.stamp_value=(slot<<24)+0x100;final.restart_branch_offset=-0x1e8;final.unk_60=1;final.unkptr_71=command+0x305
            expected=start.build()+ts[0]+m.WaitForInterruptCmd(0,0x80,0).build()+ts[1]+final.build()+m.EndCmd().build()
        else:raise SystemExit(f"Unknown vector kind {kind}")
        check(actual,expected,kind+str(number))
    check(dict(counts),{kind:2 for kind in ["ring-state","context","notifier-list","notifier","queue-info","run-queue","command","microsequence","full-params","full-command","full-microsequence"]}|{"shared-stamps":1,"globals-pending":1},"vector coverage")
    check("m1n1.setup" in sys.modules,False,"no setup import")
    print(f"PASS: {sum(counts.values())} source/differential vectors; G14/V13.5; no hardware access")
    print("Known normalizations: ring-state driver debug tail16 bytes; Python command extra zero tail4 bytes; duplicate Python padding dictionary keys.")


M1N1_REVISION = "cf37927d6bf47c502136e7d2c9e61f946b0b8745"
AURORA_REVISION = "fc0a069587a6588426d9d9a87b6ad45389ef629d"
M1N1_FILES = {'proxyclient/m1n1/fw/agx/cmdqueue.py': '0cd79ccebab1fa6293096c5bc96dfe701607125d810ed51f88b03b06bcfc6e76', 'proxyclient/m1n1/fw/agx/microsequence.py': 'f210bb9a3496c601abb6edeb55a299c9b4d8e63f77d33abac4fc4186ba1d96ec', 'proxyclient/m1n1/fw/agx/channels.py': 'd1486e64d0b8e60d3272f29cce06a20c564bbf75f89d79b15fb24522132fe60e', 'proxyclient/m1n1/agx/context.py': '0e50a30522b41602fcb071295cfa59718edfbd9431446f16e0f9183fed0b8568', 'rust/src/gpu/raw.rs': '71b2d4f0166f9a52f80d425b4bab5620efc41e5bedc67036e76f9cf40f994264', 'rust/src/gpu/types.rs': '713bc4eb126cf40bc31a20a3994b92d09512d441d7f13450c90394b91a1ef590', 'rust/src/float.rs': 'dfedff9bf79540e5f9dc65eae64c280179e64d9a0f85c8d6bf6284a8397d2ccd', 'rust/versions/src/lib.rs': 'aba56a72ed8c982f7c6143b5f298105c24f5afd337e32ca7049bb7c7b45d89a4'}
AURORA_FILES = {'fw-workqueue.rs': 'c2de33b0a9d21556f9b53a2c029d98f3048a160b71c6d06fb4569898b2045a05', 'fw-channels.rs': '8fdcc6cadd3c8cba46250545d37b899e299c2e2c4b0d5816334cbc95521e7bf6', 'fw-compute.rs': 'f3a55895878df84e0b4303acfdcff93f1a06e88e5ce79a7e6032573f6b798bf5', 'fw-microseq.rs': 'a44f47a9fb169fa45344c0083ff9c7f0120f7d3e6ba8ad1f2817353d578e7947', 'event.rs': '191f7df430ff4cef9d702d47413fb51764f8d20445ee4f4ba0d0ae7eea96cbb1', 'fw-event.rs': '74f01ef2b77ae405d4483a2d318b778c5f049c6bffca5f3d5c4cf158de0f484e', 'fw-types.rs': 'bab31bd58e0516116f081e9956ebfbf0a6a7860e2cbe0560f5dc48e608f86486', 'fw-job.rs': '08f5a0363e536e69da13f1af98e4ec7527db5658491c8864017bbf063546179d', 'queue-compute.rs': '1f2fea1ff14628b69af024e7f939c6a62aebe948b6314ad48d21f679877e9dc7', 'microseq.rs': '9c340cf9d7888cac49b83f179f2b07f5509ded7bfbf6baceeeb451dd45f4dc16', 'hw-t8112.rs': '7136e5f8a9357731299d3c097a61916e01beba0a4798b4a347e5562ab810c639', 'object.rs': 'd11e99def9cd6894d7a061f4f9837be85cf40abbe4cd4280f342027e127ae0f0', 'queue-mod.rs': 'a02f32e3bae2078596b5f4e0cc219d1eea38986f6e66e77ccfe8f04818dcdc13', 'queue-common.rs': 'f9870bc3951ad444d119f1bbc45f20a6d751434e71a4941028b8caf36f57ff5a', 'file.rs': '71bf8e68affd8388d606fe7b85f6a08c9bc6616d614198f359528a787cba9bc4'}

if __name__=="__main__":main()
