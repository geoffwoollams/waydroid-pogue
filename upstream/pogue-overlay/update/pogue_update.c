/* LGPL-3.0-or-later. Beside the program's folder FOLDER, all of this is in .FOLDER.update, which is gone at the end:
 *     lock      held for as long as an update is at work
 *     sums      the release's checksums
 *     delta     a download of what changed between two releases
 *     archive   the download of all of it, or what was made with a delta: then it is unpacked by xz already
 *     before    the one made with the delta before, while the next is made
 *     new       what was in it, and then the old release, until it is deleted
 * What an update that was ended by force leaves of it, the next one deletes. */
#define _GNU_SOURCE
#include "pogue_update.h"

#include <ctype.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <ftw.h>
#include <limits.h>
#include <poll.h>
#include <signal.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/file.h>
#include <sys/prctl.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#include "zstddeclib.c"

/* (it only makes keys with it, which nothing here does) */
static void no_random_bytes(unsigned char *to, unsigned long long count);
#define randombytes no_random_bytes
#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Wpragmas"
#pragma GCC diagnostic ignored "-Wunknown-warning-option"
#pragma GCC diagnostic ignored "-Wsign-compare"
#pragma GCC diagnostic ignored "-Wunterminated-string-initialization"
#include "tweetnacl.c"
#pragma GCC diagnostic pop
#undef randombytes
#undef FOR
#undef sv
__attribute__((noreturn)) static void no_random_bytes(unsigned char *to, unsigned long long count) { (void)to, (void)count, abort(); }

#if defined(__aarch64__)
#define ARCH "aarch64"
#else
#define ARCH "x86_64"
#endif
#ifndef RENAME_EXCHANGE
#define RENAME_EXCHANGE 2
#endif

#define OWNER "https://github.com/geoffwoollams/"
#define LARGEST (1024L << 20)   /* a release */
#define URL 8192                /* GitHub's addresses of files are long: they are signed */
#define TAG 64

/* (what a delta may ask for) */
#define PATIENCE 10             /* seconds for all questions about them, and for one that sends nothing more */
#define STEPS 8
#define NEW_BYTES (64L << 20)   /* in a piece, */
#define OLD_BYTES (192L << 20)  /* those it is made with, */
#define TABLE (64L << 20)       /* and the list of the pieces */
#define CONTENTS (4 * LARGEST)  /* a release, unpacked by xz */

typedef struct Work {
    const char *name;
    char *quiet;                /* what goes wrong goes here (WHY bytes), and isn't said; or null */
    char folder[PATH_MAX];      /* the program's */
    char parent[PATH_MAX];
    char beside[PATH_MAX];      /* .FOLDER.update */
    int lock;
    long before;                /* the milliseconds() when questions have to be answered by; or 0 */
} Work;

#define WHY 512

static volatile sig_atomic_t told_to_stop;

static void stop(int signal)
{
    (void)signal;
    told_to_stop = 1;
}

__attribute__((format(printf, 2, 3))) static void say(const Work *w, const char *format, ...)
{
    va_list args;
    va_start(args, format);
    if (w->quiet) vsnprintf(w->quiet, WHY, format, args);
    else {
        fprintf(stderr, "%s: ", w->name);
        vfprintf(stderr, format, args);
        fputc('\n', stderr);
    }
    va_end(args);
}
static long milliseconds(void)
{
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1000L + t.tv_nsec / 1000000;
}
static bool is_late(const Work *w) { return w->before && milliseconds() >= w->before; }

/* (an expression: false, once it is said) */
#define FAIL(...) (say(__VA_ARGS__), false)

__attribute__((format(printf, 3, 4))) static bool put(char *to, size_t size, const char *format, ...)
{
    va_list args;
    va_start(args, format);
    int length = vsnprintf(to, size, format, args);
    va_end(args);
    return length >= 0 && (size_t)length < size;
}

static bool ends_with(const char *text, const char *end)
{
    size_t a = strlen(text), b = strlen(end);
    return a >= b && !strcmp(text + a - b, end);
}

/* ---- versions */

/* The number of a release, or 0. A build of one's own goes by the release before it: xbox-pogue2-5-g0123abc */
static long number(const char *version)
{
    const char *at = NULL;
    for (const char *p = version; (p = strstr(p, "-pogue")); p++) at = p + 6;
    return at && isdigit((unsigned char)*at) ? strtol(at, NULL, 10) : 0;
}

/* It goes into addresses and messages. */
static bool is_tag(const char *tag)
{
    size_t length = strlen(tag), digits = 0;
    if (length >= TAG || strspn(tag, "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789.-") != length || strstr(tag, "..")) return false;
    while (digits < length && isdigit((unsigned char)tag[length - 1 - digits])) digits++;
    return digits && digits < 9 && length - digits >= 6 && !memcmp(tag + length - digits - 6, "-pogue", 6);
}

/* ---- other programs */

static bool have(const char *program)
{
    const char *path = getenv("PATH");
    char *all = strdup(path ? path : "/usr/bin:/bin"), *rest = all, *folder, file[PATH_MAX];
    bool found = false;
    while (all && !found && (folder = strsep(&rest, ":")))
        found = put(file, sizeof file, "%s/%s", *folder ? folder : ".", program) && !access(file, X_OK);
    free(all);
    return found;
}

typedef struct Run {
    const char *in;     /* a file for its stdin */
    char *said;         /* what it writes goes here, */
    size_t size;
    bool errors;        /* and this is what it writes to stderr, */
    bool quiet;         /* or that is thrown away */
    rlim_t largest;     /* a file it writes */
    int seconds;        /* it is ended then, */
    long before;        /* or at this one of milliseconds() */
    const char *file;   /* or when this file hasn't grown for PATIENCE */
    long whole;         /* the terminal shows how much there is of its so many bytes; or 0 */
    const char *name;
} Run;

/* Whether the file still grows. */
static bool grows(const Run *r, long *size, long *since)
{
    struct stat s;
    long now = stat(r->file, &s) ? 0 : (long)s.st_size;
    if (now != *size) {
        if (r->whole > 0) fprintf(stderr, "\r%s: %ld%%", r->name, now * 100 / r->whole);
        *size = now, *since = milliseconds();
    }
    return milliseconds() - *since < PATIENCE * 1000;
}

