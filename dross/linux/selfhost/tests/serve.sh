#!/bin/sh
# Serves logins until a session makes /work/login-done, for login-check.sh, which logs in from outside the machine.
mkdir -p /etc/dropbear
dropbearconvert openssh dropbear /etc/hostkey.pem /etc/dropbear/hostkey
dropbear -F -r /etc/dropbear/hostkey -p 22 &
sshd=$!
echo "LADDER serve: ready"
while [ ! -e /work/login-done ]; do sleep 1; done
kill "$sshd"
wait "$sshd" 2>/dev/null
echo "LADDER serve: done"
