"""Read webb3 Stint providers. Serve a catalog or one model grant on a private QEMU stream."""
import base64
import hmac
import json
import os
import re
from pathlib import Path
import sys
import time


def read(path):
    return json.loads(path.read_text())


def codex_dir():
    return Path(os.environ.get('CODEX_HOME', Path.home() / '.codex'))


def codex_models():
    models = {}
    for entry in read(codex_dir() / 'models_cache.json')['models']:
        if entry.get('visibility') == 'hide' or not entry.get('slug'):
            continue
        efforts = [level['effort'] if isinstance(level, dict) else level
                   for level in entry.get('supported_reasoning_levels', [])]
        props = {'images': 'image' in entry.get('input_modalities', [])}
        if entry.get('context_window'):
            props['window'] = entry['context_window']
        models[entry['slug']] = {'name': entry.get('display_name'), 'efforts': efforts,
                                 'defaultEffort': entry.get('default_reasoning_level'), 'properties': props}
    return models


def credential(provider):
    if 'auth' in provider:
        return provider['auth']
    key = provider.get('key')
    if not key:
        return None
    if key.get('chatgpt'):
        pi = Path(os.environ.get('PI_CODING_AGENT_DIR', Path.home() / '.pi/agent'))
        candidates = []
        for path, group, field in [(codex_dir() / 'auth.json', 'tokens', 'access_token'),
                                   (pi / 'auth.json', 'openai-codex', 'access')]:
            if not path.is_file():
                continue
            data = read(path).get(group, {})
            token = data.get(field)
            if not token:
                continue
            try:
                expiry = json.loads(base64.urlsafe_b64decode(token.split('.')[1] + '==='))['exp']
            except (IndexError, KeyError, ValueError):
                expiry = data.get('expires', 0) / 1000
            if expiry == 0 or expiry > time.time() + 60:
                candidates.append((expiry, token))
        if not candidates:
            raise ValueError('No current ChatGPT sign-in')
        value = max(candidates)[1]
    elif 'json' in key:
        spec = key['json']
        value = read(Path(spec['file']).expanduser())
        for part in spec['path']:
            value = value[part]
    elif 'file' in key:
        value = Path(key['file']).expanduser().read_text()
    else:
        value = os.environ[key['env']]
    if not isinstance(value, str) or not value.strip():
        raise ValueError('Provider credential unavailable')
    return {'bearer': value.strip()}


def load(home):
    entries = {}
    public = []
    groups = []
    for path in sorted((home / 'providers').glob('*.json')):
        try:
            if not re.fullmatch(r'[A-Za-z0-9_.-]+', path.stem):
                raise ValueError('Invalid provider name')
            provider = read(path)
            group_entries = provider_entries(path.stem, provider)
            groups.append((int(provider.get('order', 100)), group_entries))
        except (OSError, TypeError, ValueError, KeyError, AttributeError):
            print(f'Skipping invalid Stint provider {path.name}', file=sys.stderr)
    for _, group in sorted(groups, key=lambda pair: pair[0]):
        for info, grant, provider in group:
            entries[info['id']] = (info, grant, provider)
            public.append(info)
    config = home / 'config.json'
    preferred = read(config).get('default') if config.exists() else None
    available = [m['id'] for m in public if not m.get('unavailable')]
    default = preferred if preferred in available else next(iter(available), None)
    catalog = {'models': public, 'defaultModel': default}
    if default and 'defaultEffort' in entries[default][0]:
        catalog['defaultEffort'] = entries[default][0]['defaultEffort']
    return catalog, entries


def provider_entries(slug, provider):
    group = []
    models = provider['models']
    if models == 'codex':
        models = codex_models()
    for key, model in sorted(models.items()):
        identifier = f'{slug}/{key}'
        resolved = model.get('id', key)
        info = {'id': identifier, 'resolved': resolved, 'group': provider.get('group', slug),
                'name': model.get('name') or resolved, 'efforts': model.get('efforts', [])}
        for field in ['defaultEffort', 'unavailable']:
            value = model.get(field, provider.get(field))
            if value:
                info[field] = value
        properties = {'window': 131072, **provider.get('properties', {}), **model.get('properties', {})}
        grant = {'id': resolved, 'api': model.get('api') or provider['api'],
                 'baseUrl': model.get('baseUrl') or provider['baseUrl'], 'properties': properties}
        group.append((info, grant, provider))
    return group


def save_legacy_models(state, source):
    # Save only the upstream identity, never credentials or prompt data.
    identities = {key: {k: grant[k] for k in ('id', 'api', 'baseUrl')}
                  for key, grant in read(source)['models'].items()}
    pending = state / 'provider-aliases.tmp'
    pending.write_text(json.dumps(identities))
    pending.replace(state / 'provider-aliases.json')


def answer(home, request, aliases=None):
    catalog, entries = load(home)
    if request['op'] == 'catalog':
        return catalog
    if request['op'] != 'grant':
        raise ValueError('Unknown operation')
    name = request['model']
    if name not in entries and aliases and aliases.is_file():
        old = read(aliases).get(name)
        if old:
            matches = [key for key, (_, g, _) in entries.items()
                       if all(old[field] == g[field] for field in ('id', 'api', 'baseUrl'))]
            if len(matches) == 1:
                name = matches[0]
    info, grant, provider = entries[name]
    if info.get('unavailable'):
        raise ValueError('Unavailable model')
    auth = credential(provider)
    if auth is not None:
        grant['auth'] = auth
    effort = request.get('effort') or info.get('defaultEffort')
    if effort:
        grant['properties']['effort'] = effort
    grant['properties']['webb3Model'] = name
    return grant


if __name__ == '__main__':
    # QEMU provides this process with a single private connection. Never emit credentials on stderr.
    try:
        request = json.loads(sys.stdin.buffer.readline(8192))
        key_file = Path(sys.argv[2])
        if not hmac.compare_digest(key_file.read_text().strip(), request['key']):
            raise ValueError('Unauthorized')
        reply = {'ok': answer(Path(sys.argv[1]), request, key_file.with_name('provider-aliases.json'))}
    except (OSError, TypeError, KeyError, ValueError, IndexError):
        reply = {'error': 'Provider configuration, credential, or model unavailable'}
    print(json.dumps(reply, separators=(',', ':')), flush=True)
