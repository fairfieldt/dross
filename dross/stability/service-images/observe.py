#!/usr/bin/env python3
"""Verify the disposable settings image's native UDP receipt and Linux return."""
import argparse
from datetime import datetime, timezone
import json
from pathlib import Path
import re
import secrets
import socket
import time
import uuid

PREFIX = "settings-images-check: "
SERVICE = "init: service oscar-settingsd: "
PHASES = (
    ("bundled", "bundled", 24), ("update", "shipped", 12), ("rollback", "bundled", 12),
    ("unchanged", "bundled", 12), ("changed-length", "bundled", 12), ("wrong-isa", "bundled", 12),
    ("stale", "bundled", 12), ("missing-record", "bundled", 12), ("recovered", "shipped", 24),
)
FAILED = SERVICE + "the shipped build did not start; the next start runs the built-in"
WRONG_ISA = SERVICE + "the shipped file is not a program for this machine; running the built-in"
RETIRED = SERVICE + "the shipped /oscar/bin/demo/oscar-settingsd "


def verify(lines, source):
    records = []
    for line in lines:
        seq, stamp, text = line.split(" ", 2)
        records.append(dict(sequence=int(seq), monotonic_us=int(stamp), text=text))
    sequences = [record["sequence"] for record in records]
    if sequences != sorted(set(sequences)):
        raise ValueError("log sequences must be strictly increasing")
    log = [record["text"] for record in records]
    for marker in ("ramdiskd: ramdiskd: run 1,", "fsd: format: new ext4 filesystem "):
        if not any(line.startswith(marker) for line in log):
            raise ValueError(f"missing storage marker {marker}")
    for marker in (PREFIX + "programs directory verified candidate and denied open-for-write, rename and mkdir",
                   PREFIX + "RAM scratch synced", "init: settings-images-check exited with Ok(0)"):
        if log.count(marker) != 1:
            raise ValueError(f"missing or repeated marker {marker}")
    diagnoses = {
        "rollback": [SERVICE + "BadElf", FAILED],
        "changed-length": [SERVICE + "BadElf", FAILED],
        "wrong-isa": [WRONG_ISA],
        "stale": [RETIRED + f"(from {source}, shipped before this image was built) is retired; running the image's"],
        "missing-record": [RETIRED + "(no record of what it was built from) is retired; running the image's"],
    }
    if len([line for line in log if line.startswith(PREFIX + "phase ")]) != len(PHASES):
        raise ValueError("wrong number of phase records")
    phases, prior, pids = [], -1, set()
    for start, (phase, kind, clock) in enumerate(PHASES, 1):
        pattern = re.compile(re.escape(PREFIX) + rf"phase {phase} start={start} pid=([1-9]\d*) {kind} clock={clock}")
        for index, line in enumerate(log):
            match = pattern.fullmatch(line)
            if match is not None:
                break
        else:
            raise ValueError(f"phase {phase} missing")
        pid = int(match[1])
        if pid in pids or index <= prior:
            raise ValueError(f"phase {phase} has duplicate PID or is out of order")
        pids.add(pid)
        start_message = f"{SERVICE}start {start}" + (", shipped" if kind == "shipped" else "")
        window = log[prior + 1:index]
        starts = [line for line in window if line.startswith(SERVICE + "start ")]
        # Init only logs starts after the first. On the first the initctl list still checks the source flag.
        if starts != ([start_message] if start > 1 else []):
            raise ValueError(f"phase {phase} did not run expected image")
        serving = "oscar-settingsd: settingsd: serving" + (f", run {start}" if start > 1 else "")
        if [line for line in window if line.startswith("oscar-settingsd: settingsd: serving")] != [serving]:
            raise ValueError(f"phase {phase} settingsd readiness with store missing")
        observed = [line for line in window if line in (SERVICE + "BadElf", FAILED, WRONG_ISA) or line.startswith(RETIRED)]
        if observed != diagnoses.get(phase, []):
            raise ValueError(f"phase {phase} diagnostics {observed!r}")
        phases.append(dict(phase=phase, start=start, pid=pid, image=kind, clock=clock))
        prior = index
    if log.index(PREFIX + "RAM scratch synced") <= prior or log[-1] != "init: settings-images-check exited with Ok(0)":
        raise ValueError("missing final sync and successful client exit")
    return records, phases