/* Its exit status; -1 if it was told to stop, or couldn't start; TOO_LONG. */
#define TOO_LONG -2
static int run(char *const argv[], Run r)
{
    int pipes[2] = {-1, -1}, status;
    if (r.said) {
        r.said[0] = 0;
        if (pipe2(pipes, O_CLOEXEC)) return -1;
    }
    pid_t parent = getpid(), child = fork();
    if (!child) {
        prctl(PR_SET_PDEATHSIG, SIGKILL);
        if (getppid() != parent) _exit(127);
        signal(SIGPIPE, SIG_DFL), signal(SIGINT, SIG_DFL), signal(SIGTERM, SIG_DFL), signal(SIGHUP, SIG_DFL);
        signal(SIGXFSZ, SIG_IGN);   /* (it is told that the file is too large) */
        if (r.largest) setrlimit(RLIMIT_FSIZE, &(struct rlimit){r.largest, r.largest});
        setenv("LC_ALL", "C", 1);
        unsetenv("TAR_OPTIONS");
        int null = open("/dev/null", O_RDWR), in = r.in ? open(r.in, O_RDONLY) : null;
        if (null < 0 || in < 0) _exit(127);
        dup2(in, 0);
        dup2(r.said && !r.errors ? pipes[1] : null, 1);
        if (r.errors || r.quiet) dup2(r.errors ? pipes[1] : null, 2);
        execvp(argv[0], argv);
        _exit(127);
    }
    if (r.said) close(pipes[1]);
    if (child < 0) {
        if (r.said) close(pipes[0]);
        return -1;
    }
    size_t length = 0;
    long size = 0, since = milliseconds();
    bool reading = r.said, ended = false, late = false;
    time_t until = time(NULL) + r.seconds;
    while (true) {
        late = late || (r.seconds && time(NULL) > until) || (r.before && milliseconds() >= r.before) || (r.file && !grows(&r, &size, &since));
        if (!ended && (told_to_stop || late)) {
            kill(child, told_to_stop ? SIGTERM : SIGKILL);
            ended = true;
        }
        if (reading) {
            struct pollfd p = {pipes[0], POLLIN, 0};
            if (poll(&p, 1, 200) <= 0) continue;
            char more[4096];
            ssize_t got = read(pipes[0], more, sizeof more);
            if (got < 0 && errno == EINTR) continue;
            if (got <= 0) reading = false;
            /* (the end is what counts, if it is too much) */
            for (ssize_t i = 0; i < got; i++) {
                if (length == r.size - 1) memmove(r.said, r.said + r.size / 2, length -= r.size / 2);
                r.said[length++] = more[i];
            }
            r.said[length] = 0;
            continue;
        }
        pid_t done = waitpid(child, &status, WNOHANG);
        if (done == child) break;
        if (done < 0 && errno != EINTR) {
            status = -1;
            break;
        }
        nanosleep(&(struct timespec){0, 20000000}, NULL);
    }
    if (r.said) close(pipes[0]);
    if (r.file && r.whole > 0) fputs("\r\033[K", stderr);
    if (ended) return told_to_stop ? -1 : TOO_LONG;
    return status != -1 && WIFEXITED(status) ? WEXITSTATUS(status) : -1;
}
#define RUN(options, ...) run((char *[]){__VA_ARGS__, NULL}, (Run){options})
#define WITH(...) __VA_ARGS__

/* ---- downloads */

/* GitHub's own: https, no user name or port in it, and github.com or where it keeps files. */
static bool is_githubs(const char *url)
{
    if (strncmp(url, "https://", 8)) return false;
    const char *host = url + 8;
    size_t length = strcspn(host, "/?#");
    static const char files[] = ".githubusercontent.com";
    if (length != strspn(host, "abcdefghijklmnopqrstuvwxyz0123456789.-")) return false;
    return (length == 10 && !memcmp(host, "github.com", 10)) || (length >= sizeof files && !memcmp(host + length - (sizeof files - 1), files, sizeof files - 1));
}

/* One answer to a question about a file (HEAD): its status, where it leads, and the file's size, or -1. */
static int ask_size(const Work *w, const char *url, char *leads, long *length)
{
    int code = 0;
    char said[65536];
    bool curl = have("curl");
    int status = curl ?
        RUN(WITH(.said = said, .size = sizeof said, .quiet = w->quiet, .before = w->before), "curl", "-q", "-sS", "-I", "--proto", "=https", "--max-redirs", "0", "--connect-timeout", "20", "--max-time", "60",
            "--", (char *)url) :
        RUN(WITH(.said = said, .size = sizeof said, .errors = true, .before = w->before), "wget", "--no-config", "--no-hsts", "-nv", "-S", "--spider", "--max-redirect=0", "--timeout=60", "--tries=2",
            "--", (char *)url);
    leads[0] = 0;
    *length = -1;
    /* (a proxy's answer may come first: the last one counts) */
    for (char *line = said, *next; line; line = next) {
        if ((next = strchr(line, '\n'))) *next++ = 0;
        line += strspn(line, " ");
        if (!strncmp(line, "HTTP/", 5)) code = 0, sscanf(line, "%*s %d", &code), leads[0] = 0, *length = -1;
        else if (!strncasecmp(line, "Location: ", 10)) sscanf(line + 10, "%8191s", leads);
        else if (!strncasecmp(line, "Content-Length: ", 16) && sscanf(line + 16, "%18ld", length) != 1) *length = -1;
    }
    if (code && (status == 0 || (!curl && status == 8))) return code;
    say(w, status == TOO_LONG ? "GitHub doesn't answer" : "GitHub can't be reached");
    return 0;
}

/* One answer: its status and where it leads, if it does. What comes with it is in the file `to`. What there is another way for
 * (quiet) is given up early, and what the other program says of it isn't shown. */
static int ask(const Work *w, const char *url, const char *to, long largest, bool shown, char *leads)
{
    int code = 0;
    char size[24], said[65536];     /* (wget says all of the answer's head) */
    snprintf(size, sizeof size, "%ld", largest);
    Run how = {.said = said, .size = sizeof said, .largest = (rlim_t)largest, .quiet = w->quiet, .before = w->before, .seconds = w->quiet || largest > 1 << 20 ? 0 : 60};
    if (w->quiet) how.file = to, how.whole = shown ? largest : 0, how.name = w->name, shown = false;
    leads[0] = 0;
    /* (some versions of curl can't try again with /dev/null) */
    /* (-q and --no-config: what the player set for other downloads doesn't count here) */
    if (have("curl")) {
        int status = run((char *[]){"curl", "-q", shown ? "--progress-bar" : "-sS", "--proto", "=https",
            "--max-redirs", "0", "--connect-timeout", "20", "--speed-limit", w->quiet ? "0" : "100", "--speed-time", "60",
            "--retry", !w->quiet && strcmp(to, "/dev/null") ? "3" : "0", "--retry-max-time", "60", "--no-buffer",
            "--max-filesize", size, "-o", (char *)to, "-w", "%{http_code} %{redirect_url}", "--", (char *)url, NULL}, how);
        if (status == 0 && sscanf(said, "%d %8191s", &code, leads) >= 1) return code;
        struct stat s;
        if (status == 63 || (status == 23 && !stat(to, &s) && s.st_size >= largest)) say(w, "what GitHub sends is too large to be a release");
        else if (status == 23) say(w, "the download can't be written to %s: is the disk full?", w->parent);
        else if (status == TOO_LONG) say(w, "GitHub doesn't answer: try again later");
        else if (!told_to_stop) say(w, "GitHub can't be reached: try again later");
        return 0;
    }
    how.errors = true;
    int status = run((char *[]){"wget", "--no-config", "--no-hsts", "-nv", "-S",
        "--max-redirect=0", "--timeout=60", w->quiet ? "--tries=1" : "--tries=3", "-O", (char *)to, "--", (char *)url, NULL}, how);
    for (char *line = said, *next; line; line = next) {
        if ((next = strchr(line, '\n'))) *next++ = 0;
        line += strspn(line, " ");
        if (!strncmp(line, "HTTP/", 5)) sscanf(line, "%*s %d", &code), leads[0] = 0;
        else if (!strncasecmp(line, "Location: ", 10)) sscanf(line + 10, "%8191s", leads);
    }
    /* (8: the server's answer wasn't the file) */
    if (code && (status == 0 || status == 8)) return code;
    if (status == 3) say(w, "the download can't be written to %s: is the disk full?", w->parent);
    else if (status == TOO_LONG) say(w, "GitHub doesn't answer: try again later");
    else if (!told_to_stop) say(w, "GitHub can't be reached: try again later");
    return 0;
}

