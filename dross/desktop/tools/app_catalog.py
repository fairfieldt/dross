"""One catalog and its actual executable closure, with explicit target support."""
from pathlib import Path
import hashlib
DEFAULT=Path(__file__).resolve().parents[1]/'oscar/apps.conf'

def catalog(arch='x86_64'):
    lines=[]
    for line in DEFAULT.read_text().splitlines():
        words=line.split()
        if not words or line.startswith('#'):
            lines.append(line);continue
        if arch=='aarch64' and words[0]=='quake-wgpu':continue
        if arch=='riscv64' and words[0]=='quake-wgpu':
            words[1]='oscar-quake-wgpusession';words[2]='linux';words[4]='-';line=' '.join(words)
        if arch in ('riscv64','aarch64') and words[0]=='quake':
            words[1]='oscar-quakegl';words[3]='640x400';line=' '.join(words)
        lines.append(line)
    if arch not in ('x86_64','riscv64','aarch64'):raise ValueError('unsupported desktop architecture')
    return ('\n'.join(lines)+'\n').encode()

def entries(text):
    return [line.split() for line in text.decode().splitlines() if line and not line.startswith('#')]

def manifest(programs,source,protocol,arch='x86_64'):
    text=catalog(arch);rows=entries(text);apps={row[1] for row in rows};required=set(apps)
    for row in rows:
        if row[0]=='quake-wgpu':
            required.update(['oscar-quake-wgpu','oscar-quakeserver'])
            if row[2]=='native':required.add('oscar-wgpu-service')
        if row[0]=='six':required.add('six-run')
        if row[0]=='python':required.add('oscar-terminal')
    missing=required-programs.keys()
    if missing:raise ValueError('catalog has no program/helper: '+', '.join(sorted(missing)))
    hardware={row[1] for row in rows if row[0]=='quake-wgpu'}
    return {'source_sha':source,'protocol':str(protocol),'arch':arch,'apps':sorted(apps),
        'hardware_only_apps':sorted(hardware),'software_apps':sorted(apps-hardware),
        'catalog_sha256':hashlib.sha256(text).hexdigest(),
        'programs':{n:{'bytes':len(d),'sha256':hashlib.sha256(d).hexdigest()}for n,d in programs.items()}}
