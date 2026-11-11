#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
"""Offline qualified-Mesa/G14 firmware render layout and encoding checks.

No network, m1n1.setup, hardware-facing constructors, MMIO or device connection.
"""
import argparse
import importlib.util
from pathlib import Path
from hashlib import sha256
from collections import Counter
from types import SimpleNamespace
import re
import struct
import subprocess
import sys

def check(actual,expected,label):
    if actual==expected:return
    if isinstance(actual,bytes) and isinstance(expected,bytes):
        offset=next((i for i,(a,b) in enumerate(zip(actual,expected)) if a!=b),min(len(actual),len(expected)))
        raise SystemExit(f"FAIL {label}: byte {offset:#x}; lengths {len(actual):#x}/{len(expected):#x}")
    raise SystemExit(f"FAIL {label}: {actual!r} != {expected!r}")

def layouts(args,helper):
    reference=args.aurora_reference;common=args.common_reference;out=args.probe_out
    if not out.resolve().is_relative_to((Path.cwd()/"target").resolve()):raise SystemExit("--probe-out must be under this checkout's target/")
    out.mkdir(parents=True,exist_ok=True)
    program='''#![allow(dead_code,unused_imports)]
use core::{marker::PhantomData,num::NonZeroU64,sync::atomic::{AtomicU32,AtomicI32,AtomicU64}};
#[repr(C,packed(1))] struct U64(u64); #[repr(C,packed(1))] struct U32(u32);
#[repr(C,packed(1))] struct Pad<const N:usize>([u8;N]); #[repr(C)] struct Array<const N:usize,T>([T;N]);
#[repr(C,packed(1))] struct GpuPointer<'a,T:?Sized>(NonZeroU64,PhantomData<&'a T>);
#[repr(C,packed(1))] struct GpuWeakPointer<T:?Sized>(NonZeroU64,PhantomData<*const T>);
#[repr(transparent)] struct EventValue(u32); #[repr(transparent)] struct OpHeader(u32); #[repr(transparent)] struct F32(u32);
#[repr(u32)] enum CommandType {RunVertex=0,RunFragment=1,RunBlitter=2,RunCompute=3,Barrier=4,InitBuffer=6}
const MAX_ATTACHMENTS:usize=16;
'''
    modules=[('job',common/'fw-job.rs',['JobMeta','EncoderParams','TimestampPointers']),('buffer',reference/'drivers-gpu-drm-asahi-fw-buffer.rs',['BlockControl','Counter','Stats','Info','Scene','InitBuffer']),('vertex',reference/'drivers-gpu-drm-asahi-fw-vertex.rs',['TilingParameters','JobParameters1','JobParameters2','RunVertex']),('fragment',reference/'drivers-gpu-drm-asahi-fw-fragment.rs',['BackgroundProgram','EotProgram','ArrayAddr','AuxFBInfo','JobParameters1','JobParameters2','JobParameters3','RunFragment']),('microseq',common/'fw-microseq.rs',['Attachment','Attachments','StartVertex','FinalizeVertex','StartFragment','FinalizeFragment']),('workqueue',common/'fw-workqueue.rs',['Barrier'])]
    measurements=[]
    for group,path,names in modules:
        source=path.read_text();program+=f'mod {group} {{use super::*;\n'
        for name in names:
            body=helper.erase_pointees(helper.selected(helper.item(source,name))).replace('::ver','').replace('job::raw::','job::').replace('workqueue::CommandType','CommandType')
            body=re.sub(r'op::[A-Za-z0-9_]+','OpHeader',body);program+='\n'+body+'\n'
            typ=group+'::'+name+("<'static>" if re.search(r'struct '+name+r"<'a>",body) else '')
            measurements.append(f'println!("{group}.{name}.bytes\\t{{:x}}",core::mem::size_of::<{typ}>());')
            for field in re.findall(r'^\s*pub\(crate\) ([A-Za-z0-9_]+):',body,re.MULTILINE):measurements.append(f'println!("{group}.{name}.{field}\\t{{:x}}",core::mem::offset_of!({typ},{field}));')
        program+='}\n'
    # Measure the actual version-selected DeviceControl discriminant. Python's
    # GrowTVBAck tag is stale for13.5; never normalize to it on the device.
    channels=(common/'fw-channels.rs').read_text();begin=channels.index('#[repr(C, u32)]',channels.index('// TODO: clean up'))
    start=channels.index('{',begin);end=start+1;depth=1
    while depth:depth+=(channels[end]=='{')-(channels[end]=='}');end+=1
    enum=helper.erase_pointees(helper.selected(channels[begin:end])).replace('::ver','')
    program+='const DEVICECONTROL_SZ:usize=0x3c;\n'+enum+'\n'
    program+='fn main(){\n'+'\n'.join(measurements)+'''\nlet ack=DeviceControlMsg::GrowTVBAck {unk_4:1,buffer_slot:0,vm_slot:1,counter:19,subpipe:0,halt_count:U64(0),__pad:Pad([0;32])};
println!("DeviceControl.GrowTVBAck.tag\\t{:x}",unsafe {(&ack as *const DeviceControlMsg).cast::<u32>().read()});
}\n'''
    source=out/'render-layout.rs';source.write_text(program)
    command=['rustc','--edition=2024',str(source),'-o',str(out/'render-layout')]
    result=subprocess.run(command,capture_output=True,text=True)
    (out/'render-layout-build.log').write_text(result.stdout+result.stderr)
    if result.returncode:raise SystemExit(result.stderr)
    raw=subprocess.check_output([str(out/'render-layout')],text=True);(out/'render-layout.tsv').write_text(raw)
    probe={name:int(value,16) for name,value in (line.split('\t') for line in raw.splitlines())}
    schema=Path(__file__).resolve().parents[1]/'src/render/layout.rs';declared={}
    for module,body in re.findall(r'pub\(super\) mod (\w+)\s*\{([^}]+)\}',schema.read_text()):
        for name,value in re.findall(r'pub const (\w+): usize = (0x[0-9a-f]+);',body):declared[module+'.'+name]=int(value,16)
    expected={}
    for name,value in probe.items():
        if name=='DeviceControl.GrowTVBAck.tag':continue
        group,record,field=name.split('.');module=group+'_'+''.join(('_'+c.lower()) if c.isupper() else c for c in record).lstrip('_');expected[module+'.'+field.upper()]=value
    check(declared,expected,'complete compiled Rust render field schema')
    check(probe['DeviceControl.GrowTVBAck.tag'],0xe,'13.5 GrowTVBAck tag')
    print(f'PASS: {len(expected)} complete compiled field/size comparisons; GrowTVBAck tag0xe')
    return probe

