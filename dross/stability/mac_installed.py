#!/usr/bin/env python3
"""Boot Indite's retained installation through the normal Mac lifecycle."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import time

import deck_run
import desktop_ready
import indite_install
import mac_run
import run_manifest

MAX_SECONDS = 20 * 60 * 60
FAILURES = ('panic on cpu', 'kernel fault', 'checks FAILED', 'BadElf')


def receipt_for(manifest):
    if (manifest['target'] != 'indite' or manifest['profile'] != 'indite-installed' or
        not 1 <= manifest['duration_seconds'] <= MAX_SECONDS or manifest.get('options') or
        len(manifest['artifacts']) != 1):
        raise ValueError('requires an Indite installed desktop, 1..72000 seconds, and one receipt')
    path = manifest['artifacts'][0]['path']
    if run_manifest.remote(path): raise ValueError('installation receipt must be retained on the controller')
    receipt = json.loads(Path(path).read_text())
    if (receipt.get('format') != 'dross-indite-install-v1' or
        receipt.get('source') != manifest['source_commit_claimed'] or
        not re.fullmatch('[0-9a-f]{64}', receipt.get('sha256','')) or
        not re.fullmatch('[0-9a-f]{32}', receipt.get('token',''))):
        raise ValueError('installation receipt/source mismatch')
    return receipt


def drain_problems(text):
    problems = []
    for marker in ('graphics shutdown: trashcan acknowledged close and exited normally',
                   'graphics shutdown: native applications, display and GPU drained'):
        if marker not in text: problems.append('missing: '+marker)
    # A gpud on a `native` line reports through its supervisor channel, one on a `service` line through init.
    stopped = text.count('supervisor: drained GPU stopped') + len(re.findall(r'graphics shutdown: the gpud\S* service stopped its engines and exited', text))
    if stopped < 2: problems.append('both native GPUs did not report drained stop')
    return problems


class Backend(mac_run.Backend):
    def __init__(self, out, ticket, receipt, seconds, qualify=None):
        super().__init__(out, 'indite', ticket)
        self.receipt, self.seconds = receipt, seconds
        self.selection = None; self.reboot_requested = False; self.observation = None
        self.session_stopped_normally = False
        self.qualify = qualify; self.offline_qualification = None

    def action(self, action, config, image=None):
        if action == 'baseline':
            config.update(size=self.receipt['size'], sha256=self.receipt['sha256'])
            return super().action(action, config)
        if action == 'stage':
            self.selection = indite_install.select(self.receipt, self.out/'select-installed', self.ticket)
            if self.selection['before'] != config['before']:
                raise deck_run.RemoteUncertain('host changed between installed baseline and selection')
            return self.selection
        if action == 'restore' and self.selection and (not self.reboot_requested or
            (self.observation and not self.observation.get('returned') and self.observation.get('old_linux_responsive'))):
            result = indite_install.unselect(self.receipt, self.selection, self.out/'unselect-installed', self.ticket)
            return {**result, 'restored':result['unselected']}
        return super().action(action, config, image)

    def reboot(self):
        self.reboot_requested = True
        return super().reboot()

    def sample(self, index):
        result = subprocess.run(self.native+['printf "DROSS_NONCE_%s\\n" "$((334+5))"; cat /etc/dross-build.json; /usr/bin/logdump'],
                                capture_output=True, timeout=8)
        if result.returncode or not result.stdout.startswith(b'DROSS_NONCE_339\n'): return None
        text = result.stdout.decode(errors='replace')
        (self.out/f'native-{index:04d}.log').write_text(text)
        report = json.JSONDecoder().raw_decode(text.split('\n',1)[1].lstrip())[0]
        return report.get('source_sha'), text

    def model_response(self):
        body = json.dumps({'input':'Name three colours of the rainbow.','max_output_tokens':24})
        result = subprocess.run(['/usr/bin/curl','-sS','--connect-timeout','1','--max-time','12',
            '-H','Content-Type: application/json','--data-binary',body,'http://192.168.0.66:8000/v1/responses'],
            capture_output=True, timeout=15)
        if result.returncode: return False
        value = json.loads(result.stdout)
        text = [part['text'] for message in value.get('output',[]) for part in message.get('content',[])
                if part.get('type') == 'output_text' and part.get('text')]
        if not text: return False
        (self.out/'model-response.json').write_bytes(result.stdout)
        return True

    def progress(self, **values):
        state = json.loads((self.out/'result.json').read_text())
        state.update(values); deck_run.save(self.out/'result.json', state)
        return state

    def observe(self, old, source, seconds, interrupted):
        deadline = time.monotonic()+seconds; startup = min(deadline, time.monotonic()+240)
        ready_at = None; native_source = None; logs = []; failures = set(); index = 0
        live = None; live_stream = None; stop_reason = 'session deadline'
        live_offset = 0; live_tail = b''
        try:
            while time.monotonic() < deadline:
                if interrupted(): stop_reason = 'STOP, signal, or lease yield'; break
                if ready_at is None and time.monotonic() >= startup: break
                if ready_at is not None and time.monotonic()-ready_at >= self.seconds: break
                try:
                    # Readiness needs one source/desktop report. After READY the
                    # existing kernel stream covers failures and final drain;
                    # repeatedly copying logdump would load an otherwise idle guest.
                    sample = self.sample(index) if ready_at is None else None
                    index += 1
                    if sample:
                        native_source, text = sample; logs.append(text)
                        if native_source != source:
                            failures.add('native source mismatch'); break
                        failures.update(marker for marker in FAILURES if marker in text)
                        if live is None:
                            live_stream = (self.out/'live-kmsg.log').open('xb')
                            live = subprocess.Popen(self.native+['cat /dev/kmsg'], stdout=live_stream, stderr=subprocess.STDOUT)
                        if failures: break
                        # Ready: the build's commit (checked above), a frame, the launcher's list and its first app
                        # with no failure (desktop_ready), and trashcan's model answering.
                        desktop, problems = desktop_ready.readiness(text)
                        failed = [p for p in problems if p.startswith('failed: ')]
                        if ready_at is None and failed:
                            failures.update(failed); break
                        if ready_at is None and desktop and 'trusted control ready' in text and self.model_response():
                            if self.qualify:
                                try:
                                    self.offline_qualification = self.qualify(self.native,self.out/'pi-offline',source,self.target,self.ticket)
                                    if not self.offline_qualification.get('passed'): raise RuntimeError('offline Pi check did not pass')
                                except Exception as error:
                                    deck_run.save(self.out/'pi-offline-error.json',{'error':repr(error)})
                                    failures.add('offline Pi qualification failed');break
                            ready_at = time.monotonic()
                            state = self.progress(phase='ready', status='running', ready_unix=time.time(),
                                installed_image_sha256=self.receipt['sha256'], native_source_report=source,
                                native_desktop_ready=True, actual_model_response=True, heartbeat_unix=time.time())
                            if self.offline_qualification:
                                state['offline_pi_verified'] = True
                            deck_run.save(self.out/'READY.json', state)
                    if live_stream:
                        with (self.out/'live-kmsg.log').open('rb') as stream:
                            stream.seek(live_offset)
                            chunk = live_tail + stream.read()
                            live_offset = stream.tell()
                        failures.update(marker for marker in FAILURES if marker.encode() in chunk)
                        live_tail = chunk[-128:]
                        if failures: break
                except (OSError, ValueError, subprocess.SubprocessError): pass
                self.progress(heartbeat_unix=time.time())
                time.sleep(min(2, max(0, deadline-time.monotonic())))
            if ready_at is None: failures.add('normal source/compositor/launcher/model readiness not proved')
            self.progress(phase='requesting-normal-return', stop_reason=stop_reason)
            if native_source == source:
                try:
                    result = subprocess.run(self.native+['busybox reboot -f'], capture_output=True, timeout=12)
                    (self.out/'native-reboot.log').write_bytes(result.stdout+result.stderr)
                except subprocess.TimeoutExpired: pass
            # Continue observing Linux during STOP/yield; cleanup stays inside this lease.
            result = super().observe(old, source, max(1, min(240, deadline-time.monotonic())), lambda:False)
            self.observation = result
        finally:
            if live:
                try: live.wait(timeout=10)
                except subprocess.TimeoutExpired: live.terminate(); live.wait(timeout=10)
            if live_stream: live_stream.close()
        text = '\n'.join(logs)
        if (self.out/'live-kmsg.log').exists(): text += '\n'+(self.out/'live-kmsg.log').read_text(errors='replace')
        failures.update(marker for marker in FAILURES if marker in text)
        problems = drain_problems(text) if result.get('returned') else []
        failures.update(problems); failures.update(result.get('native_failures',[]))
        seen_source = result.get('native_source') or native_source
        result.update(native_seen=bool(native_source) or result.get('native_seen',False), native_source=seen_source,
                      source_matches=seen_source == source, native_failures=sorted(failures),
                      native_desktop_ready=ready_at is not None, actual_model_response=ready_at is not None,
                      normal_drain_verified=result.get('returned',False) and not problems,
                      installed_image_sha256=self.receipt['sha256'], stop_reason=stop_reason)
        if self.offline_qualification: result['offline_pi_qualification'] = self.offline_qualification
        self.session_stopped_normally = bool(ready_at is not None and result.get('returned') and not failures)
        return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--receipt',type=Path,required=True)
    parser.add_argument('--seconds',type=int,default=3600)
    parser.add_argument('--out',type=Path,required=True)
    args = parser.parse_args(); receipt = json.loads(args.receipt.read_text())
    out = args.out.resolve()
    if 'target' in out.parts: raise ValueError('results must be retained outside target')
    out.mkdir(mode=0o700,parents=True,exist_ok=False)
    manifest = run_manifest.prepare('indite',receipt['source'],'indite-installed',args.seconds,[args.receipt])
    receipt_for(manifest); deck_run.save(out/'prepared.json',manifest)
    import run_prepared
    result = run_prepared.run_hardware(out/'prepared.json',out/'run','indite')
    print(json.dumps(result,indent=2))
    return 0 if result['status']=='pass' else 1


if __name__ == '__main__': raise SystemExit(main())
