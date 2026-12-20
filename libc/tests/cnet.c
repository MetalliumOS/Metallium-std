/* A C program on the network: BSD sockets over the network service, against the test host's peer (the network tests run it with the peer from
   Metallium-networking's tools/netpeer.py: 7001 UDP echo, 7002 TCP echo, 7012 asks the host to connect to this program's listener on 7777). */
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <netdb.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/select.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

#define CHECK(n, c) do { if (!(c)) { fprintf(stderr, "cnet: check %d failed: %s (errno %d)\n", n, #c, errno); return n; } } while (0)

static struct sockaddr_in host(int port) {
    struct sockaddr_in a = { .sin_family = AF_INET, .sin_port = htons(port) };
    inet_pton(AF_INET, "10.0.2.2", &a.sin_addr);
    return a;
}

static int tcp_to(int port) {
    int s = socket(AF_INET, SOCK_STREAM, 0);
    struct sockaddr_in a = host(port);
    if (s < 0 || connect(s, (struct sockaddr *)&a, sizeof a) != 0) return -1;
    return s;
}

static long ms_since(struct timespec *t0) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return (t.tv_sec - t0->tv_sec) * 1000 + (t.tv_nsec - t0->tv_nsec) / 1000000; }

static int names(void) {
    struct addrinfo hints = { .ai_family = AF_INET, .ai_socktype = SOCK_STREAM }, *res = NULL;
    CHECK(1, getaddrinfo("10.0.2.2", "7002", &hints, &res) == 0 && res && res->ai_next == NULL);
    struct sockaddr_in *a = (struct sockaddr_in *)res->ai_addr;
    CHECK(2, ntohs(a->sin_port) == 7002 && a->sin_addr.s_addr == inet_addr("10.0.2.2") && res->ai_socktype == SOCK_STREAM);
    freeaddrinfo(res);
    CHECK(3, getaddrinfo("localhost", "http", &hints, &res) == 0 && ntohs(((struct sockaddr_in *)res->ai_addr)->sin_port) == 80 && ((struct sockaddr_in *)res->ai_addr)->sin_addr.s_addr == htonl(INADDR_LOOPBACK));
    freeaddrinfo(res);
    CHECK(4, getaddrinfo("no-such-host.invalid", NULL, &hints, &res) != 0);
    char b[INET_ADDRSTRLEN]; struct in_addr ia; CHECK(5, inet_pton(AF_INET, "192.168.1.77", &ia) == 1 && inet_ntop(AF_INET, &ia, b, sizeof b) && !strcmp(b, "192.168.1.77") && inet_pton(AF_INET, "300.1.1.1", &ia) == 0);
    return 0;
}

static int s_bulk;
static void *bulk_writer(void *arg) {
    (void)arg;
    unsigned char buf[1000];
    for (int i = 0; i < 100; i++) { for (int j = 0; j < 1000; j++) buf[j] = (unsigned char)(i * 7 + j); size_t off = 0; while (off < sizeof buf) { ssize_t k = send(s_bulk, buf + off, sizeof buf - off, 0); if (k <= 0) return (void *)1; off += k; } }
    return NULL;
}

