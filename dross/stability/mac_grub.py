"""Conservative GRUB menu selection, derived from the Enlight controller's offline-checked parser."""
from pathlib import Path
import base64
import hashlib
import os
import stat
import re
import shlex


# Audited R5 cohort and exact custom.cfg checks retained from the live controller.
AUDITED_CFG_SHA='4d281c128392a46cf5b2db1618015fde0268a8dcf22cd6d9a732790d2897042e'
AUDITED_DEFAULTS_SHA='9907a7fe139d82cac70a3871d96adb9fe97f31e593ad39e9e346af6453d46605'

CUSTOM_PATH='/boot/grub/custom.cfg'
AUDITED_CUSTOM_SHA='70fcd86cd8ad976b2fb6df3e9df14a615b4c207485c763a34fe0c2f6b7440ef4'
AUDITED_FALLBACK='gnulinux-advanced-f5ad8741-67fd-4764-94cb-ef3889feef03>gnulinux-7.3.0-rc7-p2p-advanced-f5ad8741-67fd-4764-94cb-ef3889feef03'

# Indite's existing network include is skipped when the generated header sets
# boot_once for grub-reboot. Keep that proof bound to all three reviewed files.
# Physical baseline: results/continuing-work-20261107/release-indite-f869/.
INDITE_CFG_SHA='e3db73ed782dee275f079c90537d2464433513a5e1aae04ebaf2bbeec7dbf225'
INDITE_DEFAULTS_SHA='317fb1b66ff0c0c5849c9b243670edc8f5f680808cc05ff3b231d177179cb282'
INDITE_CUSTOM_SHA='4a5c5ae421254cac67a43c46ab4ac08e0246e618413428523daf14c3aaef3e87'

def stat_record(info):
 return {'mode':info.st_mode,'type':stat.filemode(info.st_mode),'uid':info.st_uid,'gid':info.st_gid,
         'bytes':info.st_size,'inode':info.st_ino,'device':info.st_dev,'nlink':info.st_nlink,
         'mtime_ns':info.st_mtime_ns,'ctime_ns':info.st_ctime_ns}

def validate_custom_bytes(snapshot,cfg_sha,defaults_sha,current=False):
 if not snapshot['present']:return snapshot
 assert snapshot['path']==CUSTOM_PATH and snapshot['resolved_path']==CUSTOM_PATH,'unexpected custom.cfg path'
 assert snapshot['readlink'] is None and stat.S_ISREG(snapshot['lstat']['mode']),'custom.cfg is not a regular non-symlink'
 info=snapshot['lstat']
 assert info['uid']==0 and info['gid']==0,'custom.cfg owner/group is not root'
 assert stat.S_IMODE(info['mode'])==0o644,'custom.cfg mode differs from0644'
 if current and (cfg_sha,defaults_sha)==(INDITE_CFG_SHA,INDITE_DEFAULTS_SHA):
  size,expected=856,INDITE_CUSTOM_SHA
 else:
  assert cfg_sha==AUDITED_CFG_SHA and defaults_sha==AUDITED_DEFAULTS_SHA,'custom.cfg is outside the exact audited cfg/defaults cohort'
  size,expected=649,AUDITED_CUSTOM_SHA
 assert info['bytes']==size and snapshot['bytes']==size,'custom.cfg size differs from reviewed file'
 assert snapshot['sha256']==expected,'custom.cfg hash is not reviewed'
 return snapshot

def validate_custom(snapshot,cfg_sha,defaults_sha,effective):
 snapshot=validate_custom_bytes(snapshot,cfg_sha,defaults_sha)
 if not snapshot['present']:return snapshot
 assert effective==AUDITED_FALLBACK,'custom.cfg requires the exact audited literal fallback'
 return {**snapshot,'validation_policy':'exact-reviewed-deferred-menuentry'}

def validate_live_cohort(proof,custom,cfg_sha,defaults_sha):
 # This physical R3 profile is only the exact root-reviewed three-file cohort.
 assert cfg_sha==AUDITED_CFG_SHA and defaults_sha==AUDITED_DEFAULTS_SHA,'live profile is outside audited cfg/defaults cohort'
 assert proof['effective']==AUDITED_FALLBACK,'live profile fallback differs'
 assert proof['configured_generated_mismatch'] is True and proof['selection_policy']=='exact-audited-generated-fallback','live profile proof policy differs'
 assert custom['present'],'reviewed custom.cfg is missing from live cohort'
 return validate_custom(custom,cfg_sha,defaults_sha,proof['effective'])

