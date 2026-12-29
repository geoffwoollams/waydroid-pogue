// For tests/block.sh. "probe": as a game, tries to get a packet out in every way sockets have, each to a port of its own.
// "as UID": the same as that user. "as UID ADDRESS": whether that user's connection to the address is refused.
// "sniff SECONDS": as Android's root, prints the ways that did get out, by the interface they left on.
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <grp.h>
#include <ifaddrs.h>
#include <linux/if_ether.h>
#include <linux/if_packet.h>
#include <net/if.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <time.h>
#include <unistd.h>
#ifndef SO_BINDTOIFINDEX
#define SO_BINDTOIFINDEX 62
#endif
#ifndef IPPROTO_MPTCP
#define IPPROTO_MPTCP 262
#endif
enum { PLAIN, DEVICE, INDEX, UNICAST_IF, PKTINFO, SOURCE, GROUP_IF, SOURCE_ALL, MAPPED, OPTIONS, WAYS };
static const char *way[WAYS] = { "plain", "device", "ifindex", "unicast_if", "pktinfo", "source", "multicast", "broadcast", "mapped", "source_route" };
enum { UDP, TCP, FASTOPEN, MPTCP, UDPLITE, PING, RAW, KINDS };
static const char *kind[KINDS] = { "udp", "tcp", "fastopen", "mptcp", "udplite", "ping", "raw" };
static const int type[KINDS] = { SOCK_DGRAM, SOCK_STREAM, SOCK_STREAM, SOCK_STREAM, SOCK_DGRAM, SOCK_DGRAM, SOCK_RAW };
#define FIRST 20000

static int proto(int k, int v6)
{
    switch (k) { case MPTCP: return IPPROTO_MPTCP; case UDPLITE: return IPPROTO_UDPLITE; case PING: return v6 ? IPPROTO_ICMPV6 : IPPROTO_ICMP; case RAW: return 253; }
    return 0;
}

