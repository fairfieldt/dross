#!/usr/bin/env python3
"""Make, sign and publish a Scrawl release for Windows or macOS.

This is the release half of Scrawl's updater (desktop/scrawl-host/src/update.rs). A release is:

  Scrawl-<version>-macos.zip          Scrawl.app, signed and, when asked, notarized
  scrawl-<version>-windows-x64.zip    scrawl.exe at the zip's root
  stable.json                         a signed manifest naming both, their sizes and SHA-256s

They are published under <server>/downloads/scrawl/ by the existing webb3 deploy/publish-app.sh, which uploads
immutable files first, checks each over HTTPS, and replaces the feed last. No new service or account is involved.

Examples:

  # once per release machine: a production key, kept out of the repository
  tools/scrawl-release.py new-key --out ~/.config/dross/scrawl-update-key.pem

  # on macOS (binary from: cd dross/desktop && cargo build --release -p oscar-scrawl-host)
  tools/scrawl-release.py package --platform macos --version 0.2.0
      --binary dross/desktop/target/release/scrawl --out ~/scrawl-release/0.2.0
      --sign --notarize

  # in the Windows VM, with the same checkout and version
  python tools/scrawl-release.py package --platform windows --version 0.2.0
      --binary dross\\desktop\\target\\release\\scrawl.exe --out %USERPROFILE%\\scrawl-release\\0.2.0

  # back on macOS: the one feed that names both files
  tools/scrawl-release.py manifest --dir ~/scrawl-release/0.2.0 --version 0.2.0
      --notes notes.md --base-url https://webb3.tdf.sh/downloads/scrawl
      --key ~/.config/dross/scrawl-update-key.pem

  # publish through webb3 (WEBB3_TARGET selects a test server; WEBB3_DOWNLOADS its folder)
  tools/scrawl-release.py publish --dir ~/scrawl-release/0.2.0
      --publisher ~/dev/webb3/deploy/publish-app.sh
"""
import argparse
import base64
import hashlib
import json
import os
import plistlib
import shutil
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

BUNDLE_ID = "com.fairfieldt.scrawl"
# The Ed25519 context must match SIGNING_CONTEXT in scrawl-host/src/update.rs.
SIGNING_CONTEXT = b"scrawl-update-v1\0"


def run(*args, **kwargs):
    print("+", " ".join(str(a) for a in args))
    subprocess.run([str(a) for a in args], check=True, **kwargs)


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def asset_name(platform, version):
    if platform == "macos":
        return f"Scrawl-{version}-macos.zip"
    if platform == "windows":
        return f"scrawl-{version}-windows-x64.zip"
    raise ValueError(platform)


def check_version(version):
    if not version or any(not part.isdigit() for part in version.split(".")):
        raise SystemExit(f"version must be dot-separated numbers, not {version!r}")
    return version


def developer_id():
    """The Developer ID Application identity on this Mac, if there is one."""
    result = subprocess.run(["security", "find-identity", "-v", "-p", "codesigning"], capture_output=True, text=True)
    for line in result.stdout.splitlines():
        if 'Developer ID Application:' in line and '"' in line:
            return line.split('"')[1]
    return None


def notary_key():
    path = Path.home() / ".config/webb3/appstore-connect.json"
    if not path.is_file():
        return None
    data = json.loads(path.read_text())
    if not all(k in data for k in ("key_id", "issuer_id", "private_key_path")):
        return None
    return data


def sign_app(app, identity, timestamp=True):
    if identity == "ad-hoc":
        run("codesign", "--force", "--deep", "--sign", "-", app)
        return
    args = ["codesign", "--force", "--deep", "--options", "runtime", "--sign", identity]
    if timestamp:
        args.append("--timestamp")
    args.append(app)
    run(*args)
    run("codesign", "--verify", "--deep", "--strict", "--verbose=2", app)


def zip_macos(app, out, version):
    target = out / asset_name("macos", version)
    if target.exists():
        target.unlink()
    # Keep AppleDouble metadata out of the signed bundle's file tree. Generic ZIP
    # extractors otherwise create ._ files inside Scrawl.app, invalidating its seal.
    run("ditto", "-c", "-k", "--sequesterRsrc", "--keepParent", app, target)
    return target