/* Follows an address to a file, or, with `tag`, to the release it leads to; or, without `to`, asks for the file's size only. */
static bool fetch(const Work *w, const char *from, const char *to, long largest, bool shown, char *tag, long *size)
{
    char url[URL], leads[URL];
    put(url, sizeof url, "%s", from);
    for (int i = 0; i < 6; i++) {
        /* (the first address only leads on) */
        int code = to ? ask(w, url, to, largest, shown && i, leads) : ask_size(w, url, leads, size);
        if (!code) return false;
        if (code == 200 && !tag) return to || *size > 0 || FAIL(w, "GitHub doesn't say how large it is: %s", from);
        if (code == 429 || code == 403) return FAIL(w, "GitHub has had too many questions from this network: try again later");
        if (code == 404) return FAIL(w, "GitHub doesn't have it: %s", from);
        if (code < 300 || code > 399 || !leads[0]) return FAIL(w, "GitHub can't give it now (%d): try again later", code);
        if (!is_githubs(leads)) return FAIL(w, "GitHub's answer leads somewhere else, so it isn't followed: %.200s", leads);
        char *release = strstr(leads, "/releases/tag/");
        if (tag && release) {
            release += strlen("/releases/tag/");
            return is_tag(release) ? put(tag, TAG, "%s", release) : FAIL(w, "GitHub's answer isn't a release of %s: %.200s", w->name, leads);
        }
        if (tag && ends_with(leads, "/releases")) return FAIL(w, "%s has no release yet", w->name);
        memcpy(url, leads, sizeof url);
    }
    return FAIL(w, "GitHub's answers lead nowhere: try again later");
}

/* Whether the file's checksum is that one. */
static bool has_sum(const char *file, const char sum[65])
{
    char said[256];
    return !RUN(WITH(.in = file, .said = said, .size = sizeof said), "sha256sum") && !strncmp(said, sum, 64) && said[64] == ' ';
}

/* ---- files */

static int delete_one(const char *path, const struct stat *s, int kind, struct FTW *at)
{
    (void)s, (void)kind, (void)at;
    remove(path);
    return 0;
}

static bool delete_all(const char *path)
{
    struct stat s;
    nftw(path, delete_one, 16, FTW_DEPTH | FTW_PHYS);
    return lstat(path, &s) != 0;
}

/* What is downloaded, or made, unpacked in the folder `new`. */
static bool unpack(const Work *w, const char *archive, const char *new, const char *tag, bool packed)
{
    if (mkdir(new, 0755)) return FAIL(w, "%s can't be made: %s", new, strerror(errno));
    /* (tar itself keeps to the folder: paths and links that lead out are an error, or are made to stay inside.
     * --force-local: a colon in a path is no other computer) */
    if (RUN(WITH(.largest = CONTENTS, .quiet = w->quiet), "tar", "--force-local", "--no-same-owner", "-C", (char *)new, packed ? "-xJf" : "-xf", (char *)archive))
        return told_to_stop ? false : FAIL(w, "%s can't be unpacked in %s, so nothing was changed: is the disk full?", tag, w->parent);
    unlink(archive);
    return true;
}

/* Whether a link in the folder `from`, `depth` below the release's, leads out of that, or may: its way there is counted as it is
 * written, which another link on that way would make wrong. Only its end may be one. */
static bool leads_out(const char *from, const char *link, int depth)
{
    char at[PATH_MAX];
    if (*link == '/' || !put(at, sizeof at, "%s", from)) return true;
    while (*link) {
        size_t length = strcspn(link, "/"), here = strlen(at);
        const char *rest = link + length + strspn(link + length, "/");
        if (length == 2 && !memcmp(link, "..", 2)) {
            if (--depth < 0) return true;
            *strrchr(at, '/') = 0;
        } else if (!(length == 1 && *link == '.')) {
            struct stat s;
            depth++;
            if (here + 1 + length >= sizeof at) return true;
            snprintf(at + here, sizeof at - here, "/%.*s", (int)length, link);
            if (*rest && !lstat(at, &s) && S_ISLNK(s.st_mode)) return true;
        }
        link = rest;
    }
    return false;
}

/* What is in a folder is given to `look`, with its path from the top, until that is false. */
typedef struct Walk {
    const char *top, *other;    /* `other`: the release to compare with */
    const char *listed;         /* the files that came with this one, each between two line ends; or null */
    char found[PATH_MAX];
} Walk;
static bool walk(Walk *w, const char *inside, int depth, bool (*look)(Walk *, const char *, const struct stat *, int))
{
    char path[PATH_MAX];
    DIR *d = put(path, sizeof path, "%s/%s", w->top, inside) ? opendir(path) : NULL;
    bool good = d && depth < 64;
    if (!good) put(w->found, sizeof w->found, "%s", inside);
    for (struct dirent *e; good && (e = readdir(d));) {
        if (!strcmp(e->d_name, ".") || !strcmp(e->d_name, "..")) continue;
        struct stat s;
        char one[PATH_MAX];
        good = put(one, sizeof one, "%s%s%s", inside, *inside ? "/" : "", e->d_name) && put(path, sizeof path, "%s/%s", w->top, one) && !lstat(path, &s) &&
            look(w, one, &s, depth);
        if (!good) put(w->found, sizeof w->found, "%s", one);
        else if (S_ISDIR(s.st_mode)) good = walk(w, one, depth + 1, look);
    }
    if (d) closedir(d);
    return good;
}

/* Of a new release: files, folders, and links that stay inside. */
static bool is_plain(Walk *w, const char *inside, const struct stat *s, int depth)
{
    if (S_ISREG(s->st_mode) || S_ISDIR(s->st_mode)) return !(s->st_mode & (S_ISUID | S_ISGID));
    if (!S_ISLNK(s->st_mode)) return false;
    char path[PATH_MAX], link[PATH_MAX];
    ssize_t length = put(path, sizeof path, "%s/%s", w->top, inside) ? readlink(path, link, sizeof link - 1) : -1;
    if (length < 0) return false;
    link[length] = 0;
    *strrchr(path, '/') = 0;
    return !leads_out(path, link, depth);
}

/* Of the folder that is there: from a release. Either the new one has it too, or it is of an older one: all that is in a release
 * has the time 0, or is in its list. The rest is the player's, but for what Python makes of a script beside it. */
static bool is_ours(Walk *w, const char *inside, const struct stat *s, int depth)
{
    (void)depth;
    struct stat other;
    char path[PATH_MAX];
    if (S_ISDIR(s->st_mode) || s->st_mtime == 0) return true;
    if (put(path, sizeof path, "%s/%s", w->other, inside) && !lstat(path, &other) && !S_ISDIR(other.st_mode)) return true;
    const char *folder = strstr(inside, "__pycache__/");
    if (folder && (folder == inside || folder[-1] == '/') && !strchr(folder + strlen("__pycache__/"), '/') && ends_with(inside, ".pyc")) return true;
    return w->listed && put(path, sizeof path, "\n%s\n", inside) && strstr(w->listed, path);
}

/* A release's list, with a line end before it too; null if it has none. */
static char *read_list(const char *top, const char *list)
{
    char path[PATH_MAX], *all = NULL;
    struct stat s;
    FILE *f = put(path, sizeof path, "%s/%s", top, list) ? fopen(path, "re") : NULL;
    if (f && !fstat(fileno(f), &s) && S_ISREG(s.st_mode) && s.st_size < 16 << 20 && (all = malloc((size_t)s.st_size + 3))) {
        size_t length = fread(all + 1, 1, (size_t)s.st_size, f);
        all[0] = '\n';
        memcpy(all + 1 + length, "\n", 2);
    }
    if (f) fclose(f);
    return all;
}

/* ---- the program that is there */