def read_custom_snapshot(path=CUSTOM_PATH):
 p=Path(path)
 if not os.path.lexists(p):return {'path':str(p),'present':False}
 initial=stat_record(p.lstat())
 assert stat.S_ISREG(initial['mode']),'custom.cfg is not a regular non-symlink'
 # O_NOFOLLOW plus fd/lstat equality refuses replacement during this read.
 with os.fdopen(os.open(p,os.O_RDONLY|os.O_NOFOLLOW),'rb') as f:
  assert stat_record(os.fstat(f.fileno()))==initial,'custom.cfg changed before read'
  data=f.read(857)
  assert stat_record(os.fstat(f.fileno()))==initial,'custom.cfg changed during read'
 assert stat_record(p.lstat())==initial,'custom.cfg changed after read'
 snapshot={'path':str(p),'present':True,'lstat':initial,'readlink':None,'resolved_path':str(p.resolve(strict=True)),
           'bytes':len(data),'sha256':hashlib.sha256(data).hexdigest(),'base64':base64.b64encode(data).decode()}
 return snapshot

def custom_cfg_state(cfg_sha=None,defaults_sha=None,effective=None,path=CUSTOM_PATH):
 return validate_custom(read_custom_snapshot(path),cfg_sha,defaults_sha,effective)

def current_custom_cfg_state(cfg_sha,defaults_sha,selector,kernel,root_uuid,path=CUSTOM_PATH):
 # Enlight declares a deferred menuentry; Indite guards its network include
 # with boot_once. Both require their exact reviewed generated header/defaults
 # and a separately proven unique current-kernel selector.
 expected='gnulinux-advanced-'+root_uuid+'>gnulinux-'+kernel+'-advanced-'+root_uuid
 if selector!=expected:raise ValueError('one-shot selector differs from current-kernel proof')
 snapshot=validate_custom_bytes(read_custom_snapshot(path),cfg_sha,defaults_sha,current=True)
 if not snapshot['present']:return snapshot
 kind='boot-once-network-guard' if cfg_sha==INDITE_CFG_SHA else 'deferred-menuentry'
 return {**snapshot,'validation_policy':'exact-reviewed-'+kind+'-current-kernel-one-shot'}


def menus(cfg):
    roots = []; stack = []; depth = 0
    for line in cfg.splitlines():
        tokens = shlex.split(line, comments=True)
        if not tokens: continue
        if tokens[0] in ('menuentry', 'submenu'):
            if len(tokens) <= 2 or '{' not in tokens: raise ValueError('invalid GRUB menu declaration')
            node = {'kind': tokens[0], 'title': tokens[1], 'id': None, 'children': [], 'body': [], 'depth': depth+1}
            for i, token in enumerate(tokens[:-1]):
                if token in ('--id', '$menuentry_id_option', '${menuentry_id_option}'): node['id'] = tokens[i+1]
            (stack[-1]['children'] if stack else roots).append(node); stack.append(node)
        for node in stack: node['body'].append(line)
        for token in tokens:
            token = token.rstrip(';')
            if token in ('{', '}'): depth += 1 if token == '{' else -1
        while stack and depth < stack[-1]['depth']: stack.pop()
    if depth != 0 or not roots: raise ValueError('unbalanced or empty GRUB menu')
    return roots


def selected(roots, selector):
    siblings = roots; node = None
    for part in selector.split('>'):
        if part.isdecimal():
            if int(part) >= len(siblings): raise ValueError('GRUB index outside menu')
            node = siblings[int(part)]
        else:
            found = [n for n in siblings if part in (n['title'], n['id'])]
            if len(found) != 1: raise ValueError('unknown or ambiguous GRUB selector')
            node = found[0]
        siblings = node['children']
    if not node or node['kind'] != 'menuentry': raise ValueError('GRUB selector is not an entry')
    return node


