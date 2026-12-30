#define _GNU_SOURCE
#include <dirent.h>
#include <dlfcn.h>
#include <fcntl.h>
#include <limits.h>
#include <signal.h>
#include <spawn.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <unistd.h>

#define REAL(name) ((__typeof__(&name))dlsym(RTLD_NEXT, #name))

static int step, at = -1, trace = -1, busy, trace_wal;
static const char *action, *home, *remove_path;

__attribute__((constructor)) static void start(void) {
    const char *n = getenv("PAUSE_AT"), *file = getenv("PAUSE_TRACE");
    at = n ? atoi(n) : -1;
    action = getenv("PAUSE_DO");
    remove_path = getenv("PAUSE_REMOVE");
    trace_wal = getenv("PAUSE_WAL") && !strcmp(getenv("PAUSE_WAL"), "1");
    home = getenv("PAUSE_HOME");
    if (file) trace = REAL(open)(file, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0600);
    unsetenv("LD_PRELOAD");
}

static void before(const char *call, const char *path) {
    if (busy) return;
    if (path && *path == '/' && home && strncmp(path, home, strlen(home))) return;
    step++;
    if (trace >= 0) {
        const char *shown = path && home && !strncmp(path, home, strlen(home)) ? path + strlen(home) : path;
        dprintf(trace, "%d %s %s\n", step, call, shown ? shown : "");
    }
    if (remove_path) {
        if (strcmp(call, "remove") || !path || strcmp(path, remove_path)) return;
    } else if (step != at) return;
    if (!strcmp(action, "kill")) raise(SIGKILL);
    busy = 1;
    char *argv[] = {"sh", "-c", (char *)action, NULL};
    pid_t child;
    int status = 1;
    if (REAL(posix_spawnp)(&child, "/bin/sh", NULL, NULL, argv, environ) || waitpid(child, &status, 0) < 0 || status) {
        dprintf(2, "pause.c: the change could not be made\n");
        _exit(99);
    }
    busy = 0;
}

static const char *of(int fd, const char *name, char *path) {
    char link[64];
    if (name && (*name == '/' || fd == AT_FDCWD)) return name;
    snprintf(link, sizeof link, "/proc/self/fd/%d", fd);
    ssize_t n = readlink(link, path, PATH_MAX);
    path[n < 0 ? 0 : n] = 0;
    if (name) snprintf(path + strlen(path), 300, "/%s", name);
    return path;
}

#define MODE(flags) mode_t mode = 0; if ((flags & O_CREAT) || (flags & O_TMPFILE) == O_TMPFILE) { va_list a; va_start(a, flags); mode = va_arg(a, mode_t); va_end(a); }
int open(const char *p, int f, ...) { MODE(f) before("open", p); return REAL(open)(p, f, mode); }
int open64(const char *p, int f, ...) { MODE(f) before("open", p); return REAL(open64)(p, f, mode); }
int openat64(int d, const char *p, int f, ...) { MODE(f) char b[2 * PATH_MAX]; before("open", of(d, p, b)); return REAL(openat64)(d, p, f, mode); }
DIR *opendir(const char *p) { before("list", p); return REAL(opendir)(p); }
int unlink(const char *p) { before("remove", p); return REAL(unlink)(p); }
int unlinkat(int d, const char *p, int f) { char b[2 * PATH_MAX]; before("remove", of(d, p, b)); return REAL(unlinkat)(d, p, f); }
int rmdir(const char *p) { before("remove", p); return REAL(rmdir)(p); }
int rename(const char *a, const char *b) { before("rename", a); return REAL(rename)(a, b); }
int fsync(int d) { char b[2 * PATH_MAX]; before("sync", of(d, NULL, b)); return REAL(fsync)(d); }
/* SQLite takes this lock when it begins to look at a database that it already has open. */
int fcntl64(int d, int c, ...) {
    if (c == F_GETFD || c == F_GETFL) return REAL(fcntl64)(d, c);
    va_list a;
    va_start(a, c);
    if (c == F_DUPFD || c == F_DUPFD_CLOEXEC || c == F_SETFD || c == F_SETFL) {
        int value = va_arg(a, int);
        va_end(a);
        return REAL(fcntl64)(d, c, value);
    }
    if (c != F_GETLK && c != F_SETLK && c != F_SETLKW) {
        dprintf(2, "pause.c: unrecognized fcntl64 command %d\n", c);
        _exit(99);
    }
    struct flock64 *arg = va_arg(a, struct flock64 *);
    va_end(a);
    if (c == F_SETLK && arg->l_type == F_RDLCK && arg->l_len > 1) {
        char b[2 * PATH_MAX];
        before("look at", of(d, NULL, b));
    }
    return REAL(fcntl64)(d, c, arg);
}
ssize_t send(int s, const void *b, size_t n, int f) { before("send to T3 Code", NULL); return REAL(send)(s, b, n, f); }
int posix_spawnp(pid_t *c, const char *p, const posix_spawn_file_actions_t *a, const posix_spawnattr_t *t, char *const v[], char *const e[]) {
    char line[300] = "";
    for (int i = 1; v[i] && strlen(line) < 200; i++) snprintf(line + strlen(line), 90, " %.80s", v[i]);
    char *name = strrchr(p, '/');
    char full[600];
    snprintf(full, sizeof full, "%s%s", name ? name + 1 : p, line);
    before("start", full);
    return REAL(posix_spawnp)(c, p, a, t, v, e);
}
ssize_t read(int d, void *b, size_t n) {
    char path[2 * PATH_MAX];
    if (!busy && strstr(of(d, NULL, path), ".jsonl")) before("read", path);
    return REAL(read)(d, b, n);
}
ssize_t getrandom(void *b, size_t n, unsigned f) { (void)f; memset(b, 7, n); return n; }

ssize_t pwrite64(int d, const void *b, size_t n, off64_t offset) {
    if (trace_wal) {
        char path[2 * PATH_MAX];
        if (strstr(of(d, NULL, path), "/chats.db-wal")) before("write", path);
    }
    return REAL(pwrite64)(d, b, n, offset);
}