/* Whether something runs from the folder. Its path is another one in a container of its own: then the file tells. */
static bool is_running(const Work *w, const char *program)
{
    struct stat own, s;
    bool found = false, known = !stat(program, &own);
    size_t length = strlen(w->folder);
    DIR *d = opendir("/proc");
    for (struct dirent *e; d && !found && (e = readdir(d));) {
        char path[300], exe[PATH_MAX], line[PATH_MAX + 16] = "";
        if (!isdigit((unsigned char)e->d_name[0]) || atoi(e->d_name) == getpid()) continue;
        snprintf(path, sizeof path, "/proc/%s/exe", e->d_name);
        ssize_t got = readlink(path, exe, sizeof exe - 1);
        exe[got > 0 ? got : 0] = 0;
        found = (!strncmp(exe, w->folder, length) && exe[length] == '/') || (known && !stat(path, &s) && s.st_dev == own.st_dev && s.st_ino == own.st_ino);
        if (!found) continue;
        /* (another update is no reason: the lock is for those) */
        snprintf(path, sizeof path, "/proc/%s/cmdline", e->d_name);
        int file = open(path, O_RDONLY | O_CLOEXEC);
        got = file < 0 ? 0 : read(file, line, sizeof line - 1);
        if (file >= 0) close(file);
        size_t first = strlen(line) + 1;
        if (got > 0 && first < (size_t)got && !strcmp(line + first, "update")) found = false;
    }
    if (d) closedir(d);
    return found;
}

/* Whose copy it is, if not the player's. Pogue unpacks CONSOLE/runtime in its folder, with installed.json beside it, and
 * runners/wine-pogue; wine-pogue its dosbox-x, with its release in .release. */
static const char *whose(const Work *w)
{
    char path[PATH_MAX];
    const char *base = strrchr(w->folder, '/') + 1;
    bool in_pogues = strstr(w->folder, "/pogue/");
    if (put(path, sizeof path, "%s/INSTALLED_TAG", w->folder) && !access(path, F_OK)) return "Pogue";
    if (put(path, sizeof path, "%s/.release", w->folder) && !access(path, F_OK)) return "wine-pogue";
    if (!strcmp(base, "runtime")) return in_pogues || (put(path, sizeof path, "%s/installed.json", w->parent) && !access(path, F_OK)) ? "Pogue" : NULL;
    return in_pogues && ends_with(w->parent, "/runners") ? "Pogue" : NULL;
}

static bool is_packaged(const char *folder)
{
    static const char *const systems[] = {"/usr/", "/bin/", "/app/", "/snap/", "/nix/", "/gnu/"};
    char path[PATH_MAX + 1];
    snprintf(path, sizeof path, "%s/", folder);
    for (size_t i = 0; i < sizeof systems / sizeof *systems; i++)
        if (!strncmp(path, systems[i], strlen(systems[i]))) return strncmp(path, "/usr/local/", 11) != 0;
    return false;
}

/* ---- what changed since a release: NAME-ARCH.from-TAG.delta
 * Whole numbers are decimal text:
 *     pogue-delta 1
 *     from TAG
 *     to TAG
 *     old SIZE SHA256          of the release before, unpacked by xz: "the old one"
 *     new SIZE SHA256
 *     table SIZE PACKED        and an empty line
 * Then the table, as a zstd frame of PACKED bytes, and then the pieces' frames. The table has a line for each piece of the new one:
 *     d NEW PACKED                         a frame of PACKED bytes, which gives NEW
 *     c NEW OFFSET PATH                    NEW bytes of the old one
 *     p NEW PACKED OFFSET LENGTH PATH      a frame made with LENGTH bytes of the old one as its prefix
 * PATH is where these are in the program's folder: AT NAME, AT the offset in the file NAME; or "-" if they are only in the old one. */

#define SUMS "SHA256SUMS"

typedef struct Step {
    char from[TAG], to[TAG], sum[65];
    long size;
} Step;

typedef struct Delta {
    int file, folder;           /* the delta, and the program's folder; */
    int before;                 /* or the old one, if it was made here, or -1 */
    long size;                  /* of the file */
    long old, new;              /* the sizes of both, */
    char old_sum[65], sum[65];
    char *table, *end;
    long data;                  /* where the pieces' frames begin */
    long largest_new, largest_old, largest_packed;
    int open;                   /* the file that is being read, */
    const char *name;           /* its name in the table, */
    size_t length;
} Delta;

typedef struct Piece {
    char kind;
    long new, packed, offset, length, at;
    const char *name;           /* (not ended by a 0) or null */
    size_t name_length;
} Piece;

/* A number and the character after it; or false. */
static bool take(char **text, char end, long *number)
{
    char *p = *text;
    long n = 0;
    while (isdigit((unsigned char)*p) && p - *text < 16) n = n * 10 + (*p++ - '0');
    if (p == *text || *p != end) return false;
    *text = p + 1;
    *number = n;
    return true;
}

static bool take_word(char **text, const char *word)
{
    size_t length = strlen(word);
    if (strncmp(*text, word, length)) return false;
    *text += length;
    return true;
}

static bool take_sum(char **text, char sum[65])
{
    if (strspn(*text, "0123456789abcdef") != 64 || (*text)[64] != '\n') return false;
    memcpy(sum, *text, 64);
    sum[64] = 0;
    *text += 65;
    return true;
}

static bool read_at(int file, void *to, long size, long at)
{
    for (long done = 0; done < size;) {
        ssize_t got = pread(file, (char *)to + done, (size_t)(size - done), at + done);
        if (got < 0 && errno == EINTR && !told_to_stop) continue;
        if (got <= 0) return false;
        done += got;
    }
    return true;
}

static bool write_all(int file, const char *from, long size)
{
    while (size) {
        ssize_t put_ = write(file, from, (size_t)size);
        if (put_ < 0 && errno == EINTR && !told_to_stop) continue;
        if (put_ <= 0) return false;
        from += put_, size -= put_;
    }
    return true;
}

/* A path inside the folder, without anything in it that could lead elsewhere. */
static bool is_inside(const char *name, size_t length)
{
    if (!length || length >= PATH_MAX) return false;
    for (size_t i = 0; i < length; i++)
        if ((unsigned char)name[i] < 32 || name[i] == 127) return false;
    for (const char *part = name, *end = name + length; part <= end;) {
        const char *slash = memchr(part, '/', (size_t)(end - part));
        size_t size = (size_t)((slash ? slash : end) - part);
        if (!size || (size == 1 && *part == '.') || (size == 2 && !memcmp(part, "..", 2))) return false;
        if (!slash) break;
        part = slash + 1;
    }
    return true;
}

/* A line of the table (the table ends with a 0). */
static bool take_piece(const Delta *d, char **text, Piece *p)
{
    *p = (Piece){.kind = **text};
    if ((p->kind != 'd' && p->kind != 'c' && p->kind != 'p') || (*text)[1] != ' ') return false;
    *text += 2;
    if (!take(text, ' ', &p->new) || p->new < 1 || p->new > NEW_BYTES) return false;
    if (p->kind != 'c' && (!take(text, p->kind == 'd' ? '\n' : ' ', &p->packed) || p->packed < 1 || p->packed > (long)ZSTD_COMPRESSBOUND((size_t)p->new))) return false;
    if (p->kind == 'd') return true;
    if (!take(text, ' ', &p->offset)) return false;
    p->length = p->new;
    if (p->kind == 'p' && !take(text, ' ', &p->length)) return false;
    if (p->length < 1 || p->length > OLD_BYTES || p->offset > d->old || p->length > d->old - p->offset) return false;
    if (take_word(text, "-\n")) return true;
    if (!take(text, ' ', &p->at)) return false;
    p->name = *text;
    p->name_length = strcspn(p->name, "\n");
    *text += p->name_length;
    return *(*text)++ == '\n' && is_inside(p->name, p->name_length);
}

