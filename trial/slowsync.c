/* LD_PRELOAD: counts flushes to disk in a shared file and makes each take as long as a small laptop disk needs. */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
static volatile uint64_t *n; /* [0] flushes, [1] ms each */
__attribute__((constructor)) static void begin(void) {
  const char *p = getenv("SLOWSYNC"); if (!p) return;
  int fd = open(p, O_RDWR); if (fd < 0) return;
  void *m = mmap(0, 16, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0); close(fd);
  if (m != MAP_FAILED) n = m;
}
static int one(const char *name, int fd) {
  int (*real)(int) = (int (*)(int))dlsym(RTLD_NEXT, name);
  if (!n) return real(fd);
  __sync_fetch_and_add(&n[0], 1);
  uint64_t ms = n[1];
  if (!ms) return 0; /* while the store is being filled */
  struct timespec t = {ms / 1000, (ms % 1000) * 1000000}; nanosleep(&t, 0);
  return real(fd);
}
int fsync(int fd) { return one("fsync", fd); }
int fdatasync(int fd) { return one("fdatasync", fd); }
