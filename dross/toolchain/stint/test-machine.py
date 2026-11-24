#!/usr/bin/env python3
"""Enroll an Oscar VM and exercise Stint through an isolated real Webb3 server."""
import argparse
import contextlib
import http.client
import json
import os
import re
import signal
import socket
import sqlite3
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import quote

import test_machine_tls

HERE = Path(__file__).resolve().parent
EMAIL = "acceptance@example.test"


def ident():
    return str(uuid.uuid4())


class Model(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        try:
            if self.path != "/v1/chat/completions":
                raise ValueError("unexpected model endpoint")
            if self.headers.get("Authorization") != "Bearer " + self.server.credential:
                raise ValueError("model did not receive its current provider credential")
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            messages = body["messages"]
            if body["model"] != "test" or not body["stream"]:
                raise ValueError("unexpected model or streaming setting")
            user = max(i for i, msg in enumerate(messages) if msg["role"] == "user")
            prompt = json.dumps(messages[user]["content"]).lower()
            turn = "third" if "reboot" in prompt else "second" if "reopen" in prompt else "first"
            replies = [m for m in messages[user + 1:] if m["role"] == "tool"]
            tool_names = [t["function"]["name"] for t in body["tools"]]
            lua = tool_names == ["run_lua"]
            if lua:
                # Stint 0.2.0: the MCP tools are Lua functions, listed in run_lua's description.
                card = body["tools"][0]["function"]["description"]
                outward = {"webb3__" + n for n in re.findall(r"^webb3\.(\w+)\{", card, re.M)}
            else:
                outward = {n for n in tool_names if n.startswith("webb3__")}

            def tool_call(name, args):
                if lua:
                    fields = ", ".join(f"{k} = {json.dumps(v)}" for k, v in args.items())
                    args = {"code": f"print({name.replace('webb3__', 'webb3.', 1)}{{{fields}}})"}
                    name = "run_lua"
                return {"tool_calls": [{"index": 0, "id": "call_" + name, "type": "function",
                                        "function": {"name": name, "arguments": json.dumps(args)}}]}
            if "stand by for handoff" in prompt:
                delta, reason = {"content": "recipient standing by"}, "stop"
            elif "send the fixture handoff" in prompt or "fixture ping " in prompt:
                if outward != {"webb3__send_message", "webb3__acknowledge_task_delivery"}:
                    raise ValueError(f"incorrect guest MCP catalog: {sorted(outward)}")
                sender = "send the fixture handoff" in prompt
                if sender and len(replies) == 2:
                    if "does not belong to your task" not in json.dumps(replies[-1]["content"]).lower():
                        raise ValueError("sender could acknowledge another session's delivery")
                    delta, reason = {"content": "mismatched receipt refused"}, "stop"
                elif not sender and replies:
                    delta, reason = {"content": "handoff tool returned"}, "stop"
                else:
                    if sender and not replies:
                        name = "webb3__send_message"
                        args = {"task": re.search(r"stint:[a-f0-9-]{36}", prompt)[0],
                                "message": "Fixture ping " + self.server.seed}
                    else:
                        name = "webb3__acknowledge_task_delivery"
                        if not sender:
                            self.server.delivery_id = re.search(r"delivery id: ([a-f0-9-]{36})", prompt)[1]
                            self.server.delivered.set()
                        if not self.server.delivered.wait(15):
                            raise ValueError("recipient did not receive the delivery note")
                        args = {"deliveryId": self.server.delivery_id}
                    delta, reason = tool_call(name, args), "tool_calls"
            elif not replies:
                tools = tool_names
                command = "cat seed.txt > proof.txt && cat proof.txt" if turn == "first" else "cat proof.txt"
                if tools == ["run_lua"]:
                    # Stint 0.2.0: the one tool is a Lua script. It first checks the native C
                    # runtime under Lua: a caught error (setjmp/longjmp), string order
                    # (strcoll) and number reading (localeconv).
                    code = ('local ok, err = pcall(error, "probe")\n'
                            'assert(not ok and tostring(err):find("probe", 1, true), "pcall did not catch")\n'
                            'assert("apple" < "banana" and tonumber("2.5") * 2 == 5, "order or numbers")\n'
                            f'print(shell({json.dumps(command)}).text)')
                    name, arguments = "run_lua", {"code": code}
                elif "shell" in tools:
                    name, arguments = "shell", {"command": command}
                else:
                    raise ValueError("Stint advertised neither run_lua nor shell")
                call = {"index": 0, "id": "call_" + turn, "type": "function",
                        "function": {"name": name, "arguments": json.dumps(arguments)}}
                delta, reason = {"tool_calls": [call]}, "tool_calls"
            else:
                if self.server.seed not in json.dumps(replies[-1]["content"]):
                    raise ValueError(f"{turn} shell result lacked the guest file contents")
                delta, reason = {"content": f"{turn} receipt {self.server.seed}"}, "stop"
            self.server.events.append((turn, reason))
            chunks = [{"choices": [{"index": 0, "delta": d, "finish_reason": r}]}
                      for d, r in [(delta, None), ({}, reason)]]
            response = "".join("data: " + json.dumps(c) + "\n\n" for c in chunks)
            data = (response + "data: [DONE]\n\n").encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
        except Exception as exc:
            self.server.error = str(exc)
            self.send_error(400)


@contextlib.contextmanager
def process(argv, log):
    with log.open("ab") as output:
        proc = subprocess.Popen(argv, stdout=output, stderr=subprocess.STDOUT, start_new_session=True)
        try:
            yield proc
        finally:
            if proc.poll() is None:
                os.killpg(proc.pid, signal.SIGTERM)
                try:
                    proc.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    os.killpg(proc.pid, signal.SIGKILL)
                    proc.wait()


def exercise(args, root, model, port):
    tls, ca = test_machine_tls.create(root)
    ssl_context = ssl.create_default_context(cafile=ca)
    url = f"https://127.0.0.1:{port}"
    config = root / "webb3.toml"
    config.write_text(f'listen = "127.0.0.1:{port}"\ndata_dir = {json.dumps(str(root / "db"))}\n'
                      f'[google]\nclient_id = "fixture"\nclient_secret = "fixture"\n'
                      f'allowed_emails = ["{EMAIL}"]\nauth_url = "{url}/unused"\ntoken_url = "{url}/unused"\n' + tls)
    key = subprocess.check_output([args.server_binary, "device", "add", "--email", EMAIL,
                                   "--config", config], stderr=subprocess.PIPE, text=True).strip()
    if not re.fullmatch(r"[0-9a-fA-F]{64}", key):
        raise RuntimeError("unexpected device key format")

    def api(path, body=None):
        with contextlib.closing(http.client.HTTPSConnection("127.0.0.1", port, timeout=5, context=ssl_context)) as conn:
            conn.request("POST" if body is not None else "GET", path,
                         json.dumps(body) if body is not None else None,
                         {"Cookie": "webb3_session=" + key, "Origin": url, "Content-Type": "application/json"})
            res = conn.getresponse()
            if res.status >= 300:
                raise RuntimeError(f"Webb3 returned HTTP {res.status} for {path.split('?')[0]}")
            return json.loads(res.read())

    server_args = [args.server_binary, "serve", "--config", config]
    name = "oscar-check-" + ident()[:8]
    workspace = root / "workspace"
    workspace.mkdir()
    (workspace / "seed.txt").write_text(model.seed + "\n")
    machine = root / "machine.json"
    machine.write_text(json.dumps({"name": name, "server": f"https://controller.test:{port}", "ca_file": "ca.pem"}))
    home = root / "stint"
    providers = home / "providers"
    providers.mkdir(parents=True)
    key_file = root / "model-key"
    key_file.write_text(model.credential)
    (providers / "local.json").write_text(json.dumps({
        "group": "Fixture", "order": 10, "api": "chat", "baseUrl": f"http://model.test:{model.server_port}/v1",
        "key": {"file": str(key_file)}, "properties": {"window": 32768},
        "models": {"test": {"name": "Fixture model", "efforts": ["low", "high"], "defaultEffort": "low"}}}))
    (home / "config.json").write_text(json.dumps({"default": "local/test"}))
    vm = [sys.executable, HERE / "run-machine.py", "--state", root / "state", "--machine", machine,
          "--stint-home", home, "--ca", ca, "--workspace", workspace, "--stint-source", args.stint_source,
          "--map-host", "controller.test=127.0.0.1", "--map-host", "model.test=127.0.0.1",
          "--log", root / "console.log"]

    with contextlib.ExitStack() as stack:
        stop_server = contextlib.ExitStack()
        stack.enter_context(stop_server)
        server = stop_server.enter_context(process(server_args, root / "server.log"))
        guest = None

        def wait(label, check):
            end = time.monotonic() + args.timeout
            while time.monotonic() < end:
                if server.poll() is not None or (guest and guest.poll() is not None):
                    raise RuntimeError(f"process exited while waiting for {label}")
                if model.error:
                    raise RuntimeError(model.error)
                try:
                    found = check()
                    if found:
                        print(label, flush=True)
                        return found
                except (ConnectionRefusedError, ConnectionResetError):
                    pass
                time.sleep(.5)
            raise RuntimeError(f"timeout waiting for {label}")

        def connected():
            return next((m for m in api("/api/machines")["machines"]
                         if m["name"] == name and m["connected"] and m["os"] == "dross"
                         and m["vm"] is None and m["harnesses"].get("stint")
                         and "local/test" in json.dumps(m["models"])), None)

        def applied(cmd):
            result = api("/api/commands/" + cmd["id"])
            if result["state"] in ("failed", "expired", "canceled"):
                raise RuntimeError("command failed: " + str(result.get("error")))
            return result if result["state"] == "applied" else None

        wait("isolated Webb3 ready", lambda: "machines" in api("/api/machines"))
        guest_context = stack.enter_context(contextlib.ExitStack())
        guest = guest_context.enter_context(process(vm, root / "guest.log"))
        request = wait("guest requested enrollment", lambda: next((r for r in
            api("/api/machines/requests")["requests"] if r["name"] == name and
            r["state"] == "pending" and not r["replaces"]), None))
        api("/api/machines/requests/" + quote(request["code"], safe=""), {"add": True})
        machine_id = wait("native Stint visible", connected)["id"]
        catalog = connected()["models"]["stint"]
        listed = catalog["models"][0]
        if (catalog["defaultModel"], listed["group"], listed["efforts"], listed["defaultEffort"]) != (
                "local/test", "Fixture", ["low", "high"], "low"):
            raise RuntimeError("incorrect model picker metadata")
        start = api("/api/sessions", {"machineId": machine_id, "harness": "stint", "model": "local/test",
                    "cwd": "/workspace", "prompt": "Copy the seed file and read the copy.",
                    "clientMessageId": ident()})
        start_session = wait("task started", lambda: applied(start))["sessionId"]
        session = quote(start_session, safe="")
        path = "/api/sessions/" + session

        def projected(turn):
            items = api(path + "/items?limit=500")["items"]
            return any(i["kind"] == "agentMessage" and f"{turn} receipt {model.seed}" in json.dumps(i)
                       for i in items)

        wait("first shell result projected", lambda: projected("first"))
        stop_server.close()
        server = stop_server.enter_context(process(server_args, root / "server.log"))
        if wait("guest reconnected", connected)["id"] != machine_id:
            raise RuntimeError("reconnection changed the enrolled machine id")
        follow = api(path + "/commands", {"kind": "send", "payload": {"delivery": "auto",
                     "content": [{"type": "text", "text": "Reopen the file and read its contents."}]},
                     "clientMessageId": ident()})
        wait("follow-up delivered", lambda: applied(follow))
        wait("second shell result projected", lambda: projected("second"))
        guest_context.close()
        guest = None
        wait("Oscar powered off", lambda: not any(m["id"] == machine_id and m["connected"]
                                                   for m in api("/api/machines")["machines"]))
        model.credential = ident()
        key_file.write_text(model.credential)
        reboot = [sys.executable, HERE / "run-machine.py", "--state", root / "state",
                  "--no-build", "--log", root / "reboot.log"]
        guest = guest_context.enter_context(process(reboot, root / "guest.log"))
        if wait("enrolled Oscar returned after reboot", connected)["id"] != machine_id:
            raise RuntimeError("guest reboot changed the enrolled identity")
        if not projected("first") or not projected("second"):
            raise RuntimeError("history missing after reboot")
        resume = api(path + "/commands", {"kind": "send", "payload": {"delivery": "auto",
                     "content": [{"type": "text", "text": "Read the file again after reboot."}]},
                     "clientMessageId": ident()})
        wait("stored Stint session resumed", lambda: applied(resume))
        wait("rebooted guest read persisted file", lambda: projected("third"))
        if model.events != [(t, r) for t in ("first", "second", "third") for r in ("tool_calls", "stop")]:
            raise RuntimeError("unexpected model request sequence")

        recipient_cmd = api("/api/sessions", {"machineId": machine_id, "harness": "stint",
                            "cwd": "/workspace", "prompt": "Stand by for handoff.", "clientMessageId": ident()})
        recipient = wait("second Oscar session started", lambda: applied(recipient_cmd))["sessionId"]
        send = api(path + "/commands", {"kind": "send", "payload": {"delivery": "auto",
                   "content": [{"type": "text", "text": "Send the fixture handoff to " + recipient}]},
                   "clientMessageId": ident()})
        wait("sender received test instruction", lambda: applied(send))
        with contextlib.closing(sqlite3.connect(root / "db/db.sqlite")) as db:
            def receipts():
                return db.execute("""SELECT d.recipient, c.client_message_id FROM delivery_receipts d JOIN commands c
                    ON c.id=d.command_id WHERE c.sender=? AND c.session_id=?""",
                    (start_session, recipient)).fetchall()
            wait("webb3 recorded the recipient's acknowledgment of the sender's message", receipts)
            rows = receipts()
            if len(rows) != 1 or rows[0][0] != recipient:
                raise RuntimeError("duplicate or misattributed delivery receipt")
            wait("webb3 refused acknowledgment by the sender", lambda: any(
                i["kind"] == "agentMessage" and "mismatched receipt refused" in json.dumps(i)
                for i in api(path + "/items?limit=500")["items"]))
            if receipts() != rows:
                raise RuntimeError("wrong-session acknowledgment changed the receipt")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server-binary", type=Path, required=True)
    parser.add_argument("--stint-source", type=Path, required=True)
    parser.add_argument("--timeout", type=int, default=600, help="seconds per checkpoint")
    args = parser.parse_args()
    os.umask(0o077)
    target = HERE.parent / "target"
    target.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="machine-check-", dir=target) as tmp:
        with ThreadingHTTPServer(("127.0.0.1", 0), Model) as model:
            model.delivered = threading.Event()
            model.seed, model.events, model.error = ident(), [], None
            model.credential = ident()
            thread = threading.Thread(target=model.serve_forever, daemon=True)
            thread.start()
            try:
                with socket.socket() as sock:
                    sock.bind(("127.0.0.1", 0))
                    port = sock.getsockname()[1]
                exercise(args, Path(tmp), model, port)
            except Exception:
                # The temporary state contains a device database and private keys. Only
                # retain the diagnostic lines, with enrollment URLs and tokens removed.
                for log in (Path(tmp) / "guest.log", Path(tmp) / "console.log", Path(tmp) / "reboot.log", Path(tmp) / "server.log"):
                    if log.exists():
                        lines = log.read_text(errors="replace").splitlines()
                        print(f"Last lines of {log.name}", file=sys.stderr)
                        for line in lines[-25:]:
                            if re.search(r"(?i)authorization|bearer|session=|cookie|token|approve|enroll|code=|requests/|/add/", line):
                                continue
                            print(re.sub(r"\b[0-9a-fA-F]{64}\b", "[redacted]", line), file=sys.stderr)
                raise
            finally:
                model.shutdown()
                thread.join()


if __name__ == "__main__":
    main()