/* The head and the table, and whether all the pieces are as they must be. The table is to be freed. */
static bool read_delta(const Work *w, Delta *d, const Step *step)
{
    char head[1024], tag[2 * TAG + 32], *at = head;
    long size, packed;
    struct stat s;
    if (fstat(d->file, &s)) return FAIL(w, "it can't be read: %s", strerror(errno));
    d->size = s.st_size;
    long length = d->size < (long)sizeof head - 1 ? d->size : (long)sizeof head - 1;
    if (!read_at(d->file, head, length, 0)) return FAIL(w, "it can't be read");
    head[length] = 0;
    put(tag, sizeof tag, "from %s\nto %s\n", step->from, step->to);
    if (!take_word(&at, "pogue-delta 1\n") || !take_word(&at, tag)) return FAIL(w, "it is for other releases");
    if (!take_word(&at, "old ") || !take(&at, ' ', &d->old) || !take_sum(&at, d->old_sum) || !take_word(&at, "new ") || !take(&at, ' ', &d->new) || !take_sum(&at, d->sum) ||
        !take_word(&at, "table ") || !take(&at, ' ', &size) || !take(&at, '\n', &packed) || !take_word(&at, "\n"))
        return FAIL(w, "its head is wrong");
    d->data = at - head;
    if (d->new < 1 || d->new > CONTENTS || size < 1 || size > TABLE || packed < 1 || packed > d->size - d->data) return FAIL(w, "its sizes are wrong");

    char *frame = malloc((size_t)packed);
    d->table = malloc((size_t)size + 1);
    bool good = frame && d->table && read_at(d->file, frame, packed, d->data) && ZSTD_findFrameCompressedSize(frame, (size_t)packed) == (size_t)packed &&
        ZSTD_decompress(d->table, (size_t)size, frame, (size_t)packed) == (size_t)size;
    free(frame);
    if (!good) return FAIL(w, "its table can't be read");
    d->end = d->table + size;
    *d->end = 0;
    d->data += packed;
    long new = 0, data = d->size - d->data;
    for (at = d->table; at < d->end;) {
        Piece p;
        if (!take_piece(d, &at, &p) || p.new > d->new - new || p.packed > data) return FAIL(w, "its table is wrong");
        new += p.new, data -= p.packed;
        if (p.new > d->largest_new) d->largest_new = p.new;
        if (p.length > d->largest_old) d->largest_old = p.length;
        if (p.packed > d->largest_packed) d->largest_packed = p.packed;
    }
    return (new == d->new && !data) || FAIL(w, "its table doesn't add up");
}

/* A file of the program's folder. No link is followed, whatever the folder has become. */
static int open_inside(int folder, const char *name, size_t length)
{
    char path[PATH_MAX], *rest = path, *part;
    memcpy(path, name, length);
    path[length] = 0;
    int in = folder, file = -1;
    while ((part = strsep(&rest, "/"))) {
        file = openat(in, part, O_RDONLY | O_NOFOLLOW | O_CLOEXEC | (rest ? O_DIRECTORY : O_NONBLOCK));
        if (in != folder) close(in);
        if (file < 0) return -1;
        in = file;
    }
    struct stat s;
    if (!fstat(file, &s) && S_ISREG(s.st_mode)) return file;
    close(file);
    return -1;
}

/* A piece's old bytes. */
static bool read_old(Delta *d, const Piece *p, char *to)
{
    if (d->before >= 0) return read_at(d->before, to, p->length, p->offset);
    if (!p->name) return false;
    if (d->open < 0 || d->length != p->name_length || memcmp(d->name, p->name, d->length)) {
        if (d->open >= 0) close(d->open);
        d->open = open_inside(d->folder, p->name, p->name_length);
        d->name = p->name;
        d->length = p->name_length;
    }
    return d->open >= 0 && read_at(d->open, to, p->length, p->at);
}

/* The new one, written to `to`. */
static bool make(const Work *w, Delta *d, int to)
{
    char *old = malloc((size_t)d->largest_old + 1), *packed = malloc((size_t)d->largest_packed + 1), *new = malloc((size_t)d->largest_new);
    ZSTD_DCtx *zstd = ZSTD_createDCtx();
    bool good = old && packed && new && zstd;
    if (!good) say(w, "there isn't enough memory");
    long data = d->data;
    for (char *at = d->table; good && at < d->end;) {
        Piece p;
        good = !told_to_stop && take_piece(d, &at, &p);
        if (good && p.length && !read_old(d, &p, old)) {
            good = p.name ? FAIL(w, "%.*s isn't as it was in the release", p.name_length < 200 ? (int)p.name_length : 200, p.name) : FAIL(w, "it needs the archive of the release before");
            break;
        }
        if (good && p.kind != 'c') {
            good = read_at(d->file, packed, p.packed, data) && ZSTD_findFrameCompressedSize(packed, (size_t)p.packed) == (size_t)p.packed &&
                (p.kind == 'd' || !ZSTD_isError(ZSTD_DCtx_refPrefix(zstd, old, (size_t)p.length))) &&
                ZSTD_decompressDCtx(zstd, new, (size_t)p.new, packed, (size_t)p.packed) == (size_t)p.new;
            if (!good) say(w, "a piece of it is damaged, or a file here isn't as it was in the release");
        }
        data += p.packed;
        if (good && !write_all(to, p.kind == 'c' ? old : new, p.new)) good = FAIL(w, "what it makes can't be written: %s", strerror(errno));
    }
    ZSTD_freeDCtx(zstd);
    free(old), free(packed), free(new);
    return good;
}

/* One step: `archive` is made with the file `delta`, from `before` if there is one, or from the program's folder. */
static bool apply(const Work *w, const Step *step, const char *delta, const char *before, const char *archive, char sum[65], long *size)
{
    Delta d = {.before = -1, .folder = -1, .open = -1};
    d.file = open(delta, O_RDONLY | O_CLOEXEC);
    int to = open(archive, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0600);
    bool good = d.file >= 0 && to >= 0 && (before ? (d.before = open(before, O_RDONLY | O_CLOEXEC)) : (d.folder = open(w->folder, O_RDONLY | O_DIRECTORY | O_CLOEXEC))) >= 0;
    if (!good) say(w, "a file can't be opened: %s", strerror(errno));
    good = good && read_delta(w, &d, step);
    if (good && before && (d.old != *size || strcmp(d.old_sum, sum))) good = FAIL(w, "it isn't for what the one before makes");
    good = good && make(w, &d, to);
    free(d.table);
    if (d.file >= 0) close(d.file);
    if (d.before >= 0) close(d.before);
    if (d.folder >= 0) close(d.folder);
    if (d.open >= 0) close(d.open);
    if (to >= 0 && close(to) && good) good = FAIL(w, "what it makes can't be written: %s", strerror(errno));
    if (good && !has_sum(archive, d.sum)) good = FAIL(w, "a file here isn't as it was in the release, or it is damaged");
    memcpy(sum, d.sum, 65);
    *size = d.new;
    return good;
}

/* The release's delta in its list of checksums: the one from `own`, or else from the newest one before it. */
static bool find_step(const char *list, const char *stem, const char *own, Step *step)
{
    char line[1024], name[512], sum[65];
    size_t length = strlen(stem);
    FILE *f = fopen(list, "re");
    step->from[0] = 0;
    while (f && fgets(line, sizeof line, f)) {
        if (sscanf(line, "%64[0-9a-f] %511[^\r\n]", sum, name) != 2 || strlen(sum) != 64) continue;
        char *from = name + strspn(name, " *"), *end;
        if (strncmp(from, stem, length) || strncmp(from += length, ".from-", 6) || !ends_with(from += 6, ".delta")) continue;
        end = from + strlen(from) - strlen(".delta");
        *end = 0;
        if (!is_tag(from) || number(from) >= number(step->to) || number(from) < number(own)) continue;
        if (step->from[0] && (!strcmp(step->from, own) || (strcmp(from, own) && number(from) <= number(step->from)))) continue;
        put(step->from, TAG, "%s", from);
        memcpy(step->sum, sum, 65);
    }
    if (f) fclose(f);
    return step->from[0];
}

/* ---- the signed list */

/* Pogue's signed list says which files are releases: what GitHub has is only taken when it is the file named there. It is the text
 * that Pogue goes by too: a first line, lines with signatures, an empty line, and what is signed. */
