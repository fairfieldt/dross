#!/usr/bin/env python3
"""Qualify upstream inputs and replace only its ALSA control facade.

The complete Globals, SpeakerState, Speaker constructor, thermal recurrence,
cooling, hysteresis and gain calculation remain byte-for-byte upstream text.
No network access or shared SDK preparation occurs in a Cargo build.
"""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess


def digest(data):
    return hashlib.sha256(data).hexdigest()


def prepare(source, out):
    root = Path(__file__).resolve().parent
    pin = json.loads((root / "upstream.json").read_text())
    revision = subprocess.check_output(
        ["git", "-C", str(source), "rev-parse", "HEAD"], text=True
    ).strip()
    if revision != pin["revision"]:
        raise ValueError("wrong speakersafetyd revision")
    inputs = {}
    for name, expected in pin["files"].items():
        data = (source / name).read_bytes()
        if digest(data) != expected:
            raise ValueError("modified speakersafetyd input: " + name)
        inputs[name] = data
    types = inputs["src/types.rs"].decode()
    model = types[types.index("#[derive(Clone)]\npub struct Globals"):]
    if "alsa::" in model or "CString" in model:
        raise ValueError("upstream model acquired another platform dependency")
    prefix = (
        "// SPDX-License-Identifier: GPL-2.0-only\n"
        "// Copyright (C) The Asahi Linux Contributors\n"
        "// Generated platform import; model body is verbatim upstream.\n"
        "use crate::{helpers, platform::{Ctl, Mixer}};\n"
        "use configparser::ini::Ini;\n"
        "use log::{debug, info};\n"
    )
    helpers = inputs["src/helpers.rs"].decode()
    first = helpers.index(
        "/**\n    Wrapper around configparser::ini::Ini.getint()"
    )
    last = helpers.index(
        "/**\n    Wrapper around alsa::ctl::ElemValue::new()."
    )
    helpers = helpers[first:last]
    if "alsa::" in helpers:
        raise ValueError("configuration helpers acquired an ALSA dependency")
    out.mkdir(parents=True, exist_ok=True)
    (out / "model.rs").write_text(prefix + model)
    (out / "helpers.rs").write_text(
        "// SPDX-License-Identifier: GPL-2.0-only\n"
        "// Copyright (C) The Asahi Linux Contributors\n"
        "use configparser::ini::Ini;\n" + helpers
    )
    (out / "j413.conf").write_bytes(inputs["conf/apple/j413.conf"])
    record = {
        "revision": revision,
        "input_hashes": pin["files"],
        "verbatim_model_body_sha256": digest(model.encode()),
        "generated_model_sha256": digest((prefix + model).encode()),
        "math_changes": False,
        "hardware_operations": 0,
    }
    (out / "upstream-qualification.json").write_text(
        json.dumps(record, indent=2) + "\n"
    )
    return record


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--source", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args()
    prepare(args.source.resolve(), args.out.resolve())
