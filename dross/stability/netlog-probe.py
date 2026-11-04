"""Send a raw Ethernet UDP probe using the same route as Oscar netlog."""
import pathlib
import socket
import struct
import sys

source_ip, destination_ip, destination_mac, port = sys.argv[1:]
interface = 'enp12s0'
payload = b'Oscar-stability-netlog-probe'
source_mac = bytes.fromhex(pathlib.Path('/sys/class/net/'+interface+'/address').read_text().strip().replace(':', ''))
udp = struct.pack('!HHHH', 44555, int(port), 8+len(payload), 0)+payload
header = struct.pack('!BBHHHBBH4s4s', 0x45, 0, 20+len(udp), 0x0d33, 0, 64, 17, 0,
                     socket.inet_aton(source_ip), socket.inet_aton(destination_ip))
total = sum(struct.unpack('!10H', header))
while total >> 16: total = (total & 65535)+(total >> 16)
header = header[:10]+struct.pack('!H', (~total)&65535)+header[12:]
frame = bytes.fromhex(destination_mac.replace(':', ''))+source_mac+struct.pack('!H', 0x0800)+header+udp
with socket.socket(socket.AF_PACKET, socket.SOCK_RAW, socket.htons(0x0800)) as connection:
    connection.bind((interface, 0))
    print('probe bytes:', connection.send(frame))