def parameters(data):
    word=lambda o:struct.unpack_from('<I',data,o)[0]
    wide=lambda o:struct.unpack_from('<Q',data,o)[0]
    helper=lambda o:SimpleNamespace(binary=word(o),cfg=word(o+4),data=wide(o+8))
    zls=lambda o:SimpleNamespace(base=wide(o),comp=wide(o+8),stride=word(o+16),comp_stride=word(o+20))
    program=lambda o:SimpleNamespace(usc=word(o),rsrc=word(o+4))
    width,height,layers,samplers=struct.unpack_from('<HHHH',data,148)
    uw,uh,samples,sample_size=data[156:160]
    return SimpleNamespace(flags=word(0),zls_pixels=word(4),vdm=wide(8),vh=helper(16),fh=helper(32),scissor=wide(48),dbias=wide(56),query=wide(64),depth=zls(72),stencil=zls(96),zls_ctrl=wide(120),multisample=wide(128),sampler_heap=wide(136),ppp_ctrl=word(144),width=width,height=height,layers=layers,samplers=samplers,uw=uw,uh=uh,samples=samples,sample_size=sample_size,merge_x=word(160),merge_y=word(164),bg=program(168),eot=program(176),partial_bg=program(184),partial_eot=program(192),clear_depth=word(200),clear_stencil=word(204))

