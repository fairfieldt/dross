"""6T full-desktop configuration; default desktop and finite layout tests stay separate."""


def geometry(orientation):
    if orientation not in ('portrait', 'landscape'):
        raise ValueError('orientation must be portrait or landscape')
    width, height = (1080, 2340) if orientation == 'portrait' else (2340, 1080)
    return {'width': width, 'height': height, 'scale': 3, 'mobile': True,
            'logical_width': width // 3, 'logical_height': height // 3,
            'orientation': orientation}


def phone_configuration(configuration, display):
    """Add trusted input to the complete ARM service graph, keeping every app grant."""
    lines = configuration.splitlines()
    sessions = [i for i, line in enumerate(lines) if line.startswith('native oscar-session ')]
    launchers = [i for i, line in enumerate(lines) if line.startswith(('native oscar-launcher ', 'service oscar-launcher '))]
    if len(sessions) != 1 or len(launchers) != 1 or any('client/keyboard' in line for line in lines):
        raise ValueError('expected one unmodified desktop session and launcher')
    index = sessions[0]
    lines[index] += ' @keyboard=client/keyboard %mobile=1 %scale=3'
    # The 6T's camera, as phone.py estimates it. On its side the shell has no layout for it yet.
    if display['orientation'] == 'portrait':
        lines[index] += ' %cutout=150x96'
    lines[launchers[0]] += ' %touch=1'
    # A touch shell has no taskbar for the tray to show icons on.
    lines = [line for line in lines if not line.startswith('service oscar-tray ')]
    lines.insert(index, 'channel keyboard')
    lines.insert(index + 2, 'native oscar-keyboard @keyboard=window '
                 f"%width={display['logical_width']} %screen-height={display['logical_height']}")
    return '\n'.join(lines).replace('%start=terminal', '%start=notepad').replace(
        '%source-path=/disk/home ', '%source-path=/disk/home/src ').replace(
        '%source-root=/home ', '%source-root=/home/src ') + '\n'


def display_arguments(display):
    return ['-append', f"dross.display={display['width']}x{display['height']}",
            '-device', f"virtio-gpu-device,xres={display['width']},yres={display['height']}",
            '-device', 'virtio-multitouch-device']
