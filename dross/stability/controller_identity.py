"""Verify registered controller mode and tailnet identity before local locks."""
import json
import os
import re
import socket
import subprocess


def validate(machine, local_ips, registered_ips):
    if machine.get('controller') is not True:
        raise ValueError('hardware requires a controller-mode lease that survives reboot and yield')
    if not set(local_ips).intersection(registered_ips):
        raise ValueError('this host is not the registered hardware controller')


def inspect(target):
    r=subprocess.run(['gpuq','--on',target,'--json','status'],capture_output=True,text=True,check=True,timeout=30)
    machine=json.loads(r.stdout)['machine'];host=machine.get('ssh','')
    if not re.fullmatch(r'[A-Za-z0-9.-]+',host):raise ValueError('unsupported registered controller hostname')
    # The macOS executable also launches the GUI. Background scripts must force
    # CLI mode rather than relying on terminal-environment heuristics:
    # https://tailscale.com/docs/reference/tailscale-cli?tab=macos
    env = {**os.environ, 'TAILSCALE_BE_CLI': '1'}
    local=subprocess.run(['tailscale','ip','-4'],capture_output=True,text=True,check=True,timeout=15,env=env).stdout.splitlines()
    registered=sorted({x[4][0] for x in socket.getaddrinfo(host,None,socket.AF_INET)})
    validate(machine,local,registered)
    return {'registered_machine':machine,'local_tailnet_ips':local,'registered_controller_ips':registered}
