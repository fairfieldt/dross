#!/usr/bin/env python3
"""Verify stock en-US enrollment metadata. No device I/O; print hashes, not assets."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import zipfile

SYSTEM = '032566055ab24b0d9ee0749c479ea5781567e9d98982654fbb9296b075ddfb4e'
UUID = '7038ddc8-30f2-11e6-b0ac-40a8f03d3f15'


def inspect(system):
    with system.open('rb') as f:
        if hashlib.file_digest(f, 'sha256').hexdigest() != SYSTEM:
            raise ValueError('not the pinned enchilada 11.1.2.2 system image')
    profiles = []
    with tempfile.TemporaryDirectory() as tmp:
        for tag in ('OKGoogle', 'XGoogle'):
            name = f'HotwordEnrollment{tag}WCD9340_SDM845'
            path = f'/system/product/priv-app/{name}/{name}.apk'
            apk = Path(tmp) / 'app.apk'
            apk.unlink(missing_ok=True)
            subprocess.run([os.getenv('DEBUGFS', 'debugfs'), '-R', f'dump {path} app.apk',
                            system.resolve()], cwd=tmp, check=True)

            def xml(resource):
                return subprocess.check_output([os.getenv('AAPT', 'aapt'), 'dump', 'xmltree',
                                                apk, f'res/xml/{resource}.xml'], text=True)
            cfg = xml('config')
            if (f'"{UUID}"' not in cfg or not re.search(
                    r'A: locale="en-US"[^\n]*\n\s*A: modelFileName="en_all"', cfg)):
                raise ValueError('unexpected en-US profile')
            enrollment = xml('enrollment_application')
            phrase = re.search(r'android:searchKeyphrase\([^)]*\)="([^"]+)"', enrollment)[1]
            with zipfile.ZipFile(apk) as z:
                model = z.read('res/raw/en_all.mmap')
                version = z.read('res/raw/version').decode().strip()
            profiles.append(dict(apk=path, apk_sha256=hashlib.sha256(apk.read_bytes()).hexdigest(),
                                 phrase=phrase, vendor_uuid=UUID, version=version,
                                 resource='res/raw/en_all.mmap', bytes=len(model),
                                 resource_sha256=hashlib.sha256(model).hexdigest()))
    return dict(system_sha256=SYSTEM, locale='en-US', profiles=profiles)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('system', type=Path)
    print(json.dumps(inspect(parser.parse_args().system), indent=2))
