"""Conservative GRUB menu selection, derived from the Enlight controller's offline-checked parser."""
from pathlib import Path
import hashlib
import re
import shlex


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
    # Current Debian-generated Indite path, checked against the actual menu and body.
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
    if not fallbacks or not set(fallbacks) <= expected: raise ValueError('generated GRUB default mismatch')
    return {'selector': chosen, **prove_entry(selected(menus(cfg), chosen), kernel, root_uuid)}
