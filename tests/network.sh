#!/bin/bash
# What Android can and can't reach through pasta, on a make-believe computer in namespaces of its own: with a router, a VPN
# that everything goes through, a bridge as for containers, and a DNS server that only listens on loopback.
# Nothing of the real network is used. Needs iproute2, python3 and unshare.
# usage: tests/network.sh <pasta>
set -euo pipefail
if [ -z "${INSIDE:-}" ]; then
  [ $# = 1 ] || { sed -n 's/^# //p' "$0" >&2; exit 2; }
  INSIDE=1 exec timeout 90 unshare --user --map-root-user --net --mount --pid --fork --kill-child --mount-proc "$0" "$(realpath "$1")"
fi
pasta=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mount -t tmpfs tmpfs /run
cat > "$work/serve.py" <<'P'
"""Says its name on TCP and UDP port 8000 of all addresses. With an address: also a DNS server there, for one made-up name."""
import socket, sys, threading
name = sys.argv[1].encode()
def transparent(s): # (may answer from any address, as a proxy: IP_TRANSPARENT, IPV6_TRANSPARENT)
    s.setsockopt(socket.IPPROTO_IP, 19, 1)
    if s.family == socket.AF_INET6: s.setsockopt(socket.IPPROTO_IPV6, 75, 1)
def tcp():
    s = socket.create_server(('::', 8000), family=socket.AF_INET6, dualstack_ipv6=True); transparent(s)
    while True:
        c = s.accept()[0]; c.sendall(name); c.close()
def udp(family, address):
    s = socket.socket(family, socket.SOCK_DGRAM); transparent(s)
    v6 = family == socket.AF_INET6
    if v6: s.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
    # (answers from the address that was asked: IP_PKTINFO, IPV6_RECVPKTINFO)
    s.setsockopt(*((socket.IPPROTO_IPV6, 49, 1) if v6 else (socket.IPPROTO_IP, 8, 1)))
    s.bind(address)
    while True:
        _, info, _, who = s.recvmsg(99, 99)
        s.sendmsg([name], [(l, t, d if v6 else bytes(4) + d[4:8] + bytes(4)) for l, t, d in info], 0, who)
def dns(address):
    s = socket.socket(socket.AF_INET6 if ':' in address else socket.AF_INET, socket.SOCK_DGRAM); s.bind((address, 53))
    while True:
        q, who = s.recvfrom(999)
        s.sendto(q[:2] + b'\x81\x80\0\1\0\1\0\0\0\0' + q[12:] + b'\xc0\x0c\0\1\0\1\0\0\0\x3c\0\4' + bytes([192, 0, 2, 7]), who)
jobs = [(tcp,), (udp, socket.AF_INET, ('0.0.0.0', 8000)), (udp, socket.AF_INET6, ('::', 8000))] + [(dns, a) for a in sys.argv[2:]]
for j in jobs: threading.Thread(target=j[0], args=j[1:]).start()
P
cat > "$work/ask.py" <<'P'
"""ask.py WANTED...: each is ADDRESS=ANSWER, by TCP and UDP ('-': none), or dns=ADDRESS (dhcp: all that DHCP gives)"""
import fcntl, socket, sys, threading, time
wrong = []
def ask(kind, address):
    s = socket.socket(socket.AF_INET6 if ':' in address else socket.AF_INET, kind); s.settimeout(1.5)
    try:
        s.connect(socket.getaddrinfo(address, 8000, type=kind)[0][4])
        if kind == socket.SOCK_DGRAM: s.send(b'?')
        return s.recv(99).decode() or '-'
    except OSError: return '-'
def dhcp():
    """The DNS servers that DHCP gives, as Android asks for them"""
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); s.settimeout(1.5)
    s.setsockopt(socket.SOL_SOCKET, socket.SO_BROADCAST, 1); s.setsockopt(socket.SOL_SOCKET, socket.SO_BINDTODEVICE, b'eth0')
    s.bind(('', 68)); mac = fcntl.ioctl(s, 0x8927, b'eth0'.ljust(40, b'\0'))[18:24] # SIOCGIFHWADDR
    s.sendto(b'\1\1\6\0PGUE\0\0\x80\0' + bytes(16) + mac + bytes(202) + b'\x63\x82\x53\x63' + b'\x35\1\1\x37\1\6\xff', ('255.255.255.255', 67))
    options, found = s.recv(2000)[240:], []
    while options and options[0] != 255:
        n = options[1]
        if options[0] == 6: found = [socket.inet_ntoa(options[i:i + 4]) for i in range(2, 2 + n, 4)]
        options = options[2 + n:]
    return found