def package_macos(args):
    out = Path(args.out).expanduser().resolve()
    out.mkdir(parents=True, exist_ok=True)
    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        raise SystemExit(f"no binary at {binary}")
    app = out / "Scrawl.app"
    if app.exists():
        shutil.rmtree(app)
    (app / "Contents" / "MacOS").mkdir(parents=True)
    (app / "Contents" / "Resources").mkdir()
    shutil.copy2(binary, app / "Contents" / "MacOS" / "scrawl")
    os.chmod(app / "Contents" / "MacOS" / "scrawl", 0o755)
    short = ".".join(args.version.split(".")[:3])
    info = {
        "CFBundleDevelopmentRegion": "en",
        "CFBundleDisplayName": "Scrawl",
        "CFBundleExecutable": "scrawl",
        "CFBundleIdentifier": BUNDLE_ID,
        "CFBundleInfoDictionaryVersion": "6.0",
        "CFBundleName": "Scrawl",
        "CFBundlePackageType": "APPL",
        "CFBundleShortVersionString": short,
        "CFBundleVersion": args.version,
        "LSApplicationCategoryType": "public.app-category.productivity",
        "LSMinimumSystemVersion": "13.0",
        "NSHighResolutionCapable": True,
    }
    (app / "Contents" / "Info.plist").write_bytes(plistlib.dumps(info))
    identity = args.identity or developer_id()
    if args.sign and not identity:
        raise SystemExit("--sign needs a Developer ID Application identity; pass --identity or install one")
    if args.sign:
        sign_app(app, identity)
    else:
        # Ad-hoc keeps `codesign --verify` honest for a local test build. It is not a distribution signature.
        sign_app(app, "ad-hoc")
    if args.notarize:
        key = notary_key()
        if not key:
            raise SystemExit("--notarize needs ~/.config/webb3/appstore-connect.json")
        if not args.sign:
            raise SystemExit("--notarize needs --sign with a Developer ID")
        staging = out / (asset_name("macos", args.version) + ".notarize.zip")
        run("ditto", "-c", "-k", "--sequesterRsrc", "--keepParent", app, staging)
        run(
            "xcrun", "notarytool", "submit", staging,
            "--key", key["private_key_path"], "--key-id", key["key_id"], "--issuer", key["issuer_id"],
            "--wait",
        )
        run("xcrun", "stapler", "staple", app)
        run("xcrun", "stapler", "validate", app)
        staging.unlink()
    archive = zip_macos(app, out, args.version)
    # Test the actual distributed archive, not only the bundle before packing.
    # Both stock macOS extraction and ordinary independent ZIP readers must keep
    # the signature valid; the former also restores the stapled ticket metadata.
    with tempfile.TemporaryDirectory(prefix="scrawl-archive-check-") as check:
        for extractor in ("ditto", "unzip"):
            extracted = Path(check) / extractor
            extracted.mkdir()
            if extractor == "ditto":
                run("ditto", "-x", "-k", archive, extracted)
            else:
                run("unzip", "-q", archive, "-d", extracted)
            bundle = extracted / "Scrawl.app"
            run("codesign", "--verify", "--deep", "--strict", "--verbose=2", bundle)
            if args.notarize:
                run("spctl", "--assess", "--type", "execute", "--verbose=2", bundle)
                if extractor == "ditto":
                    run("xcrun", "stapler", "validate", bundle)
    print(f"{archive.name}: {archive.stat().st_size} bytes {sha256(archive)}")