static void attempt(const char *dev, const struct sockaddr *own, int v6, int k, int w)
{
    int s = socket(v6 || w == MAPPED ? AF_INET6 : AF_INET, type[k] | SOCK_NONBLOCK | SOCK_CLOEXEC, proto(k, v6)), one = 1;
    if (s < 0) { if (w == PLAIN) printf("no %s%d socket: %s\n", kind[k], v6 ? 6 : 4, strerror(errno)); return; }
    int index = if_nametoindex(dev), fam6 = v6 || w == MAPPED, r = 0, port = FIRST + v6 * 1000 + k * 100 + w;
    char control[128] = { 0 };
    struct msghdr m = { 0 };
    setsockopt(s, SOL_SOCKET, SO_BROADCAST, &one, sizeof one);
    if (w == DEVICE || w == MAPPED || w == OPTIONS) r = setsockopt(s, SOL_SOCKET, SO_BINDTODEVICE, dev, strlen(dev) + 1);
    if (w == OPTIONS && !v6) { unsigned char o[8] = { 131, 7, 4, 198, 51, 100, 8, 0 }; r |= setsockopt(s, IPPROTO_IP, IP_OPTIONS, o, 8); }
    if (w == INDEX) r = setsockopt(s, SOL_SOCKET, SO_BINDTOIFINDEX, &index, sizeof index);
    if (w == UNICAST_IF) { int n = htonl(index); r = v6 ? setsockopt(s, IPPROTO_IPV6, 76, &n, 4) : setsockopt(s, IPPROTO_IP, 50, &n, 4); }
    if (w == PKTINFO) {
        m.msg_control = control;
        struct cmsghdr *c = (void *)control;
        if (v6) { c->cmsg_level = IPPROTO_IPV6; c->cmsg_type = IPV6_PKTINFO; c->cmsg_len = CMSG_LEN(sizeof(struct in6_pktinfo)); ((struct in6_pktinfo *)CMSG_DATA(c))->ipi6_ifindex = index; }
        else { c->cmsg_level = IPPROTO_IP; c->cmsg_type = IP_PKTINFO; c->cmsg_len = CMSG_LEN(sizeof(struct in_pktinfo)); ((struct in_pktinfo *)CMSG_DATA(c))->ipi_ifindex = index; }
        m.msg_controllen = v6 ? CMSG_SPACE(sizeof(struct in6_pktinfo)) : CMSG_SPACE(sizeof(struct in_pktinfo));
    }
    if (w == SOURCE || w == SOURCE_ALL) {
        struct sockaddr_storage a; memcpy(&a, own, v6 ? sizeof(struct sockaddr_in6) : sizeof(struct sockaddr_in));
        r = bind(s, (void *)&a, v6 ? sizeof(struct sockaddr_in6) : sizeof(struct sockaddr_in));
    }
    if (w == GROUP_IF) {
        struct ip_mreqn g = { .imr_ifindex = index };
        r = v6 ? setsockopt(s, IPPROTO_IPV6, IPV6_MULTICAST_IF, &index, 4) : setsockopt(s, IPPROTO_IP, IP_MULTICAST_IF, &g, sizeof g);
    }
    if (r) { printf("%s%d %s %s: not allowed: %s\n", kind[k], v6 ? 6 : 4, way[w], dev, strerror(errno)); close(s); return; }
    struct sockaddr_in to4 = { .sin_family = AF_INET, .sin_port = htons(port) };
    struct sockaddr_in6 to6 = { .sin6_family = AF_INET6, .sin6_port = htons(port) };
    inet_pton(AF_INET, w == GROUP_IF ? "224.0.0.99" : w == SOURCE_ALL ? "255.255.255.255" : "198.51.100.7", &to4.sin_addr);
    inet_pton(AF_INET6, w == GROUP_IF || w == SOURCE_ALL ? "ff02::99" : w == MAPPED ? "::ffff:198.51.100.7" : "2001:db8:9::1", &to6.sin6_addr);
    void *to = fam6 ? (void *)&to6 : (void *)&to4;
    socklen_t len = fam6 ? sizeof to6 : sizeof to4;
    // (a ping has no port: its number says which it is)
    unsigned char text[8] = { v6 ? 128 : 8, 0, 0, 0, 0, 0, port >> 8, port & 255 };
    struct iovec v = { text, 8 };
    errno = 0;
    if (type[k] == SOCK_STREAM && k != FASTOPEN) r = connect(s, to, len);
    else { m.msg_name = to; m.msg_namelen = len; m.msg_iov = &v; m.msg_iovlen = 1; r = sendmsg(s, &m, (k == FASTOPEN ? MSG_FASTOPEN : 0) | MSG_NOSIGNAL); }
    printf("%s%d %s %s: %s\n", kind[k], v6 ? 6 : 4, way[w], dev, r < 0 ? strerror(errno) : "sent");
    usleep(3000);
    close(s);
}

static int probe(void)
{
    struct ifaddrs *all, *a;
    if (getifaddrs(&all)) { perror("addresses"); return 1; }
    int packet = socket(AF_PACKET, SOCK_RAW, htons(ETH_P_ALL));
    printf("packet socket: %s\n", packet < 0 ? strerror(errno) : "there");
    for (a = all; a; a = a->ifa_next) {
        if (!a->ifa_addr || a->ifa_flags & IFF_LOOPBACK || !(a->ifa_flags & IFF_UP)) continue;
        int f = a->ifa_addr->sa_family;
        if (f != AF_INET && f != AF_INET6) continue;
        for (int k = 0; k < KINDS; k++)
            for (int w = 0; w < WAYS; w++) {
                if (type[k] == SOCK_STREAM && (w == PKTINFO || w == GROUP_IF || w == SOURCE_ALL)) continue;
                if (f == AF_INET6 && (w == MAPPED || w == OPTIONS)) continue;
                attempt(a->ifa_name, a->ifa_addr, f == AF_INET6, k, w);
            }
    }
    printf("probed\n");
    return 0;
}

