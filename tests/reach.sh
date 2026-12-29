#!/bin/bash
# What --internet-only lets through (patches/passt), with a made-up computer, home, VPNs and internet in network namespaces of their own.
# usage: tests/reach.sh <pasta>
set -uo pipefail
if [ -z "${INSIDE:-}" ]; then
  INSIDE=1 exec unshare -Urnm --kill-child -pf --mount-proc "$0" "$(realpath -s "$1")"
fi
pasta=$1
work=$(mktemp -d); trap 'rm -r "$work"' EXIT
bad=0
is() { if [ "$2" = "$3" ]; then echo "PASS $1: $2"; else echo "FAIL $1: \"$2\" instead of \"$3\""; bad=1; fi; }

# Everything outside: answers on every address. Three cables lead there: the home's, and two VPNs'.
unshare -n sleep 1000 & out=$!
until [ "$(readlink /proc/$out/ns/net)" != "$(readlink /proc/self/ns/net)" ] && [ "$(cat /proc/$out/comm)" = sleep ]; do sleep 0.05; done
outside() { nsenter -t $out -n "$@"; }
ip link set lo up; outside ip link set lo up
for l in home vpn mesh; do ip link add $l type veth peer name $l-end netns $out; ip link set $l up; outside ip link set $l-end up; done
for v in 4 6; do outside ip -$v route add local default dev lo table main; done
for f in ipv4/conf/all/rp_filter ipv4/conf/default/rp_filter; do echo 0 > /proc/sys/net/$f; outside sh -c "echo 0 > /proc/sys/net/$f"; done
ip addr add 192.168.50.2/24 dev home; ip -6 addr add 2001:db8:50:1::2/64 dev home nodad
outside ip addr add 192.168.50.1/24 dev home-end; outside ip -6 addr add 2001:db8:50:1::1/64 dev home-end nodad
ip addr add 100.90.0.2/32 dev mesh; ip addr add 10.66.0.2/32 dev vpn; ip -6 addr add fd66::2/128 dev vpn nodad
outside ip route add 100.90.0.2 dev mesh-end; outside ip route add 10.66.0.2 dev vpn-end; outside ip -6 route add fd66::2 dev vpn-end
outside ip route add 192.168.50.0/24 dev home-end 2>/dev/null
for e in vpn mesh; do echo 1 > /proc/sys/net/ipv4/conf/$e/proxy_arp; outside sh -c "echo 1 > /proc/sys/net/ipv4/conf/$e-end/proxy_arp; echo 1 > /proc/sys/net/ipv6/conf/$e-end/proxy_ndp"; done
ip route add default via 192.168.50.1; ip -6 route add default via 2001:db8:50:1::1
echo 'nameserver 192.168.50.1' > "$work/resolv.conf"; mount --bind "$work/resolv.conf" /etc/resolv.conf

cat > "$work/answer.py" <<'P'
import selectors, socket
s = selectors.DefaultSelector()
for kind in (socket.SOCK_STREAM, socket.SOCK_DGRAM):
    for port in (53, 7000):
        for family, any_ in ((socket.AF_INET, "0.0.0.0"), (socket.AF_INET6, "::")):
            k = socket.socket(family, kind); k.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            if family == socket.AF_INET6: k.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
            else: k.setsockopt(socket.IPPROTO_IP, 8, 1)
            if family == socket.AF_INET6: k.setsockopt(socket.IPPROTO_IPV6, 49, 1); k.setsockopt(socket.IPPROTO_IPV6, 78, 1)
            k.bind((any_, port))
            if kind == socket.SOCK_STREAM: k.listen(64)
            s.register(k, selectors.EVENT_READ)
kept = []
print("up", flush=True)
while True:
    for key, _ in s.select():
        k = key.fileobj
        if k.type == socket.SOCK_STREAM:
            if k in kept: 
                d = k.recv(100)
                if d: k.sendall(d)
                else: s.unregister(k)
            else:
                c, _ = k.accept(); c.sendall(b"hello"); kept.append(c); s.register(c, selectors.EVENT_READ)
        else:
            d, info, _, a = k.recvmsg(100, 100)
            # (from the address it was sent to)
            k.sendmsg([d], [(l, t, (v[:4] + v[4:8] * 2 if l == 0 else v)) for l, t, v in info], 0, a)
P
cat > "$work/ask.py" <<'P'
# asks each address of the arguments, udp and tcp; from the address kept to the internet, if the first is 1
import errno, socket, sys, time
kept, port = int(sys.argv[1]), int(sys.argv[2])
def ask(to, kind):
    six = ":" in to
    k = socket.socket(socket.AF_INET6 if six else socket.AF_INET, kind); k.settimeout(2)
    if kept: k.bind(("fd77::4" if six else "10.0.2.4", 0))
    t = time.time()
    try:
        k.connect((to, port))
        if kind == socket.SOCK_DGRAM: k.send(b"hello")
        return "yes" if k.recv(10) == b"hello" else "odd"
    except socket.timeout: return "silence"
    except OSError as e: return "no" if time.time() - t < 1 else "late"