def package_windows(args):
    out = Path(args.out).expanduser().resolve()
    out.mkdir(parents=True, exist_ok=True)
    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        raise SystemExit(f"no binary at {binary}")
    target = out / asset_name("windows", args.version)
    with zipfile.ZipFile(target, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as bundle:
        bundle.write(binary, "scrawl.exe")
    print(f"{target.name}: {target.stat().st_size} bytes {sha256(target)}")


def openssl_sign(key, data):
    with tempfile.TemporaryDirectory() as temp:
        temp = Path(temp)
        (temp / "message").write_bytes(SIGNING_CONTEXT + data)
        (temp / "payload").write_bytes(data)
        run("openssl", "pkeyutl", "-sign", "-rawin", "-inkey", key, "-in", temp / "message", "-out", temp / "signature")
        run("openssl", "pkey", "-in", key, "-pubout", "-out", temp / "public.pem")
        run(
            "openssl", "pkeyutl", "-verify", "-rawin", "-pubin", "-inkey", temp / "public.pem",
            "-sigfile", temp / "signature", "-in", temp / "message",
        )
        return (temp / "signature").read_bytes()


def manifest(args):
    out = Path(args.dir).expanduser().resolve()
    key = Path(args.key).expanduser().resolve()
    if not key.is_file():
        raise SystemExit(f"no signing key at {key}")
    payload = {"schema": 1, "version": check_version(args.version), "notes": Path(args.notes).read_text().strip() if args.notes else ""}
    for platform in ("macos", "windows"):
        path = out / asset_name(platform, args.version)
        if path.is_file():
            payload[platform] = {
                "url": args.base_url.rstrip("/") + "/" + path.name,
                "sha256": sha256(path),
                "size": path.stat().st_size,
            }
        elif args.require_both:
            raise SystemExit(f"missing {path}")
    if not any(p in payload for p in ("macos", "windows")):
        raise SystemExit("no platform archive in " + str(out))
    data = json.dumps(payload, ensure_ascii=False, separators=(",", ":")).encode()
    signature = openssl_sign(key, data)
    envelope = b'{"payload":' + data + b',"signature":"' + base64.b64encode(signature) + b'"}'
    feed = out / "stable.json"
    feed.write_bytes(envelope)
    print(f"{feed}: {len(envelope)} bytes")
    print(openssl_public(key))


def openssl_public(key):
    with tempfile.TemporaryDirectory() as temp:
        temp = Path(temp)
        run("openssl", "pkey", "-in", key, "-pubout", "-outform", "DER", "-out", temp / "public.der")
        raw = (temp / "public.der").read_bytes()[-32:]
        text = base64.b64encode(raw).decode()
    return f"update public key (put in scrawl-host/build.rs): {text}"


def publish(args):
    out = Path(args.dir).expanduser().resolve()
    feed = out / "stable.json"
    if not feed.is_file():
        raise SystemExit(f"no feed at {feed}")
    publisher = Path(args.publisher).expanduser().resolve()
    if not publisher.is_file():
        raise SystemExit(f"no publisher at {publisher}")
    files = sorted(p.name for p in out.glob("Scrawl-*.zip") if p.is_file()) + sorted(p.name for p in out.glob("scrawl-*.zip") if p.is_file())
    run(publisher, "scrawl", out, "stable.json", *files)


def new_key(args):
    path = Path(args.out).expanduser()
    path.parent.mkdir(parents=True, exist_ok=True)
    if path.exists():
        raise SystemExit(f"{path} already exists; keep that key")
    run("openssl", "genpkey", "-algorithm", "ED25519", "-out", path)
    os.chmod(path, 0o600)
    print(openssl_public(path))


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)

    key = sub.add_parser("new-key", help="make an Ed25519 update key pair (0600 private half)")
    key.add_argument("--out", required=True)
    key.set_defaults(run=new_key)

    package = sub.add_parser("package", help="make one platform's zip")
    package.add_argument("--platform", required=True, choices=("macos", "windows"))
    package.add_argument("--binary", required=True)
    package.add_argument("--version", required=True, type=check_version)
    package.add_argument("--out", required=True)
    package.add_argument("--sign", action="store_true", help="sign with a Developer ID (macOS)")
    package.add_argument("--notarize", action="store_true", help="notarize and staple (macOS)")
    package.add_argument("--identity", help="codesign identity; default is the first Developer ID")
    package.set_defaults(run=lambda a: package_macos(a) if a.platform == "macos" else package_windows(a))

    feed = sub.add_parser("manifest", help="write and sign stable.json for the archives in a folder")
    feed.add_argument("--dir", required=True)
    feed.add_argument("--version", required=True, type=check_version)
    feed.add_argument("--notes")
    feed.add_argument("--base-url", default="https://webb3.tdf.sh/downloads/scrawl")
    feed.add_argument("--key", default=str(Path.home() / ".config/dross/scrawl-update-key.pem"))
    feed.add_argument("--require-both", action="store_true")
    feed.set_defaults(run=manifest)

    publisher = sub.add_parser("publish", help="publish a folder with webb3's atomic downloads publisher")
    publisher.add_argument("--dir", required=True)
    publisher.add_argument("--publisher", default=str(Path.home() / "dev/webb3/deploy/publish-app.sh"))
    publisher.set_defaults(run=publish)

    args = parser.parse_args()
    args.run(args)


if __name__ == "__main__":
    main()