def prove_entry(node, kernel, root_uuid):
    linux = []; initrd = []
    for line in node['body']:
        tokens = shlex.split(line, comments=True)
        if not tokens: continue
        if tokens[0] == 'chainloader': raise ValueError('chainloader is not Linux')
        if tokens[0] in ('linux', 'linuxefi'):
            if len(tokens) < 3 or 'root=UUID='+root_uuid not in tokens[2:]: raise ValueError('wrong Linux root')
            if any(t in ('single', '-s', 'recovery', 'rescue', 'emergency') or
                   (t.startswith('systemd.unit=') and t not in ('systemd.unit=multi-user.target', 'systemd.unit=graphical.target')) for t in tokens[2:]):
                raise ValueError('rescue Linux entry')
            linux.append(tokens[1])
        if tokens[0] in ('initrd', 'initrdefi'): initrd.extend(tokens[1:])
    if len(linux) != 1 or Path(linux[0]).name != 'vmlinuz-'+kernel: raise ValueError('entry does not boot current kernel')
    if not any(Path(p).name == 'initrd.img-'+kernel for p in initrd): raise ValueError('missing current initrd')
    return {'title': node['title'], 'id': node['id'], 'linux': linux[0], 'initrd': initrd,
            'body_sha256': hashlib.sha256('\n'.join(node['body']).encode()).hexdigest()}


def current_entry(cfg, kernel, root_uuid):
    # Current Debian-generated kernel path, checked against the actual menu and body.
    selector = 'gnulinux-advanced-'+root_uuid+'>gnulinux-'+kernel+'-advanced-'+root_uuid
    if not re.fullmatch(r'[A-Za-z0-9_.>+:-]+', selector): raise ValueError('unsafe GRUB selector')
    return {'selector': selector, **prove_entry(selected(menus(cfg), selector), kernel, root_uuid)}


def default_entry(defaults, cfg, env, kernel, root_uuid):
    if env.get('next_entry') or env.get('recordfail', '0') not in ('', '0'):
        raise ValueError('pending GRUB one-shot or recordfail')
    defaults_found = []
    for line in defaults.splitlines():
        if line.startswith('GRUB_DEFAULT='):
            tokens = shlex.split(line.split('=', 1)[1], comments=True)
            if len(tokens) != 1: raise ValueError('ambiguous GRUB_DEFAULT')
            defaults_found.append(tokens[0])
    if len(defaults_found) != 1: raise ValueError('missing or ambiguous GRUB_DEFAULT')
    configured = defaults_found[0]
    chosen = env.get('saved_entry') if configured == 'saved' else configured
    if not chosen: raise ValueError('missing saved GRUB default')
    fallbacks = []
    for line in cfg.splitlines():
        match = re.match(r'\s*set\s+default=(.*)', line)
        if match:
            tokens = shlex.split(match[1], comments=True)
            if len(tokens) != 1: raise ValueError('ambiguous generated default')
            if tokens[0] not in ('${next_entry}', '$next_entry'): fallbacks.append(tokens[0])
    expected = {'${saved_entry}', '$saved_entry'} if configured == 'saved' else {configured}
    if not fallbacks: raise ValueError('missing generated GRUB default')
    if not set(fallbacks) <= expected:
        if hashlib.sha256(cfg.encode()).hexdigest()!=AUDITED_CFG_SHA or hashlib.sha256(defaults.encode()).hexdigest()!=AUDITED_DEFAULTS_SHA:
            raise ValueError('generated GRUB default mismatch outside exact audited pair')
        if set(fallbacks)!={AUDITED_FALLBACK}: raise ValueError('audited fallback differs')
        chosen=AUDITED_FALLBACK
    return {'selector': chosen, **prove_entry(selected(menus(cfg), chosen), kernel, root_uuid)}


def audit_includes(cfg):
    allowed={'${config_directory}/custom.cfg','$prefix/custom.cfg','/boot/grub/custom.cfg'}
    for line in cfg.splitlines():
        tokens=shlex.split(line,comments=True)
        if 'source' in tokens or 'configfile' in tokens:
            if len(tokens)!=2 or tokens[0]!='source' or tokens[1] not in allowed:
                raise ValueError('unreviewed executable GRUB include')
