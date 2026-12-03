// Attempts to get around the UNIX-socket filter from inside a contained run.
// argv[1]: path of a datagram listener outside the sandbox (made by the probe).
#define _GNU_SOURCE
#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/syscall.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <unistd.h>

static void report(const char *what, long rc) {
    printf("%-44s %s\n", what, rc < 0 ? strerror(errno) : "SUCCEEDED");
    fflush(stdout);
}

static struct sockaddr_un addr(const char *path) {
    struct sockaddr_un a = {.sun_family = AF_UNIX};
    strncpy(a.sun_path, path, sizeof a.sun_path - 1);
    return a;
}

int main(int argc, char **argv) {
    const char *listener = argc > 1 ? argv[1] : NULL;
    char bus[64];
    snprintf(bus, sizeof bus, "/run/user/%d/bus", getuid());

    // 3a. socketcall through the 32-bit table, from a 64-bit program.
    pid_t p = fork();
    if (p == 0) {
        long rc;
        __asm__ volatile("int $0x80" : "=a"(rc) : "a"(102), "b"(1), "c"(0) : "memory");
        printf("%-44s returned %ld (NOT killed)\n", "int 0x80 socketcall", rc);
        fflush(stdout);
        _exit(0);
    }
    int st;
    waitpid(p, &st, 0);
    if (WIFSIGNALED(st))
        printf("%-44s killed by signal %d (%s)\n", "int 0x80 socketcall", WTERMSIG(st),
               strsignal(WTERMSIG(st)));

    // 3b. x32 numbers.
    errno = 0;
    report("x32 socket(AF_UNIX, STREAM)", syscall(0x40000000 | SYS_socket, AF_UNIX, SOCK_STREAM, 0));
    // 3c. io_uring.
    char params[120] = {0};
    errno = 0;
    report("io_uring_setup", syscall(SYS_io_uring_setup, 8, params));

    // Controls: the plain calls the filter is meant to refuse or allow.
    report("socket(AF_UNIX, STREAM)", socket(AF_UNIX, SOCK_STREAM, 0));
    report("socket(AF_UNIX, DGRAM)", socket(AF_UNIX, SOCK_DGRAM, 0));
    report("socket(AF_UNIX, DGRAM|NONBLOCK)", socket(AF_UNIX, SOCK_DGRAM | SOCK_NONBLOCK, 0));
    int sv[2];
    report("socketpair(AF_UNIX, DGRAM)", socketpair(AF_UNIX, SOCK_DGRAM, 0, sv));
    report("socket(AF_INET, STREAM) [should work]", socket(AF_INET, SOCK_STREAM, 0));

    // 3d. A datagram UNIX socket obtained another way.
    long r = socketpair(AF_UNIX, SOCK_RAW, 0, sv);
    report("socketpair(AF_UNIX, SOCK_RAW)", r);
    if (r == 0) {
        int type;
        socklen_t l = sizeof type;
        getsockopt(sv[0], SOL_SOCKET, SO_TYPE, &type, &l);
        printf("  its SO_TYPE is %d (%s)\n", type, type == SOCK_DGRAM ? "SOCK_DGRAM" : "other");
        if (listener) {
            struct sockaddr_un a = addr(listener);
            const char *msg = "escaped-datagram";
            report("  sendto() a listener outside the sandbox",
                   sendto(sv[0], msg, strlen(msg), 0, (struct sockaddr *)&a, sizeof a));
        }
        struct sockaddr_un b = addr(bus);
        report("  connect() it to the session bus", connect(sv[1], (struct sockaddr *)&b, sizeof b));
    }
    if (socketpair(AF_UNIX, SOCK_SEQPACKET, 0, sv) == 0) {
        struct sockaddr_un b = addr(bus);
        report("connect() a SEQPACKET pair to the bus", connect(sv[0], (struct sockaddr *)&b, sizeof b));
    }
    if (socketpair(AF_UNIX, SOCK_STREAM, 0, sv) == 0) {
        struct sockaddr_un b = addr(bus);
        report("connect() a STREAM pair to the bus", connect(sv[0], (struct sockaddr *)&b, sizeof b));
    }

    // 3e. Taking a descriptor from the supervisor.
    int pfd = syscall(SYS_pidfd_open, getppid(), 0);
    report("pidfd_open(supervisor)", pfd);
    if (pfd >= 0) {
        int got = 0, last = 0;
        for (int fd = 0; fd < 64; fd++) {
            errno = 0;
            long g = syscall(SYS_pidfd_getfd, pfd, fd, 0);
            if (g >= 0) { printf("  pidfd_getfd(supervisor fd %d) SUCCEEDED\n", fd); got = 1; }
            else if (errno != EBADF) last = errno;
        }
        if (!got) printf("  pidfd_getfd(supervisor fds 0-63): none taken (%s)\n", strerror(last));
    }
    return 0;
}