print(" ".join(ask(a, k) for a in sys.argv[3:] for k in (socket.SOCK_DGRAM, socket.SOCK_STREAM)))
P
outside python3 "$work/answer.py" > "$work/up" 2> "$work/answers" & until [ -s "$work/up" ]; do sleep 0.05; done
# something on the computer itself, on all of its addresses
python3 "$work/answer.py" > "$work/up2" 2>&1 & until [ -s "$work/up2" ]; do sleep 0.05; done

guest() { # its options
  unshare -n sleep 1000 & in=$!
  until [ "$(cat /proc/$in/comm)" = sleep ]; do sleep 0.05; done
  "$pasta" --quiet --config-net -I eth0 -t none -u none -T none -U none "$@" --no-map-gw --dns-forward 10.0.2.3 --dhcp-dns -P "$work/pid" --netns-only --netns /proc/$in/ns/net 2> "$work/said" || cat "$work/said"
  nsenter -t $in -n sh -c 'ip link set lo up; ip addr add 10.0.2.4 dev lo; ip -6 addr add fd77::4 dev lo nodad'; sleep 0.3
}
ask() { nsenter -t $in -n python3 "$work/ask.py" "$@"; }
n() { local i r=; for i in $(seq $(($2 * 2))); do r+="$1 "; done; echo "${r% }"; }

all() { # name, whether from that address
  local t=$2
  is "$1: the internet" "$(ask $t 7000 198.51.100.7 2600:1::7)" "$(n yes 2)"
  is "$1: private addresses" "$(ask $t 7000 10.1.2.3 172.16.1.1 192.168.1.9 169.254.1.1 100.64.1.1 fd00::1)" "$(n no 6)"
  is "$1: the home's network" "$(ask $t 7000 192.168.50.1 192.168.50.9 2001:db8:50:1::1 2001:db8:50:2::1)" "$(n no 4)"
  is "$1: this computer" "$(ask $t 7000 192.168.50.2 10.66.0.2 100.90.0.2 2001:db8:50:1::2)" "$(n no 4)"
  is "$1: IPv4 in IPv6" "$(ask $t 7000 64:ff9b::c0a8:3201 2002:c0a8:3201::1)" "$(n no 2)"
  is "$1: name lookups" "$(ask $t 53 10.0.2.3) $(ask $t 53 192.168.50.9)" "yes yes no no"
  # a VPN that links computers, on addresses that look public
  ip route add 25.0.0.0/8 dev mesh; ip -6 route add 2620:9b::/96 dev mesh; sleep 1.2
  is "$1: computers of a VPN" "$(ask $t 7000 25.1.2.3 2620:9b::1 198.51.100.7)" "$(n no 2) $(n yes 1)"
  ip route del 25.0.0.0/8 dev mesh; ip -6 route del 2620:9b::/96 dev mesh; sleep 1.2
  is "$1: those addresses without it" "$(ask $t 7000 25.1.2.3)" "$(n yes 1)"
  # one for privacy, in two halves, and in a table of its own
  ip route add 0.0.0.0/1 dev vpn; ip route add 128.0.0.0/1 dev vpn; sleep 1.2
  is "$1: by a VPN in two halves" "$(ask $t 7000 198.51.100.7 25.1.2.3 192.168.50.1)" "$(n yes 2) $(n no 1)"
  ip route del 0.0.0.0/1 dev vpn; ip route del 128.0.0.0/1 dev vpn
  ip route add default dev vpn table 51820; ip rule add pref 100 table main suppress_prefixlength 0; ip rule add pref 101 table 51820; sleep 1.2
  is "$1: by a VPN in a table of its own" "$(ask $t 7000 198.51.100.7 192.168.50.1)" "$(n yes 1) $(n no 1)"
  ip route add 203.0.113.0/24 dev vpn table 51820; sleep 1.2
  is "$1: a special route in there" "$(ask $t 7000 203.0.113.1)" "$(n no 1)"
  ip rule del pref 100; ip rule del pref 101; ip route flush table 51820; sleep 1.2
}
guest --internet-only; all "only the internet" 0
# a connection that is there when a VPN comes
nsenter -t $in -n python3 - > "$work/kept" <<'P' &
import socket, time
k = socket.create_connection(("25.1.2.3", 7000), 3); k.recv(5); print("there", flush=True); k.settimeout(5)
try:
    for i in range(50): k.sendall(b"x"); k.recv(5); time.sleep(0.1)
    print("stays")
except ConnectionError: print("ended")
P
asked=$!; sleep 1; ip route add 25.0.0.0/8 dev mesh; wait $asked
is "a connection when its address becomes a VPN's" "$(tr '\n' ' ' < "$work/kept")" "there ended "
ip route del 25.0.0.0/8 dev mesh
kill "$(cat "$work/pid")" $in

guest --internet-only-from 10.0.2.4 --internet-only-from fd77::4; all "from the address" 1
is "from others, the home's is there" "$(ask 0 7000 192.168.50.1 198.51.100.7)" "$(n yes 2)"
kill "$(cat "$work/pid")" $in
guest --local-only --internet-only-from 10.0.2.4 --internet-only-from fd77::4
is "from the address, with the local network only" "$(ask 1 7000 192.168.50.1 198.51.100.7)" "$(n no 2)"
is "from others, with it" "$(ask 0 7000 192.168.50.1 198.51.100.7)" "$(n yes 1) $(n no 1)"
kill "$(cat "$work/pid")" $in $out
[ $bad = 0 ] && echo "All as it should be"
exit $bad
