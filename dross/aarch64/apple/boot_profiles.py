"""Encode the fixed J413 profiles understood by boot-bundle/src/boot_profiles.rs."""
from enum import IntEnum

MEMBER = 'boot-profiles'
KERNEL_MARKER = b'DROSS_J413_BOOT_PROFILES_V1'
MAGIC = b'DRPROF\x01\x00'


class Profile(IntEnum):
    AOP = 1
    JACK = 2
    PLAYBACK = 3
    SID2_DENY = 4


ROUTES = {
    'hardware/apple-aop': Profile.AOP,
    'hardware/apple-audio-jack': Profile.JACK,
    'hardware/apple-audio-playback': Profile.PLAYBACK,
    'hardware/apple-sio-admac-deny': Profile.SID2_DENY,
}


def encode(profiles):
    profiles = [Profile(profile) for profile in profiles]
    unique = set(profiles)
    if len(unique) != len(profiles):
        raise ValueError('J413 boot profiles: duplicate route')
    if {Profile.PLAYBACK, Profile.SID2_DENY} <= unique:
        raise ValueError('J413 boot profiles: playback and deny both request SID2')
    return MAGIC + bytes([len(unique), *sorted(unique)])


def from_graph(entries):
    """Read exact grant arguments from resolved native launch entries."""
    profiles = []
    for entry in entries:
        words = entry.split()
        if not words or words[0] not in ('native', 'native-check', 'service'):
            continue
        args = words[3:] if words[0] == 'native-check' else words[2:]
        for word in args:
            source, sep, target = word.partition('=')
            if not source.startswith('@') or not sep or not target:
                continue
            route = source[2:] if source.startswith(('@!', '@+')) else source[1:]
            profile = ROUTES.get(route)
            if profile is not None:
                profiles.append(profile)
    return encode(profiles)


def qualification(config, expected):
    """Qualification recipes explicitly select profiles and verify their routes."""
    encoded = encode(expected)
    if from_graph(config.splitlines()) != encoded:
        raise ValueError('J413 qualification profile does not match its grant routes')
    return encoded


def require_kernel(image):
    if KERNEL_MARKER not in image:
        raise ValueError('J413 profile bundle requires a boot-profiles v1 kernel')
