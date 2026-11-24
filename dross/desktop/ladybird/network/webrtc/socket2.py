"""Extend the shared native Socket2 adapter with real delegated UDP operations."""
from pathlib import Path
HERE = Path(__file__).resolve().parent

def install(source):
    path = source/'src/sys/dross/socket.rs'
    text = path.read_text()
    def replace(old, new, count=1):
        nonlocal text
        if text.count(old) != count:
            raise RuntimeError(f'Socket2 native source changed: {old!r}')
        text = text.replace(old, new)
    replace('use std::os::dross::net::{SocketExt, TcpStreamExt};',
            'use std::os::dross::net::{SocketExt, TcpStreamExt, UdpSocketExt};')
    replace('struct Config {\n', 'struct Config {\n    reuse_address: Option<bool>,\n    broadcast: bool,\n')
    replace('            nonblocking: Some(false),',
            '            reuse_address: Some(false),\n            broadcast: false,\n            nonblocking: Some(false),')
    replace('        config.nonblocking = None;',
            '        config.reuse_address = None;\n        config.nonblocking = None;')
    replace('let socket = net::UdpSocket::bind(address)?;',
            'let socket = net::UdpSocket::bind_with_reuse(&address, description.config.reuse_address.unwrap_or(false))?;', 2)
    replace('        socket.set_write_timeout(config.write)\n',
            '        socket.set_write_timeout(config.write)?;\n        socket.set_broadcast(config.broadcast)\n')
    for signature in ['set_reuse_address(&self, _value: bool) -> ()', 'reuse_address(&self) -> bool',
                      'set_broadcast(&self, _value: bool) -> ()', 'broadcast(&self) -> bool']:
        replace('    fn '+signature+';\n', '')
    text += '\n'+(HERE/'socket2-options.rs').read_text()
    path.write_text(text)
