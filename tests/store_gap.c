/* What happens to a node at one exact write to its store (Linux, LD_PRELOAD), for the programs started there and nothing else. The file that
   STORE_GAP names holds "kill N" or "full N": from the moment it is there the writes to a store's log (...-wal) are counted. At the Nth the program
   is killed before it is written ("kill"), or that one and every later one finds no room ("full"). The count so far goes into STORE_GAP.seen. */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/types.h>
#include <unistd.h>

static _Atomic int count;

static int no_room(int fd) {
    const char *path = getenv("STORE_GAP");
    int was = errno, out = 0, at = 0;
    char link[64], name[4096], what[8] = "";
    FILE *f = path ? fopen(path, "re") : NULL;
    if (!f) { atomic_store(&count, 0); errno = was; return 0; }
    int ok = fscanf(f, "%7s %d", what, &at) == 2;
    fclose(f);
    snprintf(link, sizeof link, "/proc/self/fd/%d", fd);
    ssize_t n = readlink(link, name, sizeof name - 1);
    if (ok && n > 4 && !memcmp(name + n - 4, "-wal", 4)) {
        int mine = atomic_fetch_add(&count, 1) + 1;
        char seen[4200];
        snprintf(seen, sizeof seen, "%s.seen", path);
        if ((f = fopen(seen, "we"))) { fprintf(f, "%d\n", mine); fclose(f); }
        if (mine >= at && what[0] == 'k') kill(getpid(), SIGKILL);
        out = mine >= at && what[0] == 'f';
    }
    errno = was;
    return out;
}

#define HOOK(ret, name, args, types, call) \
    ret name args { \
        static ret (*real) types; \
        if (!real) real = (ret (*) types)dlsym(RTLD_NEXT, #name); \
        if (no_room(fd)) { errno = ENOSPC; return -1; } \
        return real call; \
    }
HOOK(ssize_t, pwrite, (int fd, const void *b, size_t n, off_t at), (int, const void *, size_t, off_t), (fd, b, n, at))
HOOK(ssize_t, pwrite64, (int fd, const void *b, size_t n, off64_t at), (int, const void *, size_t, off64_t), (fd, b, n, at))
HOOK(ssize_t, write, (int fd, const void *b, size_t n), (int, const void *, size_t), (fd, b, n))
