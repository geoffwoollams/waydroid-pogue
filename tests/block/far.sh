# For tests/block.sh, as Android's root: something at 198.51.100.7 that is reached by eth0, as if through the computer, and sends
# without end, 200 kB a second, to whoever asks it for something.
cd /data/local/tmp
cat > serve <<'S'
read what
printf 'HTTP/1.1 200 OK\r\nContent-Length: 1000000000\r\nETag: "x"\r\n\r\n'
while head -c 20000 /dev/zero; do sleep 0.1; done
S
echo 'exec nc -s 198.51.100.7 -p 30007 -L sh /data/local/tmp/serve' > listen
unshare -n sleep 100000 < /dev/null > /dev/null 2>&1 & far=$!; sleep 0.5
there() { nsenter -t $far -n "$@"; }
ip link add cable type veth peer name far netns $far address 02:00:00:00:00:07
ip link set cable up
there ip addr add 198.51.100.7/32 dev far
there ip link set far up
there ip route add default dev far
own=$(ip -4 -o addr show eth0 | grep -oE 'inet [0-9.]+' | cut -c6-)
for a in $own 10.0.2.4; do there ip neigh add $a lladdr "$(cat /sys/class/net/cable/address)" dev far; done
ip route replace 198.51.100.7 dev eth0 table eth0
ip neigh replace 198.51.100.7 lladdr 02:00:00:00:00:07 dev eth0 nud permanent
tc qdisc add dev eth0 clsact 2> /dev/null; tc qdisc add dev cable clsact
tc filter add dev eth0 egress protocol ip pref 1 u32 match ip dst 198.51.100.7/32 action mirred egress redirect dev cable
tc filter add dev cable ingress protocol ip pref 1 u32 match u32 0 0 action mirred ingress redirect dev eth0
there sh /data/local/tmp/listen < /dev/null > /dev/null 2>&1 &
