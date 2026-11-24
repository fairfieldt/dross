"""The resolved SDM845 SPMI route and its typed phone boot request."""

PROPERTY = 'dross,spmi-owner'
# Two big-endian FDT cells: schema version, SDM845 EE 0 owner profile.
OWNER_REQUEST = b'\x00\x00\x00\x01\x00\x00\x00\x01'
LAUNCH = {'service', 'native', 'native-check', 'start', 'check'}

OWNER_GRANTS = (
    'resource/qcom-spmi-core',
    'resource/qcom-spmi-channels',
    'resource/qcom-spmi-observer',
    'resource/qcom-spmi-intr',
    'resource/qcom-spmi-config',
    'resource/qcom-spmi-irq',
    'resource/qcom-spmi-reset',
    'resource/qcom-spmi-journal',
)


def owner_line(*clients):
    # spmid stays up through the disk drain and the bootloader reset request.
    return 'service spmid ' + ' '.join(f'@{name}={name}' for name in (*OWNER_GRANTS, *clients))


def boot_request(config, modules):
    """Return the inventory profile for one complete, supervised spmid route."""
    owner = None
    for line in config.splitlines():
        words = line.split()
        if not words or words[0].startswith('#'):
            continue
        launch = words[0] in LAUNCH and len(words) >= 2
        is_spmid = launch and words[1] == 'spmid'
        if words[0] in ('channel', 'physical', 'ioport', 'gsi') and len(words) >= 2 and words[1] in OWNER_GRANTS:
            raise ValueError('init.conf shadows a reserved SPMI owner grant')
        args = words[3:] if words[0] in ('check', 'native-check') else words[2:] if launch else words[1:]
        routes = []
        for word in args:
            if not word.startswith('@'):
                continue
            source, _, target = word[1:].partition('=')
            if source.removeprefix('+').removeprefix('!') in OWNER_GRANTS or target in OWNER_GRANTS:
                routes.append(word)
        if not is_spmid and not routes:
            continue
        if not is_spmid or words[0] != 'service' or owner is not None:
            raise ValueError('SPMI owner grants require exactly one service spmid')
        expected = {f'@{name}={name}' for name in OWNER_GRANTS}
        if len(routes) != len(expected) or set(routes) != expected:
            raise ValueError('service spmid requires the complete exclusive SPMI grant wiring')
        if any(w.startswith(('%unix=', '%end-stop=')) and w.split('=', 1)[1] != '0' for w in args):
            raise ValueError('spmid must be native and stay available for reset')
        owner = words
    if owner is None:
        return None
    if 'spmid' not in modules:
        raise ValueError('service spmid requires the spmid boot module')
    return OWNER_REQUEST
