#!/usr/bin/env python3
"""Replaces roots.pem, the one bundle of certificate authorities every image's apps trust (the resource service's
ca/roots.pem), with the current one: Mozilla's roots as curl extracts them (https://curl.se/docs/caextract.html),
checked against the SHA-256 curl publishes beside it. Commit the result; desktop/tls's tests check it loads."""
import hashlib
import re
import sys
import urllib.request
from pathlib import Path

URL = 'https://curl.se/ca/cacert.pem'
ROOTS = Path(__file__).resolve().parent / 'roots.pem'


def fetch(url):
    with urllib.request.urlopen(url, timeout=60) as response:
        return response.read()


def main():
    bundle = fetch(URL)
    published = fetch(URL + '.sha256').split()[0].decode()
    if hashlib.sha256(bundle).hexdigest() != published:
        sys.exit(f'update.py: {URL} does not match its published SHA-256')
    count = bundle.count(b'-----BEGIN CERTIFICATE-----')
    if count < 50:
        sys.exit(f'update.py: {URL} has only {count} certificates')
    date = re.search(rb'Certificate data from Mozilla as of: ([^\n]+)', bundle)
    if ROOTS.read_bytes() == bundle:
        print(f'{ROOTS.name} is current')
        return
    ROOTS.write_bytes(bundle)
    print(f'{ROOTS.name}: {count} certificates, Mozilla data as of {date.group(1).decode() if date else "an unknown date"}')


if __name__ == '__main__':
    main()