def dns(server):
    if server == 'dhcp':
        servers = dhcp()
        return ' '.join(sorted({dns(a) for a in servers})) or 'no server'
    s = socket.socket(socket.AF_INET6 if ':' in server else socket.AF_INET, socket.SOCK_DGRAM); s.settimeout(1.5)
    try:
        s.connect((server, 53)); s.send(b'\1\2\1\0\0\1\0\0\0\0\0\0\4game\7example\0\0\1\0\1')
        return 'answer' if s.recv(999)[-4:] == bytes([192, 0, 2, 7]) else 'nonsense'
    except OSError: return '-'
def check(what, wanted, f, *a):
    try: got = f(*a)
    except Exception as e: got = repr(e)
    print(f"{'ok   ' if got == wanted else 'WRONG'} {what}: {got}" + ('' if got == wanted else f', not {wanted}'), flush=True)
    if got != wanted: wrong.append(what)
def at_once(address):
    """Refused, and before anybody would wait for it"""
    for kind in socket.SOCK_STREAM, socket.SOCK_DGRAM:
        s = socket.socket(socket.AF_INET6 if ':' in address else socket.AF_INET, kind); s.settimeout(1.5); begun = time.monotonic()
        try:
            s.connect((address, 8000))
            if kind == socket.SOCK_DGRAM: s.send(b'?'); s.recv(9)
            return 'reached'
        except TimeoutError: return 'silence'
        except OSError: pass
        if time.monotonic() - begun > 0.3: return 'late'
    return 'refused'
jobs = []
if sys.argv[1] == 'at-once':
    jobs = [(f'{a} at once', 'refused', at_once, a) for a in sys.argv[2:]]
    del sys.argv[1:]
for w in sys.argv[1:]:
    address, wanted = w.split('=')
    if address == 'dns': jobs.append((f'DNS from {wanted}', 'answer', dns, wanted))
    else: jobs += [(f'{address} {n}', wanted, ask, k, address) for n, k in (('TCP', socket.SOCK_STREAM), ('UDP', socket.SOCK_DGRAM))]
