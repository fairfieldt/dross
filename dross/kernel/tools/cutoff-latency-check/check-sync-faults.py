#!/usr/bin/env python3
"""Actual GIC/QEMU synchronous terminal paths; never a physical image or Low proof."""
import argparse, hashlib, json, os, re, selectors, socket, struct, subprocess, tempfile, time
from pathlib import Path
ROOT = Path(__file__).resolve().parents[4]
LLVM = Path('/opt/homebrew/opt/llvm/bin')
def sha(p): return hashlib.sha256(p.read_bytes()).hexdigest()
def main():
    p=argparse.ArgumentParser(description=__doc__)
    for name in ['elf','image','work','evidence']: p.add_argument('--'+name,type=Path,required=True)
    a=p.parse_args(); work=a.work.resolve();ev=a.evidence.resolve();elf=a.elf.resolve();image=a.image.resolve()
    assert work.is_relative_to(ROOT/'target') and not work.exists()
    assert 'results' in ev.parts and 'target' not in ev.parts and not ev.exists()
    work.mkdir(parents=True);ev.mkdir(parents=True)
    syms={name:int(addr,16) for addr,kind,name in (line.split() for line in subprocess.check_output([str(LLVM/'llvm-nm'),'-an',str(elf)],text=True).splitlines() if len(line.split())==3)}
    terminal=syms['a64_cutoff_fault_stop']; report={'hardware_actions':0,'physical_eligible':False,'scope':'actual BRK and nested data-abort entry on GIC/QEMU while the real heap lock is held; no MMIO or Low operation; terminal-state observation is finite','inputs':{str(elf):sha(elf),str(image):sha(image)},'terminal_symbol':hex(terminal),'cases':[]}
    def save(): (ev/'manifest.json').write_text(json.dumps(report,indent=2)+'\n')
    def run(case,source,label,expect_terminal):
        serial=ev/(label+'.log');out=bytearray();regs='';pc=None;pstate=None;status=None;sp=None;saved_sp=None;saved_daif=None;x0=None
        with tempfile.TemporaryDirectory(prefix='dross-cutoff-',dir='/tmp') as temp:
            qmp_path=Path(temp)/'q';cmd=['qemu-system-aarch64','-machine','virt,gic-version=3','-accel','hvf','-cpu','host','-smp','1','-m','512M','-kernel',str(source),'-append','dross.cutoff-fatal-test='+case,'-nographic','-monitor','none','-no-reboot','-nic','none','-qmp',f'unix:{qmp_path},server=on,wait=off']
            start=time.monotonic();trigger_at=None
            with subprocess.Popen(cmd,stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.STDOUT)as child,serial.open('wb')as log:
                sel=selectors.DefaultSelector();sel.register(child.stdout,selectors.EVENT_READ)
                try:
                    while time.monotonic()-start<12:
                        if sel.select(.05):
                            data=os.read(child.stdout.fileno(),65536)
                            if data:out.extend(data);log.write(data);log.flush()
                            elif child.poll()is not None:break
                        if trigger_at is None and f'cutoff fault audit: {case} trigger;'.encode()in out:trigger_at=time.monotonic()
                        if trigger_at is not None and time.monotonic()-trigger_at>=.5:break
                        if child.poll()is not None:break
                    if child.poll()is None:
                        with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM)as sock:
                            sock.settimeout(3);sock.connect(str(qmp_path));stream=sock.makefile('rwb',buffering=0)
                            assert 'QMP'in json.loads(stream.readline())
                            def qmp(name,args=None):
                                message={'execute':name,'id':name}
                                if args is not None:message['arguments']=args
                                stream.write(json.dumps(message).encode()+b'\r\n')
                                while True:
                                    value=json.loads(stream.readline())
                                    if value.get('id')==name:
                                        assert 'error'not in value,value
                                        return value.get('return')
                            qmp('qmp_capabilities');qmp('stop');regs=qmp('human-monitor-command',{'command-line':'info registers -a'})
                            (ev/(label+'-registers.txt')).write_text(regs)
                            m=re.search(r'\bPC=(?:0x)?([0-9a-fA-F]+)',regs);pc=int(m[1],16)if m else None
                            m=re.search(r'\bPSTATE=(?:0x)?([0-9a-fA-F]+)',regs);pstate=int(m[1],16)if m else None
                            def reg(name):
                                m=re.search(r'\b'+name+r'=(?:0x)?([0-9a-fA-F]+)',regs);return int(m[1],16)if m else None
                            sp,saved_sp,saved_daif,x0=reg('SP'),reg('X09'),reg('X10'),reg('X00')
                finally:
                    if child.poll()is None:child.terminate()
                    try:status=child.wait(timeout=3)
                    except subprocess.TimeoutExpired:child.kill();status=child.wait()
                    sel.close()
        text=out.decode(errors='replace');panic='panic on cpu'in text or'panicked at'in text
        checks={'trigger':trigger_at is not None,'pc_in_terminal_loop':pc in [terminal+8,terminal+12],'I_F_masked':pstate is not None and pstate&0xc0==0xc0,'no_panic_reporting':not panic,'no_return_or_shutdown':'aarch64: shutdown'not in text and'system: exit requested'not in text,'no_stack_descent':sp is not None and sp==saved_sp,'saved_I_F':saved_daif is not None and saved_daif&0xc0==(0x80 if case=='window'else 0xc0),'nested_tag':case!='nested' or x0==0x1001}
        verdict=all(checks.values())if expect_terminal else (checks['trigger']and panic and not checks['pc_in_terminal_loop'])
        report['cases'].append(dict(case=case,label=label,command=cmd,expect_terminal=expect_terminal,checks=checks,passed=verdict,pc=hex(pc)if pc is not None else None,pstate=hex(pstate)if pstate is not None else None,sp=hex(sp)if sp is not None else None,saved_sp=hex(saved_sp)if saved_sp is not None else None,saved_daif=hex(saved_daif)if saved_daif is not None else None,x0=hex(x0)if x0 is not None else None,process_status=status,seconds=time.monotonic()-start,serial_sha256=sha(serial)));save();print(label,verdict,checks,flush=True)
        assert verdict,label
    for case in ['window','urgent','nested']:run(case,image,case,True)
    run('inactive',image,'inactive',False)
    # Negative control changes only the marker-active CBNZ to NOP in a private
    # CPU-only ELF/image, preserving every other instruction and source file.
    dis=subprocess.check_output([str(LLVM/'llvm-objdump'),'-d','--no-show-raw-insn','--disassemble-symbols=a64_kernel_sync',str(elf)],text=True)
    branches=[int(pc,16)for pc,dest in re.findall(r'^([0-9a-f]+):\s+cbnz\s+w0,\s+0x([0-9a-f]+)',dis,re.M)if int(dest,16)==terminal];assert len(branches)==1,dis
    data=bytearray(elf.read_bytes());phoff=struct.unpack_from('<Q',data,32)[0];width,count=struct.unpack_from('<HH',data,54);offset=None
    for n in range(count):
        typ,flags,off,va,pa,filesz,memsz,align=struct.unpack_from('<IIQQQQQQ',data,phoff+n*width)
        if typ==1 and va<=branches[0]<va+filesz:offset=off+branches[0]-va
    assert offset is not None;old=bytes(data[offset:offset+4]);assert int.from_bytes(old,'little')&0x7f00001f==0x35000000
    data[offset:offset+4]=bytes.fromhex('1f2003d5');control=work/'marker-bypass.elf';control.write_bytes(data);control_image=work/'marker-bypass.Image'
    subprocess.run(['python3','-B',str(ROOT/'dross/aarch64/image.py'),str(control),str(control_image)],check=True,stdout=subprocess.PIPE)
    report['rejected_control']={'instruction_va':hex(branches[0]),'before_bytes':old.hex(),'after_bytes':'1f2003d5','elf_sha256':sha(control),'image_sha256':sha(control_image),'source_mutations':0};save()
    run('window',control_image,'marker-bypass',False)
    report['passed']=True;save()
if __name__=='__main__':main()