def now():
    return datetime.now(timezone.utc).isoformat()


def write(path, record):
    pending = path.with_suffix(".tmp")
    pending.write_text(json.dumps(record, indent=2) + "\n")
    pending.replace(path)


def listen(args):
    build = json.loads((args.evidence / "build.json").read_text())
    image_id = build["image_id"]
    is_vm = build["machine"] == "qemu"
    receipt = args.evidence / ("vm-receipt.json" if is_vm else "physical-receipt.json")
    if receipt.exists():
        raise SystemExit(f"already observed: {receipt}")
    receiver, port = build["receiver"].split(":")
    frames, count, sender = {}, None, None
    challenge = secrets.token_hex(16)
    pattern = re.compile(rf"DROSS-E-1 {image_id} (\d{{1,2}})/(\d{{1,2}})\n([^\n]+)")
    proof = f"DROSS-PROOF {image_id} {challenge}"
    challenge_wire = f"DROSS-CHALLENGE {image_id} {challenge}".encode()
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp:
        udp.bind((args.bind or ("127.0.0.1" if is_vm else receiver), int(port)))
        print(f"listening on {udp.getsockname()} for {build['machine']} image {image_id}", flush=True)
        deadline = time.monotonic() + args.seconds
        while (remaining := deadline - time.monotonic()) > 0:
            udp.settimeout(min(1, remaining))
            try:
                wire, peer = udp.recvfrom(1400)
            except socket.timeout:
                continue
            if peer[0] != build["observed_peer"] or sender not in (None, peer):
                continue
            text = wire.decode("utf-8", errors="replace")
            if text == proof and count == len(frames):
                lines = [frames[index] for index in range(count)]
                result = dict(build, peer=list(peer), challenge=challenge, challenge_pass=True,
                              proof_at=now(), raw_records=lines, linux_return=None)
                try:
                    result["records"], result["phases"] = verify(lines, build["source"])
                except ValueError as error:
                    result.update(markers_pass=False, error=str(error))
                    write(receipt, result)
                    raise SystemExit(str(error)) from error
                result["markers_pass"] = True
                write(receipt, result)
                print(f"challenge and {len(lines)} records verified in {receipt}", flush=True)
                return
            frame = pattern.fullmatch(text)
            if not frame:
                continue
            index, total = map(int, frame.groups()[:2])
            if not 0 <= index < total <= 96 or count not in (None, total):
                continue
            sender, count = peer, total
            record = frame[3]
            if index in frames and frames[index] != record:
                raise SystemExit(f"receipt changed at index {index}")
            frames[index] = record
            if len(frames) == count:
                udp.sendto(challenge_wire, sender)
    raise SystemExit(f"receipt timed out ({len(frames)}/{count or '?'} records from {sender})")


def record_return(args):
    before, after = [str(uuid.UUID(value)) for value in (args.before, args.after)]
    if before == after:
        raise SystemExit("expected a new Linux boot ID")
    path = args.evidence / "physical-receipt.json"
    record = json.loads(path.read_text())
    if not (record.get("markers_pass") and record.get("challenge_pass")) or record.get("linux_return"):
        raise SystemExit("expected an unfinalized successful physical receipt")
    record["linux_return"] = dict(before=before, after=after, recorded_at=now(), evidence=args.operator_log)
    write(path, record)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(required=True)
    udp = modes.add_parser("listen")
    udp.add_argument("evidence", type=Path)
    udp.add_argument("--bind")
    udp.add_argument("--seconds", required=True, type=int, help="listener budget, including the wait for the slot")
    udp.set_defaults(action=listen)
    linux = modes.add_parser("record-return")
    linux.add_argument("evidence", type=Path)
    linux.add_argument("--before", required=True)
    linux.add_argument("--after", required=True)
    linux.add_argument("--operator-log", required=True)
    linux.set_defaults(action=record_return)
    args = parser.parse_args()
    if args.action == listen and args.seconds <= 0:
        parser.error("--seconds must be positive")
    args.action(args)


if __name__ == "__main__":
    main()
