#!/usr/bin/env python3
"""Puts the pinned Redivivus source, with the changes below, in this checkout's target/ and prints its directory."""
import hashlib
import json
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(HERE.parents[1] / 'tools'))
import pinned

# (file, what is there once, what goes there). PROVENANCE.md says why.
CHANGES = [
    # Native programs are built without C++ exceptions, and nothing on this platform catches this one.
    ('Source/D2Headers/d2_platform.h',
     '[[noreturn]] __attribute__((noinline)) inline void __stdcall AtlThrowImpl(HRESULT hr) { throw CAtlException(hr); }',
     '[[noreturn]] __attribute__((noinline)) inline void __stdcall AtlThrowImpl(HRESULT) { __builtin_trap(); }'),
    # What's mapped comes from the kernel (src/memory.rs): there is no /proc here.
    ('Source/StormMac/Win32Posix/KernelMemory.cpp',
     'bool HostRegion(uintptr_t nAddress, uintptr_t* pnStart, uintptr_t* pnEnd, int* pnProt) {\n'
     '    int fd = open("/proc/self/maps", O_RDONLY | O_CLOEXEC);\n',
     'extern "C" bool od_region(uintptr_t nAddress, uintptr_t* pnStart, uintptr_t* pnEnd, int* pnProt);\n'
     'bool HostRegion(uintptr_t nAddress, uintptr_t* pnStart, uintptr_t* pnEnd, int* pnProt) {\n'
     '    return od_region(nAddress, pnStart, pnEnd, pnProt);\n'
     '    int fd = open("/proc/self/maps", O_RDONLY | O_CLOEXEC);\n'),
    # The game's loops wait for their next tick (25 a second) with Sleep(0), which would keep a processor busy.
    ('Source/StormMac/Win32Posix/KernelThreads.cpp',
     '    if (dwMilliseconds == 0) {\n        sched_yield();\n        return;\n    }\n',
     '    if (dwMilliseconds == 0) {\n        dwMilliseconds = 1;\n    }\n'),
    # Inline functions other files call: an optimised build leaves them out where they're defined.
    ('Source/D2Game/Skills/SkillsServer.cpp', 'inline int32_t __fastcall CalcPerDelayInterval(',
     '__attribute__((used)) inline int32_t __fastcall CalcPerDelayInterval('),
    ('Source/D2Game/Quests/QUESTS.inline.h', 'inline D2BitBufferStrc * __fastcall GetQuestBitBuffer(',
     '__attribute__((used)) inline D2BitBufferStrc * __fastcall GetQuestBitBuffer('),
    ('Source/D2Game/Player/PlayerMsg.inline.h', 'inline D2WaypointStrc * __fastcall GetWaypointsForCurrentDifficulty(',
     '__attribute__((used)) inline D2WaypointStrc * __fastcall GetWaypointsForCurrentDifficulty('),
    # How long each of rain's four phases lasts: the table has two of its four numbers, and the game reads past its end.
    # The other two are set beside it and nothing reads them. A zero there divides by zero as the rain fades.
    ('Source/D2Client/Game/Env.cpp', 'static int gnWeatherRainParticleTimingMs[2] = {};',
     'static int gnWeatherRainParticleTimingMs[4] = {};'),
    ('Source/D2Client/Game/Env.cpp', '    gnWeatherRainTimingMin[0] = 0x1d4c;\n',
     '    gnWeatherRainParticleTimingMs[2] = gnWeatherSplashSpawnIntervalMs;\n'
     '    gnWeatherRainParticleTimingMs[3] = (int)gnWeatherSplashMaxCount;\n'
     '    gnWeatherRainTimingMin[0] = 0x1d4c;\n'),
]


def prepare(tree):
    for name, old, new in CHANGES:
        path = tree / name
        text = path.read_text(encoding='utf-8', errors='surrogateescape')
        if text.count(old) != 1:
            raise SystemExit(f'{name}: expected one place to change, found {text.count(old)}: {old[:60]}')
        path.write_text(text.replace(old, new), encoding='utf-8', errors='surrogateescape')


def fetch():
    pin = json.loads((HERE / 'upstream.json').read_text())
    version = hashlib.sha256(repr(CHANGES).encode()).hexdigest()[:8]
    return pinned.source_tree(pin['url'], pin['sha256'], ROOT / 'target/redivivus', f"redivivus-{pin['revision']}",
                              prepare, version)


if __name__ == '__main__':
    print(fetch())