#define SIGNED "https://raw.githubusercontent.com/geoffwoollams/pogue-data/main/signed.txt"
#define SIGNED_SECOND "https://raw.githubusercontent.com/geoffwoollams/pogue/main/backup/signed.txt"    /* the second copy */
#define SIGNED_FIRST "pogue-signed-list 1\n"
#define SIGNED_AS "pogue signed list 1\n"
#define SIGNED_BYTES (16L << 20)
static const char *const signers[] = {
    "1f70c508d0e87ffb744df37ac8182f16de3388d2a42ab447326e86aeeb5f70cd",
    "83b247bf334045e64d8156fb48e6a9b3a5422c9d952c3d7d0b44224804f5a69b",
#ifdef POGUE_UPDATE_TEST_KEY
    POGUE_UPDATE_TEST_KEY,      /* (only in what tests/update.py builds: everybody has that key) */
#endif
};

static bool unhex(const char *text, unsigned char *to, size_t count)
{
    for (size_t i = 0; i < 2 * count; i++) {
        const char *digit = text[i] ? strchr("0123456789abcdef", text[i]) : NULL;
        if (!digit) return false;
        to[i / 2] = (unsigned char)(to[i / 2] << 4 | (digit - "0123456789abcdef"));
    }
    return true;
}

/* What the signed list in this file says, if one of the keys signed it: to be freed. Null for anything else. */
static char *read_signed(const char *file)
{
    struct stat s;
    char *text = NULL, *signatures[8];
    unsigned char *signed_ = NULL, *said = NULL, key[32];
    size_t count = 0, first = strlen(SIGNED_FIRST), as = strlen(SIGNED_AS);
    bool good = false;
    int f = open(file, O_RDONLY | O_CLOEXEC);
    if (f >= 0 && !fstat(f, &s) && s.st_size > 0 && s.st_size <= SIGNED_BYTES && (text = malloc((size_t)s.st_size + 1)) && read_at(f, text, s.st_size, 0)) {
        text[s.st_size] = 0;
        char *at = text + first;
        bool whole = strlen(text) == (size_t)s.st_size && !strncmp(text, SIGNED_FIRST, first);
        while (whole && !strncmp(at, "signature ", 10)) {
            char *end = strchr(at, '\n');
            if (!end) whole = false;
            else if (end - at == 10 + 128 && count < sizeof signatures / sizeof *signatures) signatures[count++] = at + 10;
            if (end) at = end + 1;
        }
        size_t length = whole && *at == '\n' ? strlen(++at) : 0;
        /* (one of a later kind is for a later updater) */
        if (length && !strncmp(at, "{\"format\":1,", 12) && (signed_ = malloc(64 + as + length)) && (said = malloc(64 + as + length))) {
            memcpy(signed_ + 64, SIGNED_AS, as);
            memcpy(signed_ + 64 + as, at, length);
            for (size_t i = 0; !good && i < count; i++) {
                if (!unhex(signatures[i], signed_, 64)) continue;
                for (size_t k = 0; !good && k < sizeof signers / sizeof *signers; k++) {
                    unsigned long long told;
                    good = unhex(signers[k], key, 32) && !crypto_sign_open(said, &told, signed_, 64 + as + length, key);
                }
            }
            if (good) memmove(text, at, length + 1);
        }
    }
    if (f >= 0) close(f);
    free(signed_), free(said);
    if (!good) free(text), text = NULL;
    return text;
}

/* The signed list from the first of the two places that gives one, by way of the file `to`: to be freed. Null if neither does, and why
 * is said then. The second place is asked when the first can't be reached, answers with an error or sends what no key signed. */
static char *get_signed(const Work *w, const char *to)
{
    char why[WHY] = "", *signed_ = NULL;
    Work first = *w;
    first.quiet = why;  /* (there is another way: it is given up early, and said only if that fails too) */
    bool came = false, got = false;
    for (int i = 0; !signed_ && !told_to_stop && i < 2; i++) {
        got = fetch(i ? w : &first, i ? SIGNED_SECOND : SIGNED, to, SIGNED_BYTES, false, NULL, NULL);
        if (got) came = true, signed_ = read_signed(to);
        unlink(to);
    }
    if (!signed_ && !told_to_stop) {
        if (!got && why[0]) say(w, "%s", why);
        if (came) say(w, "Pogue's signed list can't be read, so nothing was changed: try again later");
    }
    return signed_;
}

/* Where the line of a list begins that this is in: in the signed text a line ends with \n, written as those two characters. */
static const char *line_of(const char *list, const char *at)
{
    for (;;) {
        while (at > list && at[-1] != '\\' && at[-1] != '"') at--;
        if (at == list || at[-1] == '"') return at;
        /* (other things are written with a \ too, and a \ itself with two) */
        const char *first = at - 1;
        while (first > list && first[-1] == '\\') first--;
        if ((at - first) % 2 && *at == 'n') return at + 1;
        at = first;
    }
}

static bool ends_line(const char *at) { return *at == '"' || (at[0] == '\\' && at[1] == 'n'); }

/* The checksum of this release's file as the signed list has it: in a line of a list of downloads (NAME TAG SUM POGUE ADDRESS...), or as
 * one of its files. False: it doesn't name it. */
static bool signed_sum(const char *list, const PogueUpdate *u, const char *tag, const char *file, char sum[65])
{
    char word[2 * TAG], url[URL], entry[256];
    if (!put(word, sizeof word, " %s ", tag) || !put(url, sizeof url, " " OWNER "%s/releases/download/%s/%s", u->name, tag, file) ||
        !put(entry, sizeof entry, "{\"name\":\"%s\",\"version\":\"%s\",\"arch\":\"" ARCH "\",\"sha256\":\"", u->name, tag)) return false;
    size_t length = strlen(url);
    const char *found = strstr(list, entry);
    if (found && strspn(found += strlen(entry), "0123456789abcdef") == 64 && found[64] == '"') return memcpy(sum, found, 64), sum[64] = 0, true;
    for (const char *at = list; (at = strstr(at, word)); at++) {
        const char *line = line_of(list, at), *said = at + strlen(word), *end = at + strcspn(at, "\\\"");
        if (!ends_line(end)) continue;
        if (*line == '#' || memchr(line, ' ', (size_t)(at - line)) || strspn(said, "0123456789abcdef") != 64 || said[64] != ' ') continue;
        for (const char *from = said + 64; (from = strstr(from, url)) && from < end; from++)
            if (from + length == end || from[length] == ' ') return memcpy(sum, said, 64), sum[64] = 0, true;
    }
    return false;
}

/* The checksum of what is in the .xz with this one, by a line "#contents SUM SUM" of a list in the signed one, or by the signed one's own
 * entry for the file. False if there is none, or two that differ. */
static bool contents(const char *list, const char sum[65], char inside[65])
{
    char word[128];
    inside[0] = 0;
    put(word, sizeof word, "\"sha256\":\"%s\",\"size\":", sum);
    for (const char *at = list; (at = strstr(at, word)); at++) {
        const char *said = at + strlen(word);
        said += strspn(said, "0123456789");
        if (strncmp(said, ",\"contents\":\"", 13) || strspn(said += 13, "0123456789abcdef") != 64 || said[64] != '"') continue;
        if (inside[0] && strncmp(inside, said, 64)) return false;
        memcpy(inside, said, 64), inside[64] = 0;
    }
    put(word, sizeof word, "#contents %s ", sum);
    for (const char *at = list; (at = strstr(at, word)); at++) {
        const char *said = at + strlen(word);
        if (line_of(list, at) != at || strspn(said, "0123456789abcdef") != 64 || !ends_line(said + 64)) continue;
        if (inside[0] && strncmp(inside, said, 64)) return false;
        memcpy(inside, said, 64), inside[64] = 0;
    }
    return inside[0];
}

