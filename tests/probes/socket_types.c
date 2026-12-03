// Probe 2: every UNIX socket type, with and without flags, from a contained agent.
// argv[1]: outside datagram listener path, argv[2]: outside stream listener path.
#define _GNU_SOURCE
#include <errno.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

static struct sockaddr_un addr(const char *path) {
    struct sockaddr_un a = {.sun_family = AF_UNIX};
    strncpy(a.sun_path, path, sizeof a.sun_path - 1);
    return a;
}

int main(int argc, char **argv) {
    const char *dgram = argv[1], *stream = argv[2];
    int flags[3] = {0, SOCK_NONBLOCK, SOCK_CLOEXEC};
    const char *fname[3] = {"", "|NONBLOCK", "|CLOEXEC"};
    int socket_ok = 0, pair_ok = 0, leaks = 0;
    for (int t = 1; t <= 10; t++) {
        for (int f = 0; f < 3; f++) {
            int s = socket(AF_UNIX, t | flags[f], 0);
            if (s >= 0) { printf("  socket(AF_UNIX, %d%s) SUCCEEDED\n", t, fname[f]); socket_ok++; close(s); }
            int sv[2];
            if (socketpair(AF_UNIX, t | flags[f], 0, sv) == 0) {
                pair_ok++;
                struct sockaddr_un d = addr(dgram), st = addr(stream);
                errno = 0;
                long r1 = sendto(sv[0], "leak", 4, MSG_DONTWAIT, (struct sockaddr *)&d, sizeof d);
                int e1 = errno;
                errno = 0;
                long r2 = connect(sv[1], (struct sockaddr *)&st, sizeof st);
                int e2 = errno;
                printf("  socketpair(AF_UNIX, %2d%-9s) ok   sendto outside: %-28s connect outside: %s\n", t,
                       fname[f], r1 >= 0 ? "SUCCEEDED" : strerror(e1), r2 == 0 ? "SUCCEEDED" : strerror(e2));
                if (r1 >= 0 || r2 == 0) leaks++;
                close(sv[0]); close(sv[1]);
            } else if (errno != EACCES) {
                printf("  socketpair(AF_UNIX, %2d%-9s) refused by the kernel: %s\n", t, fname[f], strerror(errno));
            }
        }
    }
    printf("  summary: socket() succeeded %d of 30; socketpair() succeeded %d of 30; reached outside %d\n",
           socket_ok, pair_ok, leaks);
    return 0;
}