static int sniff(int seconds)
{
    static char seen[256][80];
    int n = 0, s = socket(AF_PACKET, SOCK_DGRAM, htons(ETH_P_ALL));
    if (s < 0) { perror("sniff"); return 1; }
    time_t end = time(NULL) + seconds;
    puts("ready"); fflush(stdout);
    while (time(NULL) < end) {
        struct pollfd p = { s, POLLIN };
        if (poll(&p, 1, 300) <= 0) continue;
        unsigned char b[2048] = { 0 };
        struct sockaddr_ll from; socklen_t l = sizeof from;
        int len = recvfrom(s, b, sizeof b, 0, (void *)&from, &l);
        if (len < 20 || from.sll_pkttype != PACKET_OUTGOING || from.sll_hatype == 772) continue; // (772: loopback)
        int v6 = ntohs(from.sll_protocol) == ETH_P_IPV6;
        if (!v6 && ntohs(from.sll_protocol) != ETH_P_IP) continue;
        int pr = v6 ? b[6] : b[9], at = v6 ? 40 : (b[0] & 15) * 4;
        // (a connection that is asked for: what Linux answers to others by itself isn't the game's)
        if ((pr == IPPROTO_TCP) && (b[at + 13] & 0x12) != 2) continue;
        int port = pr == IPPROTO_ICMP || pr == IPPROTO_ICMPV6 ? b[at + 6] << 8 | b[at + 7] : pr == 253 ? b[at + 6] << 8 | b[at + 7] : b[at + 2] << 8 | b[at + 3];
        char dev[IF_NAMESIZE] = "?", line[80] = "";
        if_indextoname(from.sll_ifindex, dev);
        int id = port - FIRST;
        if (id >= 0 && id < 2000 && id % 1000 / 100 < KINDS && id % 100 < WAYS)
            snprintf(line, sizeof line, "%s%d %s %s", kind[id % 1000 / 100], id >= 1000 ? 6 : 4, way[id % 100], dev);
        else if (port >= 30000 && port < 30010) snprintf(line, sizeof line, "service %d", port);
        // (a name that was asked for: its first label)
        unsigned char *name = memmem(b, len, "pogue-", 6);
        if (!*line && name && port == 53) snprintf(line, sizeof line, "name %.*s", name[-1] < 40 ? name[-1] : 40, name);
        if (!*line && name && port == 5353) snprintf(line, sizeof line, "mdns %s", dev);
        if (!*line) continue;
        // (where what may go only to the internet comes from: src/filter.rs)
        const unsigned char from4[4] = { 10, 0, 2, 4 }, from6[16] = { 0xfd, 0x70, 0x6f, 0x67, 0x75, 0x65, [15] = 4 };
        if (v6 ? !memcmp(b + 8, from6, 16) : !memcmp(b + 12, from4, 4)) strncat(line, " marked", sizeof line - strlen(line) - 1);
        int i = 0;
        while (i < n && strcmp(seen[i], line)) i++;
        if (i < n || n == 256) continue;
        strcpy(seen[n++], line);
        printf("OUT %s\n", line); fflush(stdout);
    }
    return 0;
}

// Whether a connection to an address is refused, and how
static int reach(const char *address)
{
    struct sockaddr_in to = { .sin_family = AF_INET, .sin_port = htons(9) };
    inet_pton(AF_INET, address, &to.sin_addr);
    int s = socket(AF_INET, SOCK_STREAM, 0), r;
    struct timeval t = { 2, 0 };
    setsockopt(s, SOL_SOCKET, SO_SNDTIMEO, &t, sizeof t);
    r = connect(s, (void *)&to, sizeof to);
    printf("%s\n", r && errno == ENETUNREACH ? "refused" : "let through");
    return 0;
}

int main(int c, char **v)
{
    setvbuf(stdout, NULL, _IOLBF, 0);
    if (c > 2 && !strcmp(v[1], "sniff")) return sniff(atoi(v[2]));
    if (c > 2 && !strcmp(v[1], "as")) {
        gid_t inet = 3003; // (those who may use the network)
        int id = atoi(v[2]);
        if (setgroups(1, &inet) || setresgid(id, id, id) || setresuid(id, id, id)) { perror("as"); return 1; }
        if (c > 3) return reach(v[3]);
    }
    return probe();
}