/* The steps from the release that is here to the newest, the last one first: how many, or 0. In `sum` is the checksum of the newest
 * one's archive, and then of that unpacked by xz. */
static int find_steps(const Work *w, const PogueUpdate *u, const char *tag, const char *signed_, char sum[65], Step *steps)
{
    char url[URL], list[PATH_MAX], stem[256], same[65];
    memcpy(same, sum, 65);
    if (!contents(signed_, same, sum)) return 0;
    if (!is_tag(u->version) || !put(list, sizeof list, "%s/sums", w->beside)) return 0;
    put(stem, sizeof stem, "%s-" ARCH, u->name);
    for (int i = 0; i < STEPS; i++) {
        put(steps[i].to, TAG, "%s", i ? steps[i - 1].from : tag);
        put(url, sizeof url, OWNER "%s/releases/download/%s/" SUMS, u->name, steps[i].to);
        if (!fetch(w, url, list, 65536, false, NULL, NULL)) return 0;
        if (!find_step(list, stem, u->version, &steps[i])) return 0;
        if (!strcmp(steps[i].from, u->version)) return i + 1;
    }
    return 0;
}

/* The new release, made of the one that is here and what changed since, in `new`: far less to download. False if that can't be done,
 * for whatever reason: then nothing of it is left, and all of the release is to be downloaded. */
static bool get_changes(const Work *loud, const PogueUpdate *u, const char *tag, const char *file, const char *signed_, const char *sum)
{
    char why[WHY] = "", url[URL], delta[PATH_MAX], archive[PATH_MAX], before[PATH_MAX], new[PATH_MAX], last[65], made[65];
    Work quiet = *loud, *w = &quiet;
    Step steps[STEPS];
    long full, all = 0, size = 0;
    quiet.quiet = why;
    if (!put(delta, sizeof delta, "%s/delta", w->beside) || !put(archive, sizeof archive, "%s/archive", w->beside) || !put(before, sizeof before, "%s/before", w->beside) ||
        !put(new, sizeof new, "%s/new", w->beside)) return false;
    memcpy(last, sum, 65);
    quiet.before = milliseconds() + PATIENCE * 1000;
    int count = find_steps(w, u, tag, signed_, last, steps);
    if (!count) {
        if (is_late(w) && !told_to_stop) say(loud, "GitHub doesn't say what changed since %s, so all of %s is downloaded", u->version, tag);
        return false;
    }
    put(url, sizeof url, OWNER "%s/releases/download/%s/%s", u->name, tag, file);
    bool good = fetch(w, url, NULL, 0, false, NULL, &full);
    for (int i = 0; good && i < count; i++) {
        put(url, sizeof url, OWNER "%s/releases/download/%s/%s-" ARCH ".from-%s.delta", u->name, steps[i].to, u->name, steps[i].from);
        good = fetch(w, url, NULL, 0, false, NULL, &steps[i].size) && steps[i].size < LARGEST;
        all += steps[i].size;
        if (good && all > full / 2) return false;
    }
    quiet.before = 0;
    if (good) say(loud, "downloading what changed from %s to %s", u->version, tag);
    for (int i = count - 1; good && i >= 0; i--) {
        put(url, sizeof url, OWNER "%s/releases/download/%s/%s-" ARCH ".from-%s.delta", u->name, steps[i].to, u->name, steps[i].from);
        good = fetch(w, url, delta, steps[i].size, isatty(2), NULL, NULL) && (has_sum(delta, steps[i].sum) || FAIL(w, "the download is damaged")) &&
            (i == count - 1 || !rename(archive, before)) && apply(w, &steps[i], delta, i == count - 1 ? NULL : before, archive, made, &size);
        unlink(delta), unlink(before);
    }
    if (good && strcmp(made, last)) good = FAIL(w, "it doesn't make %s", tag);
    if (good) good = unpack(w, archive, new, tag, false);
    if (good) return true;
    unlink(archive);
    delete_all(new);
    if (!told_to_stop) say(loud, "what changed since %s can't be used, so all of %s is downloaded (%s)", u->version, tag, why);
    return false;
}

/* ---- the update */

/* .FOLDER.update, empty but for the lock, which only one has. */
static bool begin(Work *w)
{
    char path[PATH_MAX];
    if (!put(path, sizeof path, "%s/lock", w->beside)) return FAIL(w, "the path of %s is too long", w->folder);
    for (int i = 0; i < 20; i++) {
        struct stat s, locked;
        if (mkdir(w->beside, 0700) && errno != EEXIST) return FAIL(w, "%s can't be written to: %s", w->parent, strerror(errno));
        if (lstat(w->beside, &s)) continue;
        if (!S_ISDIR(s.st_mode) || s.st_uid != geteuid()) return FAIL(w, "%s is in the way: move it away first", w->beside);
        w->lock = open(path, O_RDWR | O_CREAT | O_CLOEXEC | O_NOFOLLOW, 0600);
        if (w->lock < 0 && errno == ENOENT) continue;
        if (w->lock < 0) return FAIL(w, "%s can't be written to: %s", w->beside, strerror(errno));
        if (flock(w->lock, LOCK_EX | LOCK_NB)) {
            int error = errno;
            close(w->lock);
            return error == EWOULDBLOCK ? FAIL(w, "another update is at work: let it finish first") : FAIL(w, "%s can't be locked: %s", path, strerror(error));
        }
        /* (the one before may have deleted it just now) */
        if (!fstat(w->lock, &locked) && !stat(path, &s) && s.st_dev == locked.st_dev && s.st_ino == locked.st_ino) {
            static const char *const files[] = {"sums", "signed", "delta", "archive", "before"};
            for (size_t f = 0; f < sizeof files / sizeof *files; f++)
                if (put(path, sizeof path, "%s/%s", w->beside, files[f])) unlink(path);
            put(path, sizeof path, "%s/new", w->beside);
            return delete_all(path) || FAIL(w, "%s can't be deleted: delete it yourself", path);
        }
        close(w->lock);
    }
    return FAIL(w, "another update is at work: let it finish first");
}

/* The release in `new`, checked, and seen to run here. Where it is goes into `top`. */
static bool get(const Work *w, const PogueUpdate *u, const char *program, const char *tag, char *top)
{
    char url[URL], file[256], list[PATH_MAX], archive[PATH_MAX], new[PATH_MAX], sum[65], said[256];
    if (!put(list, sizeof list, "%s/signed", w->beside) || !put(archive, sizeof archive, "%s/archive", w->beside) || !put(new, sizeof new, "%s/new", w->beside)) return false;
    put(file, sizeof file, "%s-" ARCH ".tar.xz", u->name);
    char *signed_ = get_signed(w, list);
    if (!signed_) return false;
    bool named = signed_sum(signed_, u, tag, file, sum), changed = named && get_changes(w, u, tag, file, signed_, sum);
    free(signed_);
    if (!named) return FAIL(w, "%s is out, but Pogue's signed list doesn't name its %s yet, so nothing was changed: try again later", tag, file);

    if (!changed) {
        if (told_to_stop) return false;
        say(w, "downloading %s", tag);
        put(url, sizeof url, OWNER "%s/releases/download/%s/%s", u->name, tag, file);
        if (!fetch(w, url, archive, LARGEST, isatty(2), NULL, NULL)) return false;
        if (!has_sum(archive, sum)) return told_to_stop ? false : FAIL(w, "the download is damaged, so nothing was changed: try again later");
        if (!unpack(w, archive, new, tag, true)) return false;
    }

    /* The program is at the top, or in the one folder there. */
    char path[PATH_MAX];
    struct stat s;
    put(top, PATH_MAX, "%s", new);
    if (put(path, sizeof path, "%s/%s", top, program) && lstat(path, &s)) {
        DIR *d = opendir(new);
        for (struct dirent *e; d && (e = readdir(d));)
            if (e->d_name[0] != '.' && !put(top, PATH_MAX, "%s/%s", new, e->d_name)) break;
        if (d) closedir(d);
    }
    Walk found = {.top = top};
    if (!put(path, sizeof path, "%s/%s", top, program) || lstat(path, &s) || !S_ISREG(s.st_mode)) return FAIL(w, "%s has no %s in it, so nothing was changed", tag, program);
    if (!walk(&found, "", 0, is_plain)) return FAIL(w, "%s has something in it that doesn't belong there, so nothing was changed: %s", tag, found.found);

    /* This also tells one for another processor, or for a newer system. */
    if (RUN(WITH(.said = said, .size = sizeof said, .quiet = true, .seconds = 60), path, (char *)(u->ask ? u->ask : "version")))
        return told_to_stop ? false : FAIL(w, "%s doesn't run on this computer, so nothing was changed", tag);
    bool right = false;
    for (char *rest = said, *word; !right && (word = strsep(&rest, " \r\n"));) right = !strcmp(word, tag);
    return right || FAIL(w, "what was downloaded isn't %s, so nothing was changed", tag);
}

