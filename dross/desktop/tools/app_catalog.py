"""One catalog and its actual executable closure, with explicit target support."""
from pathlib import Path
import hashlib
DEFAULT=Path(__file__).resolve().parents[1]/'oscar/apps.conf'

def catalog(arch='x86_64', *, native_gpu=False):
    if native_gpu and arch!='aarch64':raise ValueError('native GPU catalog requires aarch64')
    lines=[]
    for line in DEFAULT.read_text().splitlines():
        words=line.split()
        if not words or line.startswith('#'):
            lines.append(line);continue
        if arch=='aarch64' and words[0]=='quake-wgpu':
            if not native_gpu:continue
            words[4]+=',gpu';line=' '.join(words)
        if arch in ('riscv64','aarch64') and words[0]=='quake':
            words[1]='oscar-quakegl';words[3]='640x400';line=' '.join(words)
        lines.append(line)
    if native_gpu:lines.append('wgpudraw oscar-wgpudraw native 480x320 gpu 3D')
    if arch not in ('x86_64','riscv64','aarch64'):raise ValueError('unsupported desktop architecture')
    return ('\n'.join(lines)+'\n').encode()

def entries(text):
    return [line.split() for line in text.decode().splitlines() if line and not line.startswith('#')]

def manifest(programs,source,protocol,arch='x86_64', *, native_gpu=False):
    text=catalog(arch,native_gpu=native_gpu);rows=entries(text);apps={row[1] for row in rows};required=set(apps)
    for row in rows:
        if row[0]=='quake-wgpu':
            required.update(['oscar-quake-wgpu','oscar-quakeserver'])
            if row[2]=='native' and arch not in ('x86_64','aarch64'):required.add('oscar-wgpu-service')
        if row[0]=='six':required.add('six-run')
        if row[0]=='python':required.add('oscar-terminal')
    missing=required-programs.keys()
    if missing:raise ValueError('catalog has no program/helper: '+', '.join(sorted(missing)))
    hardware={row[1] for row in rows if row[0]=='quake-wgpu' or 'gpu' in row[4].split(',')}
    return {'source_sha':source,'protocol':str(protocol),'arch':arch,'apps':sorted(apps),
        'hardware_only_apps':sorted(hardware),'software_apps':sorted(apps-hardware),
        'catalog_sha256':hashlib.sha256(text).hexdigest(),
        'programs':{n:{'bytes':len(d),'sha256':hashlib.sha256(d).hexdigest()}for n,d in programs.items()}}
