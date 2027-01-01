// Writes down, in order, what a program asks of the disk on macOS.
#include <fcntl.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <errno.h>
#include <sys/param.h>
#include <sys/uio.h>
#define SWAP(new, old) __attribute__((used)) static struct { const void *a, *b; } swap_##old __attribute__((section("__DATA,__interpose"))) = { (const void *)new, (const void *)old };
extern int renameatx_np(int, const char *, int, const char *, unsigned);
static int out(void) { static int f = -1; if (f < 0) { char *p = getenv("TRACE"); if (p) f = open(p, O_WRONLY | O_CREAT | O_APPEND, 0644); } return f; }
static void say(const char *what, const char *name) { char b[1400]; int n = snprintf(b, sizeof b, "%s %s\n", what, name); if (out() >= 0 && n > 0) write(out(), b, n); }
static void sayfd(const char *what, int fd) { char p[MAXPATHLEN] = "?"; int e = errno; fcntl(fd, F_GETPATH, p); say(what, p); errno = e; }
static int my_fsync(int fd) { int r = fsync(fd); sayfd(r ? "FAILED" : "fsync", fd); return r; }
static int my_fcntl(int fd, int cmd, ...) {
  va_list v; va_start(v, cmd); void *arg = va_arg(v, void *); va_end(v);
  if (cmd != F_FULLFSYNC) return fcntl(fd, cmd, arg);
  char p[MAXPATHLEN] = ""; fcntl(fd, F_GETPATH, p); char *t = strstr(p, "/blobs/.pending-");
  if (t && getenv("FAIL_FLUSH")) { say("FAILED", p); errno = EIO; return -1; }
  int r = fcntl(fd, cmd, arg); say(r ? "FAILED" : "full", p); return r; }
static int my_rename(const char *a, const char *b) { int r = rename(a, b); if (!r) say("rename", b); return r; }
static int my_renameatx(int x, const char *a, int y, const char *b, unsigned f) { int r = renameatx_np(x, a, y, b, f); if (!r) say("rename", b); return r; }
static int my_link(const char *a, const char *b) { int r = link(a, b); if (!r) say("rename", b); return r; }
static ssize_t my_pwrite(int fd, const void *b, size_t n, off_t o) { ssize_t r = pwrite(fd, b, n, o); sayfd("list", fd); return r; }
static ssize_t my_write(int fd, const void *b, size_t n) { if (fd > 2) sayfd("write", fd); return write(fd, b, n); }
SWAP(my_fsync, fsync) SWAP(my_fcntl, fcntl) SWAP(my_rename, rename) SWAP(my_renameatx, renameatx_np) SWAP(my_link, link) SWAP(my_pwrite, pwrite) SWAP(my_write, write)
