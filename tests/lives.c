/* What happens to the computers of tests/lives.py, for the programs started there and nothing else (Linux, LD_PRELOAD):
   LIVES_NET names a file with a line "PORT WHAT" for each neighbour's UDP port: cut (nothing gets there), slow (a third
   is lost, the rest a little late) or double (everything arrives twice). While the file LIVES_FULL exists, the disk is
   full: nothing more can be written to a file. LIVES_CLOCK names a file with the milliseconds its clock is off: for older
   releases, as this build's debug node has means of its own for that. */
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <stdarg.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/statvfs.h>
#include <sys/syscall.h>
#include <sys/uio.h>
#include <time.h>
#include <unistd.h>

#define REAL(ret, name, ...) \
    static ret (*real)(__VA_ARGS__); \
    if (!real) real = (ret (*)(__VA_ARGS__))dlsym(RTLD_NEXT, name)

enum { FREE, CUT, SLOW, DOUBLE };
static struct { _Atomic int port, what; } ways[32];
static _Atomic long looked;
static _Atomic unsigned sent;

int clock_gettime(clockid_t id, struct timespec *t) {
    /* Each thread reads the file itself: if one read it for all and was held up over it, the others would go on with the old time. */
    static _Thread_local long read_at, off;
    long r = syscall(SYS_clock_gettime, id, t);
    const char *path = id == CLOCK_REALTIME || id == CLOCK_REALTIME_COARSE ? getenv("LIVES_CLOCK") : NULL;
    if (r || !path) return (int)r;
    struct timespec m;
    syscall(SYS_clock_gettime, CLOCK_MONOTONIC, &m);
    long now = m.tv_sec * 1000 + m.tv_nsec / 1000000 + 1;
    if (!read_at || now - read_at > 20) {
        read_at = now;
        char s[32] = "";
        int e = errno, fd = open(path, O_RDONLY | O_CLOEXEC);
        if (fd >= 0) {
            if (read(fd, s, sizeof s - 1) > 0) off = atol(s);
            close(fd);
        }
        errno = e;
    }
    long long ns = t->tv_nsec + (off % 1000) * 1000000LL;
    t->tv_sec += off / 1000 + (ns < 0 ? -1 : ns / 1000000000LL);
    t->tv_nsec = ns < 0 ? ns + 1000000000LL : ns % 1000000000LL;
    return 0;
}

static void look(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    long now = t.tv_sec * 1000 + t.tv_nsec / 1000000, was = atomic_load(&looked);
    if (now - was < 30 || !atomic_compare_exchange_strong(&looked, &was, now)) return;
    const char *path = getenv("LIVES_NET");
    FILE *f = path ? fopen(path, "re") : NULL;
    if (!f) return;
    int port, n = 0;
    char what[16];
    while (n < 32 && fscanf(f, "%d %15s", &port, what) == 2) {
        atomic_store(&ways[n].what, what[0] == 'c' ? CUT : what[0] == 's' ? SLOW : DOUBLE);
        atomic_store(&ways[n++].port, port);
    }
    for (; n < 32; n++) atomic_store(&ways[n].port, 0);
    fclose(f);
}

static int way(const struct sockaddr *a) {
    int port;
    if (!a) return FREE;
    if (a->sa_family == AF_INET) port = ntohs(((const struct sockaddr_in *)a)->sin_port);
    else if (a->sa_family == AF_INET6) port = ntohs(((const struct sockaddr_in6 *)a)->sin6_port);
    else return FREE;
    look();
    for (int i = 0; i < 32; i++)
        if (port && atomic_load(&ways[i].port) == port) {
            int w = atomic_load(&ways[i].what);
            if (w != SLOW) return w;
            if (atomic_fetch_add(&sent, 1) % 3 == 0) return CUT;
            usleep(3000);
            return FREE;
        }
    return FREE;
}

static size_t length(const struct msghdr *m) {
    size_t n = 0;
    for (size_t i = 0; i < m->msg_iovlen; i++) n += m->msg_iov[i].iov_len;
    return n;
}

ssize_t sendmsg(int fd, const struct msghdr *m, int flags) {
    REAL(ssize_t, "sendmsg", int, const struct msghdr *, int);
    int w = way(m->msg_name);
    if (w == CUT) return length(m);
    if (w == DOUBLE) real(fd, m, flags);
    return real(fd, m, flags);
}

int sendmmsg(int fd, struct mmsghdr *v, unsigned n, int flags) {
    unsigned done = 0;
    for (; done < n; done++) {
        ssize_t r = sendmsg(fd, &v[done].msg_hdr, flags);
        if (r < 0) return done ? (int)done : -1;
        v[done].msg_len = r;
    }
    return done;
}

ssize_t sendto(int fd, const void *b, size_t n, int flags, const struct sockaddr *a, socklen_t l) {
    REAL(ssize_t, "sendto", int, const void *, size_t, int, const struct sockaddr *, socklen_t);
    int w = way(a);
    if (w == CUT) return n;
    if (w == DOUBLE) real(fd, b, n, flags, a, l);
    return real(fd, b, n, flags, a, l);
}

static int full(void) {
    const char *path = getenv("LIVES_FULL");
    int was = errno, yes = path && access(path, F_OK) == 0;
    errno = was;
    return yes;
}

static int full_for(int fd) {
    struct stat s;
    return full() && fstat(fd, &s) == 0 && S_ISREG(s.st_mode);
}

#define NO_ROOM(fd) if (full_for(fd)) { errno = ENOSPC; return -1; }

ssize_t write(int fd, const void *b, size_t n) { REAL(ssize_t, "write", int, const void *, size_t); NO_ROOM(fd) return real(fd, b, n); }
ssize_t writev(int fd, const struct iovec *v, int n) { REAL(ssize_t, "writev", int, const struct iovec *, int); NO_ROOM(fd) return real(fd, v, n); }
ssize_t pwrite(int fd, const void *b, size_t n, off_t o) { REAL(ssize_t, "pwrite", int, const void *, size_t, off_t); NO_ROOM(fd) return real(fd, b, n, o); }
ssize_t pwrite64(int fd, const void *b, size_t n, off64_t o) { REAL(ssize_t, "pwrite64", int, const void *, size_t, off64_t); NO_ROOM(fd) return real(fd, b, n, o); }
int fallocate(int fd, int mode, off_t o, off_t n) { REAL(int, "fallocate", int, int, off_t, off_t); NO_ROOM(fd) return real(fd, mode, o, n); }
int fallocate64(int fd, int mode, off64_t o, off64_t n) { REAL(int, "fallocate64", int, int, off64_t, off64_t); NO_ROOM(fd) return real(fd, mode, o, n); }
int posix_fallocate(int fd, off_t o, off_t n) { REAL(int, "posix_fallocate", int, off_t, off_t); if (full_for(fd)) return ENOSPC; return real(fd, o, n); }

int statvfs(const char *p, struct statvfs *s) {
    REAL(int, "statvfs", const char *, struct statvfs *);
    int r = real(p, s);
    if (r == 0 && full()) s->f_bavail = s->f_bfree = 0;
    return r;
}
int statvfs64(const char *p, struct statvfs64 *s) {
    REAL(int, "statvfs64", const char *, struct statvfs64 *);
    int r = real(p, s);
    if (r == 0 && full()) s->f_bavail = s->f_bfree = 0;
    return r;
}
