#!/usr/bin/env python3
"""qoi's endpoints, answered from Rag's own fixtures, with one line printed per request.

Rag is built against the shapes in spec 2.2 and the fixtures beside this file; this is
the same thing answered over a real socket, so a guest can be run against it without
touching Reddit. Every request is answered from a fixture, with nothing invented here:
a path this doesn't know is a 404, which is an answer Rag already has words for.

Run by itself it serves until killed and prints what it's asked:
    python3 tests/fake_qoi.py --port 0
It prints `fake-qoi listening 127.0.0.1:PORT` first, so a parent can read the port.
`--log FILE` keeps the same lines there, and `--anon` answers /api/me as someone with
no account, which is how a signed-out guest is run.
"""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlparse
import argparse
import sys
import threading

FIXTURES = Path(__file__).resolve().parent / "fixtures"
JSON = "application/json"
PNG = "image/png"


def answer(path, query, anonymous):
    """The file whose bytes answer this request, and what to call its type."""
    route = path.rstrip("/") or "/"
    if route == "/api/health":
        return "health.json", JSON
    if route == "/api/me":
        return ("me-anon.json" if anonymous else "me.json"), JSON
    if route == "/api/accounts":
        return "accounts.json", JSON
    if route == "/api/subs":
        return "subs.json", JSON
    if route == "/api/more":
        return "more.json", JSON
    if route == "/api/search":
        return "listing.json", JSON
    if route == "/api/vote":
        return "vote.json", JSON
    if route == "/api/comment":
        return "comment.json", JSON
    if route == "/api/submit":
        return "submit.json", JSON
    if route == "/api/subscribe":
        return "subscribe.json", JSON
    if route == "/api/account":
        return "accounts.json", JSON
    parts = [part for part in route.split("/") if part]
    # /api/r/NAME/about, /api/r/NAME/comments/ID, /api/r/NAME[/sort], /api/user/NAME.
    if parts[:2] == ["api", "r"] and len(parts) >= 3:
        if parts[3:5] == ["about", ""] or parts[3:] == ["about"]:
            return "about.json", JSON
        if parts[3:4] == ["comments"]:
            return "thread.json", JSON
        return "listing.json", JSON
    if parts[:2] == ["api", "user"] and len(parts) >= 3:
        return "listing.json", JSON
    # A picture. What isn't the one this serves has no bytes to give, which is the
    # failure Rag is asked to say something about.
    if route == "/media":
        wanted = parse_qs(query).get("u", [""])[0]
        return ("picture.png", PNG) if "example" in wanted or wanted == "" else (None, None)
    return None, None


class Handler(BaseHTTPRequestHandler):
    # HTTP/1.1, and the connection is kept when the client asks for that, as any
    # conforming server does: every answer carries its length, so one connection can
    # carry the next request. `--close` makes it hang up after each answer instead,
    # which is what qoi does today, since it still answers as HTTP/1.0.
    protocol_version = "HTTP/1.1"
    server: "Fake"

    def do_GET(self):
        self.reply()

    def do_POST(self):
        # The body is read and thrown away, so the connection ends cleanly.
        length = int(self.headers.get("Content-Length") or 0)
        if length:
            self.rfile.read(length)
        self.reply()

    def reply(self):
        wanted = urlparse(self.path)
        name, kind = answer(wanted.path, wanted.query, self.server.anonymous)
        body = (FIXTURES / name).read_bytes() if name else b'{"error": "not here"}\n'
        status = 200 if name else 404
        if name == "picture.png":
            body = self.server.picture
        self.send_response(status)
        self.send_header("Content-Type", kind or JSON)
        self.send_header("Content-Length", str(len(body)))
        if self.server.closing:
            self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)
        if self.server.closing:
            self.close_connection = True

    def log_request(self, code="-", size="-"):
        # One line per request: what was asked, and the status it was answered with.
        self.server.notice(f"{self.command} {self.path} -> {code}")


class Fake(ThreadingHTTPServer):
    """The server, its log, and the picture it hands out."""

    daemon_threads = True

    def __init__(self, address, anonymous=False, picture=b"", log=None, closing=False):
        super().__init__(address, Handler)
        self.closing = closing
        self.anonymous = anonymous
        self.picture = picture
        self.log = log
        self.requests = []

    def notice(self, line):
        self.requests.append(line)
        print(line, flush=True)
        if self.log:
            with self.log.open("a") as kept:
                kept.write(line + "\n")


def start(port=0, anonymous=False, log=None, closing=False):
    """Serves on a background thread; the port actually used is the server's own."""
    server = Fake(
        ("127.0.0.1", port), anonymous, (FIXTURES / "picture.png").read_bytes(), log, closing
    )
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    return server, thread


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--port", type=int, default=0, help="a port to serve on; 0 picks one")
    p.add_argument("--log", type=Path, help="a file to keep the request lines in as well")
    p.add_argument("--anon", action="store_true", help="answer /api/me with no account")
    p.add_argument(
        "--close",
        action="store_true",
        help="hang up after every answer, as qoi does today",
    )
    a = p.parse_args()
    server, thread = start(a.port, a.anon, a.log, a.close)
    print(f"fake-qoi listening 127.0.0.1:{server.server_address[1]}", flush=True)
    try:
        thread.join()
    except KeyboardInterrupt:
        server.shutdown()


if __name__ == "__main__":
    main()