threads = [threading.Thread(target=check, args=j) for j in jobs]
for t in threads: t.start()
for t in threads: t.join()
sys.exit(bool(wrong))
P
far() { # NAME LINK OURS THEIRS OURS6 THEIRS6: another computer
  ip netns add "$1"
  ip link add "$2" type veth peer name eth0 netns "$1"
  ip addr add "$3/24" dev "$2"; ip -6 addr add "$5/64" dev "$2" nodad; ip link set "$2" up
  ip -n "$1" addr add "$4/24" dev eth0; ip -n "$1" -6 addr add "$6/64" dev eth0 nodad
  ip -n "$1" link set lo up; ip -n "$1" link set eth0 up
  # (the same internet address behind both, so that its answer tells the way taken)
  ip -n "$1" addr add 198.51.100.1/32 dev lo; ip -n "$1" -6 addr add 2001:db8:9::1/128 dev lo nodad
  ip netns exec "$1" python3 "$work/serve.py" "$1" &
}
ip link set lo up
echo 0 > /proc/sys/net/ipv6/conf/default/accept_dad
far router lan0 10.1.0.2 10.1.0.1 fd00:1::2 fd00:1::1
far vpn vpn0 10.2.0.2 10.2.0.1 fd00:2::2 fd00:2::1
ip route add default via 10.1.0.1; ip -6 route add default via fd00:1::1
ip link add br0 type bridge; ip addr add 172.30.0.1/24 dev br0; ip addr add 172.30.0.5/24 dev br0
ip -6 addr add fd00:3::1/64 dev br0 nodad; ip link set br0 up
echo 'nameserver 127.0.0.53' > "$work/resolv.conf"
resolv=$(readlink -m /etc/resolv.conf) # (often a link into /run)
[ -e "$resolv" ] || { mkdir -p "$(dirname "$resolv")"; touch "$resolv"; }
mount --bind "$work/resolv.conf" "$resolv"
python3 "$work/serve.py" host 127.0.0.53 172.30.0.1 10.1.0.2 fd00:3::1 &
sleep 0.7
through_vpn() {
  ip route add default via 10.2.0.1 table 51; ip rule add priority 100 table 51
  ip -6 route add default via fd00:2::1 table 51; ip -6 rule add priority 100 table 51
}
# as src/container.rs starts it, but for a command of its own
android() { "$pasta" --quiet -I eth0 --config-net -t none -u none -T none -U none --no-map-gw --dns-forward 10.0.2.3 --dhcp-dns "$@"; }
own="172.30.0.1=- 172.30.0.5=- 10.2.0.2=- fd00:3::1=- fd00:2::2=- 0.0.0.0=-"
status=0
echo "Without the VPN:"
android -- python3 "$work/ask.py" $own 198.51.100.1=router 2001:db8:9::1=router 10.1.0.1=router 10.2.0.1=vpn dns=dhcp dns=10.0.2.3 || status=1
echo "The VPN and a new address come while Android runs:"
android -- sh -c "touch $work/up; sleep 1; python3 $work/ask.py $own 172.31.0.1=- 198.51.100.1=vpn 2001:db8:9::1=vpn dns=dhcp dns=10.0.2.3" & job=$!
until [ -e "$work/up" ]; do sleep 0.05; done
through_vpn; ip addr add 172.31.0.1/24 dev br0
wait $job || status=1
for a in 172.30.0.1 10.1.0.2; do
  echo "The DNS server is at the computer's own $a:"
  echo "nameserver $a" > "$work/resolv.conf"
  android -- python3 "$work/ask.py" $own 198.51.100.1=vpn dns=dhcp dns=10.0.2.3 || status=1
done
echo "And at an IPv6 one:"
echo 'nameserver fd00:3::1' > "$work/resolv.conf"
android -- python3 "$work/ask.py" $own 198.51.100.1=vpn dns=fd00:3::1 || status=1
echo "The computer changes to another DNS server while Android runs:"
mkdir "$work/etc"; cp /etc/passwd /etc/group "$work/etc"; echo 'nameserver 10.1.0.9' > "$work/etc/resolv.conf"
mount --bind "$work/etc" /etc
android -- sh -c "touch $work/runs; until [ -e $work/changed ]; do sleep 0.05; done; sleep 0.5; python3 $work/ask.py dns=10.0.2.3" & job=$!
until [ -e "$work/runs" ]; do sleep 0.05; done
echo 'nameserver 172.30.0.1' > "$work/etc/new"; mv "$work/etc/new" /etc/resolv.conf; touch "$work/changed"
wait $job || status=1
echo "A proxy on the computer takes all connections:"
ip route add local default dev lo src 10.1.0.2 table 52; ip rule add priority 90 table 52
android -- python3 "$work/ask.py" $own 198.51.100.1=host || status=1
echo "Only the local network, with an address of the internet that the computer is in:"
ip rule del priority 90; ip rule del priority 100; ip -6 rule del priority 100
far near near0 203.0.113.2 203.0.113.1 2001:db8:7::2 2001:db8:7::1
echo 'nameserver 172.30.0.1' > "$work/etc/new"; mv "$work/etc/new" /etc/resolv.conf; sleep 0.7
android --local-only -- python3 "$work/ask.py" $own 198.51.100.1=- 2001:db8:9::1=- 10.1.0.1=router 10.2.0.1=vpn 203.0.113.1=near 2001:db8:7::1=near fd00:2::1=vpn dns=dhcp dns=10.0.2.3 || status=1
android --local-only -- python3 "$work/ask.py" at-once 198.51.100.1 2001:db8:9::1 || status=1
ip rule add priority 100 table 51; ip -6 rule add priority 100 table 51
android --local-only -- python3 "$work/ask.py" $own 198.51.100.1=- 2001:db8:9::1=- 10.2.0.1=vpn || status=1
[ $status = 0 ] && echo "All as it should be"
exit $status