static int tcp(void) {
    int s = tcp_to(7002); CHECK(10, s >= 3);
    struct sockaddr_in me, peer; socklen_t l = sizeof me;
    CHECK(11, getsockname(s, (struct sockaddr *)&me, &l) == 0 && ntohs(me.sin_port) >= 49152 && getpeername(s, (struct sockaddr *)&peer, &l) == 0 && ntohs(peer.sin_port) == 7002);
    int one = 1; CHECK(12, setsockopt(s, IPPROTO_TCP, TCP_NODELAY, &one, sizeof one) == 0);
    char b[64]; CHECK(13, send(s, "hello over sockets", 18, 0) == 18);
    size_t got = 0; while (got < 18) { ssize_t k = recv(s, b + got, sizeof b - got, 0); CHECK(14, k > 0); got += k; }
    CHECK(15, !memcmp(b, "hello over sockets", 18));
    // a read that waits too long, with a timeout set
    struct timeval tv = { 0, 300000 }; CHECK(16, setsockopt(s, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv) == 0);
    struct timespec t0; clock_gettime(CLOCK_MONOTONIC, &t0);
    CHECK(17, recv(s, b, sizeof b, 0) == -1 && (errno == EAGAIN || errno == ETIMEDOUT) && ms_since(&t0) >= 250);
    memset(&tv, 0, sizeof tv); setsockopt(s, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
    // nonblocking
    int fl = fcntl(s, F_GETFL, 0); CHECK(18, fcntl(s, F_SETFL, fl | O_NONBLOCK) == 0);
    CHECK(19, recv(s, b, sizeof b, 0) == -1 && errno == EAGAIN);
    CHECK(20, recv(s, b, sizeof b, MSG_DONTWAIT) == -1 && errno == EAGAIN);
    fcntl(s, F_SETFL, fl);
    // poll and select
    struct pollfd p = { s, POLLIN, 0 };
    clock_gettime(CLOCK_MONOTONIC, &t0);
    CHECK(21, poll(&p, 1, 120) == 0 && ms_since(&t0) >= 100);
    send(s, "x", 1, 0);
    p.revents = 0; CHECK(22, poll(&p, 1, 3000) == 1 && (p.revents & POLLIN));
    fd_set rs; FD_ZERO(&rs); FD_SET(s, &rs); struct timeval st = { 3, 0 };
    CHECK(23, select(s + 1, &rs, NULL, NULL, &st) == 1 && FD_ISSET(s, &rs));
    CHECK(24, recv(s, b, 1, MSG_PEEK) == 1 && recv(s, b, 1, 0) == 1 && b[0] == 'x');
    // 100 KB each way, written from a thread while this one reads it back
    s_bulk = s; pthread_t t; CHECK(25, pthread_create(&t, NULL, bulk_writer, NULL) == 0);
    unsigned char buf[1000]; size_t total = 0, bad = 0;
    while (total < 100000) { ssize_t k = read(s, buf, sizeof buf); CHECK(26, k > 0); for (ssize_t j = 0; j < k; j++) { size_t o = total + j; if (buf[j] != (unsigned char)((o / 1000) * 7 + o % 1000)) bad++; } total += k; }
    void *r; pthread_join(t, &r);
    CHECK(27, r == NULL && bad == 0 && total == 100000);
    CHECK(28, close(s) == 0 && send(s, "x", 1, 0) == -1 && errno == EBADF);
    // a connection that is refused
    int c = socket(AF_INET, SOCK_STREAM, 0); struct sockaddr_in a = host(1);
    CHECK(29, connect(c, (struct sockaddr *)&a, sizeof a) == -1 && errno == ECONNREFUSED); close(c);
    return 0;
}

static int udp(void) {
    int u = socket(AF_INET, SOCK_DGRAM, 0); CHECK(40, u >= 3);
    struct sockaddr_in a = host(7001), from; socklen_t fl = sizeof from;
    char out[1400], in[1500]; for (int i = 0; i < 1400; i++) out[i] = (char)(i * 3);
    CHECK(41, sendto(u, out, 1400, 0, (struct sockaddr *)&a, sizeof a) == 1400);
    struct timeval tv = { 3, 0 }; setsockopt(u, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
    ssize_t n = recvfrom(u, in, sizeof in, 0, (struct sockaddr *)&from, &fl);
    CHECK(42, n == 1400 && !memcmp(in, out, 1400) && ntohs(from.sin_port) == 7001 && from.sin_addr.s_addr == a.sin_addr.s_addr);
    CHECK(43, connect(u, (struct sockaddr *)&a, sizeof a) == 0 && send(u, "connected", 9, 0) == 9 && recv(u, in, sizeof in, 0) == 9);
    struct sockaddr_in me; socklen_t l = sizeof me; CHECK(44, getsockname(u, (struct sockaddr *)&me, &l) == 0 && me.sin_port != 0);
    close(u);
    int b = socket(AF_INET, SOCK_DGRAM, 0); struct sockaddr_in any = { .sin_family = AF_INET, .sin_port = htons(7400) };
    CHECK(45, bind(b, (struct sockaddr *)&any, sizeof any) == 0);
    int b2 = socket(AF_INET, SOCK_DGRAM, 0); CHECK(46, bind(b2, (struct sockaddr *)&any, sizeof any) == -1 && errno == 112);
    close(b); close(b2);
    return 0;
}

static void *serve(void *arg) {
    int l = (int)(long)arg;
    for (;;) {
        struct sockaddr_in peer; socklen_t pl = sizeof peer;
        int c = accept(l, (struct sockaddr *)&peer, &pl);
        if (c < 0) return (void *)1;
        char line[64]; size_t n = 0; ssize_t k;
        while (n < sizeof line - 1 && (k = recv(c, line + n, 1, 0)) == 1) { n++; if (line[n - 1] == '\n') break; }
        line[n] = 0;
        if (!strcmp(line, "ping-from-host\n")) { for (char *p = line; *p; p++) if (*p >= 'a' && *p <= 'z') *p -= 32; send(c, line, n, 0); close(c); return NULL; }
        close(c);
    }
}

static int listener(void) {
    int l = socket(AF_INET, SOCK_STREAM, 0);
    struct sockaddr_in any = { .sin_family = AF_INET, .sin_port = htons(7777) };
    int one = 1; setsockopt(l, SOL_SOCKET, SO_REUSEADDR, &one, sizeof one);
    CHECK(60, bind(l, (struct sockaddr *)&any, sizeof any) == 0 && listen(l, 4) == 0);
    pthread_t t; CHECK(61, pthread_create(&t, NULL, serve, (void *)(long)l) == 0);
    int c = tcp_to(7012); CHECK(62, c >= 0);
    char v[32] = {0}; size_t n = 0; ssize_t k; while (n < sizeof v - 1 && (k = recv(c, v + n, sizeof v - 1 - n, 0)) > 0) n += k;
    CHECK(63, !strcmp(v, "inbound ok\n"));
    void *r; pthread_join(t, &r); CHECK(64, r == NULL);
    close(c); close(l);
    return 0;
}

int main(void) {
    int (*sections[])(void) = { names, tcp, udp, listener };
    for (unsigned i = 0; i < sizeof sections / sizeof *sections; i++) { int r = sections[i](); if (r) return r; }
    printf("cnet: sockets ok\n");
    return 0;
}
