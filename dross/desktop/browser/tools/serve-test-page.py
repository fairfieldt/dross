#!/usr/bin/env python3
"""Serve the browser's scripted test page over HTTP or HTTPS, and log each request.

The page is engine/m2/window-page.html with its title replaced, so the window
script can tell it from the built-in copy and run the same interaction on it.
Every request is appended to --log as one JSON line (client, method, path,
user agent, status), which records what the browser actually fetched.
"""
import argparse
import html
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import ssl
import time

PAGE = Path(__file__).resolve().parents[1]/'engine/m2/window-page.html'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bind', required=True, help='Address to listen on')
    parser.add_argument('--port', type=int, required=True)
    parser.add_argument('--title', required=True, help='Title for the served page')
    parser.add_argument('--log', type=Path, required=True)
    parser.add_argument('--cert', type=Path, help='PEM certificate chain: serve HTTPS')
    parser.add_argument('--key', type=Path, help='PEM private key for --cert')
    args = parser.parse_args()
    assert bool(args.cert) == bool(args.key), '--cert and --key go together'
    page = PAGE.read_text()
    assert page.count('Local page') == 2
    body = page.replace('<title>Local page</title>', f'<title>{html.escape(args.title)}</title>').encode()
    log = args.log.open('a', buffering=1)
    # /storage?nonce=N keeps N in localStorage (title Stored-N); /storage shows what
    # an earlier browser process left there (Restored-N, or Empty). Either reports its
    # title back as /report?state=TITLE, which the log records.
    storage = (b'<!doctype html><meta charset="utf-8"><title>Loading</title><body>'
               b'<h1 id="state">Loading</h1><script>'
               b'const nonce = new URLSearchParams(location.search).get("nonce");'
               b'const kept = localStorage.getItem("nonce");'
               b'if (nonce) { localStorage.setItem("nonce", nonce); document.title = "Stored-" + nonce; }'
               b'else { document.title = kept ? "Restored-" + kept : "Empty"; }'
               b'document.getElementById("state").textContent = document.title;'
               b'fetch("/report?state=" + encodeURIComponent(document.title));'
               b'</script>')
    # /long: a text field and a tall page. It reports typed-TEXT once five characters are in
    # the field and scrolled-Y after scrolling stops. /second reports second-loaded.
    report = b'const report = s => fetch("/report?state=" + encodeURIComponent(s));'
    # /locking?n=N: N rounds of a localStorage write and read and an IndexedDB put, each its own transaction, so the
    # browser's SQLite takes and gives back its locks N times; it reports locking-ok-N-COUNT (COUNT "none" where the
    # engine has no IndexedDB) or locking-failed-WHY. /locking?check reports locking-kept-LAST-COUNT: what is still
    # there after the browser started again.
    locking = (b'<!doctype html><meta charset="utf-8"><title>Locking</title><body><script>' + report +
               b'const q = new URLSearchParams(location.search), n = +(q.get("n") || 200);'
               b'const idb = () => new Promise((ok, no) => { const r = indexedDB.open("locking", 1);'
               b' r.onupgradeneeded = () => r.result.createObjectStore("s"); r.onsuccess = () => ok(r.result); r.onerror = () => no(r.error); });'
               b'const tx = (db, mode, f) => new Promise((ok, no) => { const t = db.transaction("s", mode), r = f(t.objectStore("s"));'
               b' t.oncomplete = () => ok(r && r.result); t.onerror = () => no(t.error); });'
               b'(async () => { try {'
               b' const db = window.indexedDB ? await idb() : null;'
               b' if (q.has("check")) { const count = db ? await tx(db, "readonly", s => s.count()) : "none";'
               b'  report("locking-kept-" + localStorage.getItem("locking-last") + "-" + count); return; }'
               b' for (let i = 0; i < n; i++) { localStorage.setItem("locking-" + (i % 16), String(i));'
               b'  if (localStorage.getItem("locking-" + (i % 16)) !== String(i)) throw "localStorage read back";'
               b'  if (db) await tx(db, "readwrite", s => s.put(i, i)); }'
               b' localStorage.setItem("locking-last", String(n));'
               b' report("locking-ok-" + n + "-" + (db ? await tx(db, "readonly", s => s.count()) : "none"));'
               b'} catch (e) { report("locking-failed-" + e); } })();</script>')
    long = (b'<!doctype html><meta charset="utf-8"><title>Long page</title>'
            b'<body style="margin:0;font:24px sans-serif"><input id="text" style="font-size:24px;margin:16px">'
            b'<div style="height:6000px;background:linear-gradient(#fff,#36c)"></div><script>' + report +
            b'const text = document.getElementById("text"); text.focus();'
            b'text.addEventListener("input", () => { if (text.value.length >= 5) report("typed-" + text.value); });'
            b'let timer; addEventListener("scroll", () => { clearTimeout(timer);'
            b' timer = setTimeout(() => report("scrolled-" + Math.round(scrollY)), 400); });'
            b'report("long-loaded");</script>')
    # /anim: text and a box that move every animation frame, so the browser renders continuously;
    # it reports frames-N every 5 s (requestAnimationFrame callbacks) for steady-state timings.
    anim = (b'<!doctype html><meta charset="utf-8"><title>Animation</title>'
            b'<body style="margin:0;font:20px sans-serif"><p>Text that stays put, with <b>bold</b> and <i>italic</i> runs, '
            b'as a page would have.</p><div id="box" style="position:absolute;width:120px;height:120px;'
            b'background:linear-gradient(45deg,#c33,#36c);border-radius:16px"></div><script>' + report +
            b'let frames = 0, start = performance.now(), last = start;'
            b'function step(now) { frames++; const t = (now - start) / 1000;'
            b' const box = document.getElementById("box");'
            b' box.style.left = (200 + 150 * Math.sin(t * 2)) + "px"; box.style.top = (150 + 100 * Math.cos(t * 3)) + "px";'
            b' if (now - last > 5000) { report("frames-" + frames); last = now; } requestAnimationFrame(step); }'
            b'requestAnimationFrame(step);</script>')
    # /dialogs: alert, confirm and prompt in turn; it reports confirm-RESULT and prompt-RESULT. /controls: a select,
    # a colour input, a file input and the page's context menu, each placed where the controls check clicks; it reports
    # select-VALUE, color-VALUE, file-NAME-TEXT (the picked file's name and first line) and menu-opened.
    dialogs = (b'<!doctype html><meta charset="utf-8"><title>Dialogs</title><body><script>' + report +
               b'setTimeout(() => { alert("one"); report("confirm-" + confirm("two"));'
               b' report("prompt-" + prompt("three", "x")); }, 500);</script>')
    controls = (b'<!doctype html><meta charset="utf-8"><title>Controls</title><body style="margin:0;font:24px sans-serif">'
                b'<select id="s" style="position:absolute;left:16px;top:16px;width:300px;height:40px;font-size:24px">'
                b'<option value="a">A</option><option value="b">B</option><optgroup label="More">'
                b'<option value="c">C</option></optgroup></select>'
                b'<input id="c" type="color" value="#000000" style="position:absolute;left:16px;top:96px;width:300px;height:40px">'
                b'<input id="f" type="file" accept=".txt" style="position:absolute;left:16px;top:176px;width:300px;height:40px">'
                b'<script>' + report +
                b'const s = document.getElementById("s"); s.addEventListener("change", () => report("select-" + s.value));'
                b'const c = document.getElementById("c"); for (const kind of ["input", "change"]) c.addEventListener(kind, () => report(kind + "-color-" + c.value));'
                b'const f = document.getElementById("f"); f.addEventListener("change", async () => {'
                b' const file = f.files[0]; report("file-" + (file ? file.name + "-" + (await file.text()).split("\\n")[0] : "none")); });'
                b'addEventListener("contextmenu", () => report("menu-opened"));'
                b'report("controls-loaded");</script>')
    second = (b'<!doctype html><meta charset="utf-8"><title>Second page</title><h1>Second page</h1><script>'
              + report + b'report("second-loaded");</script>')

    class Handler(BaseHTTPRequestHandler):
        protocol_version = 'HTTP/1.1'

        def do_GET(self):
            path = self.path.split('?')[0]
            data = {'/page': body, '/storage': storage, '/long': long, '/second': second, '/anim': anim,
                    '/dialogs': dialogs, '/controls': controls, '/locking': locking, '/report': b'ok\n'}.get(path)
            status = 200 if data else 404
            data = data or b'not found\n'
            self.send_response(status)
            self.send_header('Content-Type', 'text/html; charset=utf-8' if status == 200 else 'text/plain')
            self.send_header('Content-Length', str(len(data)))
            self.send_header('Cache-Control', 'no-store')
            self.end_headers()
            self.wfile.write(data)
            log.write(json.dumps({'time': time.time(), 'client': self.client_address[0],
                                  'method': 'GET', 'path': self.path, 'status': status,
                                  'user_agent': self.headers.get('User-Agent'),
                                  'tls': args.cert is not None}) + '\n')

        def log_message(self, *_):
            pass

    server = ThreadingHTTPServer((args.bind, args.port), Handler)
    if args.cert:
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(args.cert, args.key)
        server.socket = context.wrap_socket(server.socket, server_side=True)
    print(f"serving {'https' if args.cert else 'http'}://{args.bind}:{args.port}/page title={args.title!r}", flush=True)
    server.serve_forever()


if __name__ == '__main__':
    main()
