#!/usr/bin/env python3
"""Serve fresh Deck camera frames from an interactive Terminal session."""
import argparse
import json
import shutil
import subprocess
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


class Frames:
    def __init__(self):
        self.condition = threading.Condition()
        self.jpeg = None
        self.captured = 0.0
        self.number = 0

    def publish(self, jpeg):
        with self.condition:
            self.jpeg = jpeg
            self.captured = time.time()
            self.number += 1
            self.condition.notify_all()

    def snapshot(self, wait=0):
        with self.condition:
            if self.jpeg is None and wait:
                self.condition.wait_for(lambda: self.jpeg is not None, timeout=wait)
            age = time.time() - self.captured
            return self.jpeg, self.captured, self.number, age


class Camera:
    def __init__(self, frames, ffmpeg, device):
        self.frames = frames
        self.command = [ffmpeg, '-hide_banner', '-loglevel', 'error', '-nostdin',
                        '-f', 'avfoundation', '-framerate', '30',
                        '-video_size', '1920x1080', '-pixel_format', 'uyvy422',
                        '-i', device + ':none', '-vf', 'fps=5',
                        '-c:v', 'mjpeg', '-q:v', '2', '-f', 'image2pipe', 'pipe:1']
        self.stop = threading.Event()
        self.process = None
        self.thread = threading.Thread(target=self.run, daemon=True)

    def run(self):
        while not self.stop.is_set():
            try:
                with subprocess.Popen(self.command, stdout=subprocess.PIPE, bufsize=0) as process:
                    self.process = process
                    pending = bytearray()
                    while not self.stop.is_set():
                        chunk = process.stdout.read(65536)
                        if not chunk:
                            break
                        pending.extend(chunk)
                        while True:
                            start = pending.find(b'\xff\xd8')
                            if start < 0:
                                del pending[:-1]
                                break
                            end = pending.find(b'\xff\xd9', start + 2)
                            if end < 0:
                                del pending[:start]
                                break
                            self.frames.publish(bytes(pending[start:end + 2]))
                            del pending[:end + 2]
                        if len(pending) > 8 * 1024 * 1024:
                            pending.clear()
                    if process.poll() is None:
                        process.terminate()
                        try:
                            process.wait(timeout=2)
                        except subprocess.TimeoutExpired:
                            process.kill()
            except OSError as error:
                print(f'Camera: {error}', flush=True)
            finally:
                self.process = None
            if not self.stop.is_set():
                print('Camera disconnected; retrying in two seconds.', flush=True)
                self.stop.wait(2)

    def close(self):
        self.stop.set()
        process = self.process
        if process is not None and process.poll() is None:
            try:
                process.terminate()
            except ProcessLookupError:
                pass
        self.thread.join(timeout=3)


def handler_for(frames):
    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            path = self.path.split('?', 1)[0]
            if path not in ('/', '/frame.jpg', '/healthz'):
                self.send_error(404)
                return
            jpeg, captured, number, age = frames.snapshot(wait=5 if path != '/healthz' else 0)
            fresh = jpeg is not None and age < 3
            if path == '/healthz':
                body = json.dumps({'ready': fresh, 'frame': number,
                                   'age_seconds': round(age, 3) if jpeg else None}).encode()
                content_type = 'application/json'
            elif fresh:
                body, content_type = jpeg, 'image/jpeg'
            else:
                body, content_type = b'Camera unavailable. Check the Terminal output.\n', 'text/plain'
            self.send_response(200 if fresh else 503)
            self.send_header('Content-Type', content_type)
            self.send_header('Content-Length', str(len(body)))
            self.send_header('Cache-Control', 'no-store')
            if fresh:
                self.send_header('X-Frame-Number', str(number))
                self.send_header('X-Captured-At', f'{captured:.3f}')
            self.end_headers()
            try:
                self.wfile.write(body)
            except (BrokenPipeError, ConnectionResetError):
                pass

        def log_message(self, *_):
            pass
    return Handler


def tailnet_info():
    binary = shutil.which('tailscale')
    if binary:
        try:
            result = subprocess.run([binary, 'status', '--json'], capture_output=True,
                                    text=True, timeout=3, check=True)
            own = json.loads(result.stdout)['Self']
            address = next(ip for ip in own['TailscaleIPs'] if ':' not in ip)
            name = own['DNSName'].rstrip('.').split('.')[0]
            return address, name
        except (subprocess.SubprocessError, KeyError, ValueError, StopIteration):
            pass
    return None, None


def main():
    address, name = tailnet_info()
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bind', default=address, help='default: this Mac’s tailnet address')
    parser.add_argument('--port', type=int, default=8766)
    parser.add_argument('--device', default='C922 Pro Stream Webcam')
    args = parser.parse_args()
    if not args.bind:
        parser.error('Pass --bind with this Mac’s network address.')
    ffmpeg = shutil.which('ffmpeg')
    if not ffmpeg:
        parser.error('ffmpeg was not found in PATH.')
    frames = Frames()
    server = ThreadingHTTPServer((args.bind, args.port), handler_for(frames))
    server.daemon_threads = True
    camera = Camera(frames, ffmpeg, args.device)
    camera.thread.start()
    hostname = name + '.tdf.sh' if name else args.bind
    print(f'http://{hostname}:{server.server_port}/frame.jpg', flush=True)
    print('Leave this running. Press Control-C to stop.', flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
        camera.close()


if __name__ == '__main__':
    main()