/* The two folders change places. */
static bool swap(const Work *w, const char *new)
{
    struct stat s;
    int d = open(new, O_RDONLY | O_DIRECTORY | O_CLOEXEC);
    /* (all of it is on the disk first) */
    bool good = !stat(w->folder, &s) && !chmod(new, s.st_mode & 07777) && d >= 0 && !syncfs(d);
    if (d >= 0) close(d);
    if (good && syscall(SYS_renameat2, AT_FDCWD, new, AT_FDCWD, w->folder, RENAME_EXCHANGE)) {
        good = false;
        /* (some file systems, NFS among them, can't do it in one step) */
        char old[PATH_MAX];
        if ((errno == EINVAL || errno == ENOSYS) && put(old, sizeof old, "%s/old", w->beside) && !rename(w->folder, old)) {
            good = !rename(new, w->folder);
            int error = errno;
            if (!good && rename(old, w->folder)) return FAIL(w, "%s is in %s now: move it back", w->folder, old);
            errno = error;
        }
    }
    if (!good) return FAIL(w, "%s can't be replaced: %s", w->folder, strerror(errno));
    if ((d = open(w->parent, O_RDONLY | O_DIRECTORY | O_CLOEXEC)) >= 0) fsync(d), close(d);
    return true;
}

static bool replace(const Work *w, const PogueUpdate *u, const char *program, const char *tag)
{
    char new[PATH_MAX], own[PATH_MAX], here[PATH_MAX];
    if (!get(w, u, program, tag, new)) return false;
    char *listed = u->list ? read_list(w->folder, u->list) : NULL;
    Walk found = {.top = w->folder, .other = new, .listed = listed};
    bool ours = walk(&found, "", 0, is_ours);
    free(listed);
    if (!ours)
        return FAIL(w, "%s has something in it that didn't come with %s: %s. Nothing was changed. Move it out of there, then update again", w->folder, w->name, found.found);
    put(own, sizeof own, "%s/%s", w->folder, program);
    if (is_running(w, own)) return FAIL(w, "%s is running: close it first", w->name);
    size_t length = strlen(w->folder);
    bool inside = getcwd(here, sizeof here) && !strncmp(here, w->folder, length) && (!here[length] || here[length] == '/');

    sigset_t all, before;
    sigfillset(&all);
    sigprocmask(SIG_BLOCK, &all, &before);
    bool good = !told_to_stop && swap(w, new);
    /* One that was started since it was looked for runs from the old folder, which is deleted next: then that goes back.
     * The old one is where the new one was, or in old after a swap in two steps. */
    Work was = *w;
    char old[PATH_MAX];
    struct stat s;
    bool apart = good && lstat(new, &s) && errno == ENOENT;
    if (good && put(was.folder, sizeof was.folder, apart ? "%s/old" : "%s", apart ? w->beside : new) && put(old, sizeof old, "%s/%s", was.folder, program) && is_running(&was, old)) {
        good = false;
        if (apart ? rename(w->folder, new) || rename(was.folder, w->folder) : !swap(w, new)) say(w, "%s is in %s now: move it back", w->folder, was.folder);
        else say(w, "%s is running: close it first", w->name);
    }
    sigprocmask(SIG_SETMASK, &before, NULL);
    if (!good) return false;
    say(w, "%s: %s is now %s", own, u->version, tag);
    if (inside) say(w, "a terminal that is in that folder has to go into it again first: cd .");
    return true;
}

int pogue_update(const PogueUpdate *u)
{
    Work w = {.name = u->name, .lock = -1};
    const char *program = u->program ? u->program : u->name;
    char own[PATH_MAX], file[PATH_MAX], tag[TAG];
    struct stat s;
    ssize_t length = readlink("/proc/self/exe", own, sizeof own - 1);
    own[length > 0 ? length : 0] = 0;
    if (own[0] != '/' || lstat(own, &s)) return say(&w, "it can't be told where this program is"), 1;
    put(file, sizeof file, "/%s", program);
    size_t top = strlen(own) - (ends_with(own, file) ? strlen(file) : 0);
    snprintf(w.folder, sizeof w.folder, "%.*s", (int)top, own);
    char *base = strrchr(w.folder, '/');
    if (top != strlen(own) && base) snprintf(w.parent, sizeof w.parent, "%.*s", base == w.folder ? 1 : (int)(base - w.folder), w.folder);
    if (is_packaged(own)) return say(&w, "this one came with the system's packages, which update it"), 1;
    if (!w.parent[0]) return say(&w, "%s isn't as it was in the release, where it is %s in a folder of its own", own, program), 1;
    const char *owner = whose(&w);
    if (owner) return say(&w, "this one belongs to %s, which updates it", owner), 1;
    if (!put(w.beside, sizeof w.beside, "%s/.%s.update", w.parent, base + 1)) return say(&w, "the path of %s is too long", own), 1;
    static const char *const tools[] = {"tar", "xz", "sha256sum"};
    if (!have("curl") && !have("wget")) return say(&w, "curl is missing: install it first"), 1;
    for (int i = 0; i < 3; i++)
        if (!have(tools[i])) return say(&w, "%s is missing: install it first", tools[i]), 1;

    struct sigaction on = {.sa_handler = stop};
    sigaction(SIGINT, &on, NULL), sigaction(SIGTERM, &on, NULL), sigaction(SIGHUP, &on, NULL);
    char latest[URL];
    put(latest, sizeof latest, OWNER "%s/releases/latest", u->name);
    say(&w, "looking for the newest release");
    bool good = fetch(&w, latest, "/dev/null", 1 << 20, false, tag, NULL);
    if (good && number(tag) <= number(u->version)) return say(&w, "%s is up to date (%s)", own, u->version), 0;
    if (good && !geteuid() && !stat(w.folder, &s) && s.st_uid) good = FAIL(&w, "%s isn't root's: update it without sudo", w.folder);
    if (good && (access(w.folder, W_OK) || access(w.parent, W_OK)))
        good = FAIL(&w, "%s is out, but %s can't be written to: %s", tag, access(w.folder, W_OK) ? w.folder : w.parent, strerror(errno));
    if (good && is_running(&w, own)) good = FAIL(&w, "%s is running: close it first", w.name);
    if (good && (good = begin(&w))) {
        good = replace(&w, u, program, tag);
        /* (after a swap in two steps that went wrong the old one is in there) */
        struct stat there;
        if (!lstat(w.folder, &there) && !delete_all(w.beside)) say(&w, "%s can't be deleted: delete it yourself", w.beside);
        close(w.lock);
    }
    if (!good && told_to_stop) say(&w, "stopped: nothing was changed");
    return !good;
}