def plan(p):
    align=lambda n,a:(n+a-1)&~(a-1)
    tx=(p.width+31)//32;ty=(p.height+31)//32;mx=align((tx+3)//4,4);my=align((ty+3)//4,4);ux=32//p.uw;uy=32//p.uh
    rgn=align(5*mx*my*ux*uy,4)//4;tpc=8*ux*uy*mx*my//4
    return SimpleNamespace(tx=tx,ty=ty,tiles=tx*ty,mx=mx,my=my,ux=mx*ux,uy=my*uy,rgn=rgn,tpc=4*tpc*16*p.layers,tpc_stride=tpc,blocks=align((tx*ty+127)//128,8),utile=((p.uw//16)<<12)|((p.uh//16)<<14)|{1:0,2:1,4:2}[p.samples],tib=(p.sample_size*p.uw*p.uh*p.samples+2047)//2048,tile_config=0x280|int(p.layers>1)|(0x10000 if p.flags&2 else 0))

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    for name in ['m1n1','aurora-reference','common-reference','mesa-include','probe-out','vectors']:parser.add_argument('--'+name,required=True,type=Path)
    args=parser.parse_args()
    for root,files in [(args.m1n1,M1N1_FILES),(args.aurora_reference,AURORA_FILES),(args.common_reference,COMMON_FILES)]:
        for name,digest in files.items():check(sha256((root/name).read_bytes()).hexdigest(),digest,name)
    check(sha256((args.mesa_include/'asahi_drm.h').read_bytes()).hexdigest(),MESA_HEADER_SHA,'qualified Mesa header')
    spec=importlib.util.spec_from_file_location('queue_checks',Path(__file__).with_name('check-queue.py'));helper=importlib.util.module_from_spec(spec);spec.loader.exec_module(helper)
    probe=layouts(args,helper)
    csource=Path(__file__).with_name('render-uapi-fixture.c');executable=args.probe_out/'render-uapi-fixture'
    subprocess.run(['cc','-std=c11','-Wall','-Wextra','-Werror','-I',str(args.mesa_include),str(csource),'-o',str(executable)],check=True,capture_output=True)
    cbytes=subprocess.check_output([str(executable)]);check(len(cbytes),480,'actual-C two-record extent');(args.probe_out/'render-uapi.bin').write_bytes(cbytes)
    sys.dont_write_bytecode=True;sys.path.insert(0,str((args.m1n1/'proxyclient').resolve()))
    from m1n1.constructutils import Ver
    Ver.set_version_key('V','V13_5');Ver.set_version_key('G','G14')
    from m1n1.fw.agx import cmdqueue as q,microsequence as m,channels as c
    def zero(cls,tag=None):
        raw=bytearray(cls.sizeof())
        if tag is not None:raw[:4]=tag.to_bytes(4,'little')
        return cls.parse(bytes(raw))
    def f32(bits):return struct.unpack('<f',bits.to_bytes(4,'little'))[0]
    def background(program):return m.Start3DClearPipelineBinding(program.rsrc,program.usc)
    def eot(program):return m.Start3DStorePipelineBinding(program.rsrc,program.usc)
    def aux(p):return m.AuxFBInfo(0xc000|(p.flags&0x40000),0,p.width,p.height)
    def attachments(count):
        result=[]
        for address,size in [(0x1800000000,65537),(0x1800020000,16384)][:count]:
            a=m.Attachment(address,(size+127)//128,0x17,1);result.append(a)
        return result+[zero(m.Attachment) for _ in range(16-count)]
    def timestamps(command,fragment,begin):
        t=zero(m.TimestampCmd,0x19);t.unk_3=0x80 if begin else 0
        t.ts0_addr=command+(0x918 if fragment else 0x5b4);t.ts_pointers_addr=command+(0x920 if fragment else 0x5bc);t.unk_addr=t.ts_pointers_addr+(0 if begin else 8)
        t.cmdqueue_ptr=0xffffffa000010000 if fragment else 0xffffffa00000c000;t.user_ts_pointers_addr=command+(0x930 if fragment else 0x5cc);t.unk_ts_addr=command+(0x949 if fragment else 0x5e5);return t.build()
    counts=Counter();params={}
    for line in args.vectors.read_text().splitlines():
        kind,number,data=line.split('\t');number=int(number);actual=bytes.fromhex(data);counts[kind]+=1
        if kind=='mesa':check(actual,cbytes[number*240:(number+1)*240],'actual-C render input');params[number]=parameters(actual);continue
        p=params[number];t=plan(p);vm=1 if number==0 else 63;slot=0 if number==0 else 126;vs=3 if number==0 else 127;fs=5 if number==0 else 126
        vtarget=(vs<<24)+0x100;ftarget=(fs<<24)+0x100;vseq=7 if number==0 else 0x1122334455667788;fseq=9 if number==0 else 0xfedcba9876543210
        vc=0xffffffa600004000;fc=0xffffffa600008000;vms=0xffffffa000004000;fms=0xffffffa000014000;vinfo=0xffffffa00000c000;finfo=0xffffffa000010000
        info=0xffffffa000040000;scene=0xffffffa800040000;kbuf=0xffffffa800044000;notifier=0xffffffa000008000;tilemap=0x1600040000;heap=0x1600000000;preempt=0x1600010000;tpc=0x1700000000;auxfb=0x1600020000
        vshared=0xffffffa800004000;fshared=0xffffffa800008000;vfw=0xffffffa000018000;ffw=0xffffffa00001c000;vstats=0xffffffa000020004;fstats=0xffffffa000028008
        generation=0x11223344
        if kind=='tiling':
            obj=zero(m.TilingParameters);obj.size1=t.rgn;obj.unk_4=0x88;obj.unk_8=p.ppp_ctrl;obj.x_max=p.width-1;obj.y_max=p.height-1;obj.tile_count=((t.ty-1)<<12)|(t.tx-1);obj.x_blocks=3*t.mx|((2*t.mx)<<9)|(t.mx<<18);obj.y_blocks=3*t.my|((2*t.my)<<9)|(t.my<<18);obj.size2=t.mx*t.my;obj.size3=t.tpc_stride;obj.unk_24=0x100;obj.unk_28=0xe000|(p.layers-1) if p.layers>1 else 0x8000;obj.helper_cfg=p.vh.cfg;expected=obj.build()+bytes(0x70)
        elif kind=='tvb-info':
            obj=zero(m.BufferManagerInfo);obj.cur_id=0xffffffff;obj.page_list_addr=0x1900000000;obj.page_list_size=256;obj.page_count=t.blocks*4;obj.unk_30=16;obj.block_count=t.blocks;obj.block_list_addr=0x1900008000;obj.block_ctl_addr=0xffffffa800050000;obj.last_page=t.blocks*4-1;obj.block_size=0x20000;obj.counter_addr=0xffffffa800054000;obj.unk_80=1;obj.unk_84=64;obj.unk_88=20;expected=obj.build()
        elif kind=='scene':
            obj=zero(m.BufferThing);obj.unkptr_18=0x1900010000;obj.bm_misc_addr=0xffffffa800058000;expected=obj.build()
        elif kind=='init-buffer':
            obj=zero(q.WorkCommandInitBM,6);obj.context_id=vm;obj.buffer_mgr_slot=slot;obj.unk_10=t.blocks;obj.buffer_mgr_addr=info;obj.stamp_value=vtarget;expected=obj.build()
        elif kind in ['barrier','submission-barrier']:
            obj=zero(q.WorkCommandBarrier,4);obj.stamp_addr=vfw;obj.wait_value=vtarget;obj.event=vs;obj.stamp_self=ftarget;obj.uuid=0xffffbbbb if kind=='submission-barrier' else 0;expected=obj.build()+struct.pack('<I',int(kind=='submission-barrier'))+bytes(28)
        elif kind=='grow-ack':
            obj=c.DC_Any();obj.msg_type=probe['DeviceControl.GrowTVBAck.tag'];obj.data=struct.pack('<IIIIIQ',1,slot,vm,19,0,0x1122334455667788)+bytes(16);expected=obj.build()
        elif kind=='block-control':
            obj=m.BufferManagerBlockControl();obj.total=t.blocks;obj.wptr=t.blocks;obj.unk=0;expected=obj.build()
        elif kind=='buffer-stats':expected=bytes(0x20)+struct.pack('<I',1)+bytes(0x1c)
        elif kind=='vertex':
            obj=zero(q.WorkCommandTA,0);obj.counter=2;obj.context_id=vm;obj.event_control_addr=notifier;obj.buffer_mgr_slot=slot;obj.buffer_mgr_addr=info;obj.buf_thing_addr=scene;obj.unk_emptybuf_addr=kbuf
            a=obj.struct_2;a.unk_0=0x200;a.unk_8=a.unk_c=0x1e3ce508;a.tvb_tilemap=tilemap;a.tpc=tpc;a.tvb_heapmeta_addr=heap|1<<63;a.iogpu_unk_54=0x6b0003;a.iogpu_unk_55=0x3a0012;a.iogpu_unk_56=1;a.unk_48=t.utile;a.unk_50=p.multisample;a.tvb_heapmeta_addr2=heap+0x200;a.iogpu_deflake_1=preempt;a.iogpu_deflake_2=preempt+0x540;a.unk_80=1;a.iogpu_deflake_3=(preempt+0x7c0)|(1<<50);a.encoder_addr=p.vdm;a.pipeline_base=0x1100000000;a.unk_f8=0x8c60;a.helper_program=p.vh.binary;a.helper_arg=p.vh.data;a.unk_118=0x1c
            # Reuse the already-compared primary tiling subrecord.
            raw_tiling=next(bytes.fromhex(v.split('\t')[2]) for v in args.vectors.read_text().splitlines() if v.startswith(f'tiling\t{number}\t'))
            obj.tiling_params=m.TilingParameters.parse(raw_tiling[:0x30]);obj.unkptr_45c=tpc;obj.tvb_size=t.tpc;obj.microsequence_ptr=vms;obj.microsequence_size=0x290;obj.ev_3d=fs;obj.stamp_value=ftarget
            a=obj.struct_3;a.iogpu_deflake_1=preempt;a.unk_53c=0xffffffff;a.sampler_array=p.sampler_heap;a.sampler_count=p.samplers;a.sampler_max=p.samplers+1;a.unk_550=[0,0,0,0,int(bool(p.flags&1)),0];a.stamp1_addr=m.WrappedPointer(vshared);a.stamp2_addr=m.WrappedPointer(vfw);a.stamp_value=vtarget;a.ev_ta=vs;a.unk_584=1;a.queue_cmd_count=vseq&0xffffffff
            obj.ts_pointers=m.TimeStampPointers(0xffffffa80000c000,0xffffffa80000c008);obj.user_ts_pointers=m.TimeStampPointers(0 if number==0 else 0xffffffae10000000,0 if number==0 else 0xffffffae10004008);obj.client_sequence=generation&255
            expected=obj.build();check(len(expected),0x61c,'Python vertex tail extent');check(actual+bytes(20),expected,kind+str(number));continue
        elif kind=='fragment':
            obj=zero(q.WorkCommand3D,1);obj.counter=1;obj.context_id=vm;obj.microsequence_ptr=fms;obj.microsequence_size=0x2e0;obj.event_control_addr=notifier;obj.buffer_mgr_addr=info;obj.buf_thing_addr=scene;obj.unk_emptybuf_addr=kbuf;obj.tvb_tilemap=tilemap;obj.unk_40=p.multisample;obj.unk_48=p.samples;obj.tile_blocks_y=t.my;obj.tile_blocks_x=t.mx;obj.merge_upper_x=f32(p.merge_x);obj.merge_upper_y=f32(p.merge_y);obj.tile_count=t.tiles
            a=obj.struct_2;a.unk_0=t.utile;a.clear_pipeline=background(p.bg);a.unk_18=p.multisample;a.scissor_array=p.scissor;a.depth_bias_array=p.dbias;a.aux_fb=aux(p);a.depth_dimensions=p.zls_pixels;a.visibility_result_buffer=p.query;a.depth_flags=p.zls_ctrl;a.unk_58_g14_0=0x4040404;a.depth_buffer_ptr1=a.depth_buffer_ptr2=p.depth.base;a.stencil_buffer_ptr1=a.stencil_buffer_ptr2=p.stencil.base;a.unk_78=[p.depth.stride,p.depth.stride,p.stencil.stride,p.stencil.stride]
            a.depth_aux_buffer_ptr1=a.depth_aux_buffer_ptr2=p.depth.comp;a.unk_a0=a.unk_b0=p.depth.comp_stride;a.stencil_aux_buffer_ptr1=a.stencil_aux_buffer_ptr2=p.stencil.comp;a.unk_c0=a.unk_d0=p.stencil.comp_stride;a.tvb_tilemap=tilemap;a.tvb_heapmeta_addr=heap+0x200;a.unk_e8=(4*t.rgn)<<24;a.tvb_heapmeta_addr2=heap;a.unk_f8=t.tile_config;a.aux_fb_ptr=auxfb;a.pipeline_base=0x1100000000;a.unk_140=0x8c60;a.helper_program=p.fh.binary;a.helper_arg=p.fh.data;a.unk_158=0x1c
            a=obj.struct_1;a.store_pipeline_bind=p.eot.rsrc;a.store_pipeline_addr=p.eot.usc;a.merge_upper_x=f32(p.merge_x);a.merge_upper_y=f32(p.merge_y);a.tile_blocks_y=t.uy;a.tile_blocks_x=t.ux;a.tile_counts=((t.ty-1)<<12)|(t.tx-1);a.unk_2c=t.tib;a.depth_clear_val1=f32(p.clear_depth);a.stencil_clear_val1=p.clear_stencil&255;a.unk_35=(p.clear_stencil>>8)&255;a.unk_36=p.clear_stencil>>16;a.unk_3c=1;a.helper_cfg=p.fh.cfg
            a=obj.struct_3;a.depth_bias_array=m.Start3DArrayAddr(p.dbias);a.scissor_array=m.Start3DArrayAddr(p.scissor);a.visibility_result_buffer=p.query;a.unk_reload_pipeline=background(p.partial_bg);a.reload_pipeline=background(p.partial_bg);a.depth_flags=p.zls_ctrl;a.unk_290=0x4040404;a.depth_buffer_ptr1=a.depth_buffer_ptr2=a.depth_buffer_ptr3=p.depth.base;a.unk_2a0=p.depth.stride;a.unk_2a8=p.depth.comp_stride;a.depth_aux_buffer_ptr=p.depth.comp;a.stencil_buffer_ptr1=a.stencil_buffer_ptr2=a.stencil_buffer_ptr3=p.stencil.base;a.unk_2d0=p.stencil.stride;a.unk_2d8=p.stencil.comp_stride;a.stencil_aux_buffer_ptr=p.stencil.comp;a.aux_fb_unk0=t.tib;a.aux_fb=aux(p);a.s2_unk_f8=t.tile_config;a.unk_partial_store_pipeline=eot(p.partial_eot);a.partial_store_pipeline=eot(p.partial_eot);a.depth_clear_val2=f32(p.clear_depth);a.stencil_clear_val2=p.clear_stencil&255;a.unk_375=(p.clear_stencil>>8)&255;a.unk_376=p.clear_stencil>>16;a.unk_378=p.sample_size;a.depth_dimensions=p.zls_pixels
            a=obj.struct_6;a.unk_1c=0xffffffff;a.sampler_array=p.sampler_heap;a.sampler_count=p.samplers;a.sampler_max=p.samplers+1;a.unk_30=int(bool(p.flags&2));a.unk_34=1
            a=obj.struct_7;a.stamp1_addr=m.WrappedPointer(fshared);a.stamp2_addr=m.WrappedPointer(ffw);a.stamp_value=ftarget;a.ev_3d=fs;a.unk_24=1;a.queue_cmd_count=fseq&0xffffffff;obj.unk_buf2.unk_10=1
            obj.ts_pointers=m.TimeStampPointers(0xffffffa80000c010,0xffffffa80000c018);obj.user_ts_pointers=m.TimeStampPointers(0 if number==0 else 0xffffffae10008010,0 if number==0 else 0xffffffae1000c018);obj.client_sequence=generation&255
            expected=obj.build();check(len(expected),0x974,'Python fragment tail extent');check(actual+bytes(8),expected,kind+str(number));continue
        elif kind=='vertex-ms':
            a=zero(m.StartTACmd,0x22);a.tiling_params_addr=vc+0x3c4;a.struct2_addr=vc+0x40;a.buffer_mgr_addr=info;a.buf_thing_addr=scene;a.stats_ptr=vstats;a.cmdqueue_ptr=vinfo;a.context_id=vm;a.unk_38=1;a.submission_id=generation;a.buffer_mgr_slot=slot;a.unk_48=vseq;a.struct3_addr=vc+0x488;a.unkptr_5c=vc+0x59c;a.counter=2;a.unkptr_180=notifier+0xa8;a.unk_178=1
            start=bytearray(a.build());att=b''.join(v.build() for v in attachments(1))+struct.pack('<I',1);start[0x70:0x174]=att
            f=zero(m.FinalizeTACmd,0x23);f.buf_thing_addr=scene;f.buffer_mgr_addr=info;f.stats_ptr=vstats;f.cmdqueue_ptr=vinfo;f.context_id=vm;f.struct3_addr=vc+0x488;f.stamp_addr=vfw;f.stamp_value=vtarget;f.restart_branch_offset=-0x208;f.unk_70=1
            expected=bytes(start)+timestamps(vc,False,True)+m.WaitForInterruptCmd(1,0,0).build()+timestamps(vc,False,False)+f.build()+m.EndCmd().build()
        elif kind=='fragment-ms':
            a=zero(m.Start3DCmd,0x24);a.struct1_addr=fc+0x3c8;a.struct2_addr=fc+0x80;a.buf_thing_addr=scene;a.stats_ptr=fstats;a.busy_flag_ptr=fc+0x888;a.struct6_addr=fc+0x88c;a.struct7_addr=fc+0x8c8;a.cmdqueue_ptr=finfo;a.workitem_ptr=fc;a.context_id=vm;a.unk_50=1;a.submission_id=generation;a.buffer_mgr_slot=slot;a.queue_cmd_count=fseq;a.unk_buf_ptr=fc+0x770;a.unk_buf2_ptr=fc+0x900;a.attachments=attachments(2);a.num_attachments=2;a.counter=1;a.unkptr_19c=notifier+0xa8
            f=zero(m.Finalize3DCmd,0x25);f.stamp_addr=ffw;f.stamp_value=ftarget;f.buf_thing_addr=scene;f.buffer_mgr_addr=info;f.unk_2c=1;f.stats_ptr=fstats;f.struct7_addr=fc+0x8c8;f.busy_flag_ptr=fc+0x888;f.cmdqueue_ptr=finfo;f.workitem_ptr=fc;f.unk_5c=vm;f.unk_buf_ptr=fc+0x770;f.restart_branch_offset=-0x228;f.unk_98=1
            expected=a.build()+timestamps(fc,True,True)+m.WaitForInterruptCmd(0,1,0).build()+timestamps(fc,True,False)+f.build()+m.EndCmd().build()
        else:raise SystemExit(f'Unknown vector kind {kind}')
        check(actual,expected,kind+str(number))
    check(dict(counts),{kind:2 for kind in ['mesa','tiling','vertex','fragment','vertex-ms','fragment-ms','barrier','submission-barrier','tvb-info','scene','init-buffer','grow-ack','block-control','buffer-stats']},'vector coverage')
    check('m1n1.setup' in sys.modules,False,'no setup import')
    print(f'PASS: {sum(counts.values())} complete render/source/UAPI vectors; no hardware access')
    print('Known reference differences: larger Python vertex/fragment zero tails; Python stale GrowTVBAck tag; opaque Python attachment/tiling/barrier padding grouped differently.')
MESA_HEADER_SHA="69fe416b7294dfec4794217bd11379effd53caff4e86010bb803f1b34bdf5e89"
M1N1_FILES={'proxyclient/m1n1/fw/agx/cmdqueue.py': '0cd79ccebab1fa6293096c5bc96dfe701607125d810ed51f88b03b06bcfc6e76', 'proxyclient/m1n1/fw/agx/microsequence.py': 'f210bb9a3496c601abb6edeb55a299c9b4d8e63f77d33abac4fc4186ba1d96ec', 'proxyclient/m1n1/fw/agx/channels.py': 'd1486e64d0b8e60d3272f29cce06a20c564bbf75f89d79b15fb24522132fe60e', 'proxyclient/m1n1/agx/context.py': '0e50a30522b41602fcb071295cfa59718edfbd9431446f16e0f9183fed0b8568', 'rust/src/gpu/raw.rs': '71b2d4f0166f9a52f80d425b4bab5620efc41e5bedc67036e76f9cf40f994264', 'rust/src/gpu/types.rs': '713bc4eb126cf40bc31a20a3994b92d09512d441d7f13450c90394b91a1ef590', 'rust/src/float.rs': 'dfedff9bf79540e5f9dc65eae64c280179e64d9a0f85c8d6bf6284a8397d2ccd', 'rust/versions/src/lib.rs': 'aba56a72ed8c982f7c6143b5f298105c24f5afd337e32ca7049bb7c7b45d89a4'}
AURORA_FILES={'drivers-gpu-drm-asahi-float.rs':'34c3e024fd45d3d7b22951042af5275c9057d5786da4956000a8af2f33e917ae','drivers-gpu-drm-asahi-queue-render.rs': 'ba26661775f7f293890e87b1f6a1aa607516b5e05c43ff778d86d117a6d6d651', 'drivers-gpu-drm-asahi-fw-vertex.rs': '0b1be093990266e1ef1016e0cee8b4807f72534ab8f14b28d9cd06f57e09a485', 'drivers-gpu-drm-asahi-fw-fragment.rs': '206df1a537245861bbdabe784c4991428749ad20808e392c1c6e1a14f05442e6', 'drivers-gpu-drm-asahi-fw-buffer.rs': 'ddaca02124eec369d47561615eb73e672bb94457cf0ed2b1fadadff6f0e16416', 'drivers-gpu-drm-asahi-buffer.rs': '8df5752f9d6db423d13b3fc0c91cd13dee3a987434f629f34b42800af9b7bcfe', 'include-uapi-drm-asahi_drm.h': '2c0e4d2da6493d26f9c0d0b6ac61db022902ebf53b004f5ce753b2b7e83ac9c6'}
COMMON_FILES={'fw-job.rs': '08f5a0363e536e69da13f1af98e4ec7527db5658491c8864017bbf063546179d', 'fw-microseq.rs': 'a44f47a9fb169fa45344c0083ff9c7f0120f7d3e6ba8ad1f2817353d578e7947', 'fw-workqueue.rs': 'c2de33b0a9d21556f9b53a2c029d98f3048a160b71c6d06fb4569898b2045a05', 'fw-channels.rs': '8fdcc6cadd3c8cba46250545d37b899e299c2e2c4b0d5816334cbc95521e7bf6', 'fw-types.rs': 'bab31bd58e0516116f081e9956ebfbf0a6a7860e2cbe0560f5dc48e608f86486', 'object.rs': 'd11e99def9cd6894d7a061f4f9837be85cf40abbe4cd4280f342027e127ae0f0', 'queue-mod.rs': 'a02f32e3bae2078596b5f4e0cc219d1eea38986f6e66e77ccfe8f04818dcdc13', 'hw-t8112.rs': '7136e5f8a9357731299d3c097a61916e01beba0a4798b4a347e5562ab810c639'}

if __name__=="__main__":main()
