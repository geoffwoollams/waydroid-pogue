/* LGPL-3.0-or-later. The folder is $XDG_RUNTIME_DIR/pogue-controllers. Each program that has something to say has one file there,
 * which it keeps locked for as long as it runs, so that a dead one's is known by its lock:
 *     pogue-controllers 1 12              the format's version, and the file's own, one more with each change
 *     start NAME                          the start of a game that the program is part of. No such line: one of its own
 *     takes any                           or `given`: it has the controllers it was given, and no others
 *     window 1 81234567890                in front or not, and when it last came there (CLOCK_MONOTONIC, in ns; 0: never).
 *                                         No such line: it has no window
 *     given /sys/devices/.../input7       a controller that is this one's: the device, or one above it
 *     waits 054c 0ce6 SERIAL PLACE        one that is unplugged, or was never seen (`-`: not known)
 *     end 12                              as in the first line: the file was read whole
 * Lines that aren't known are passed over. The files of one start count as one: what any of them was given all of them have, and the
 * start is in front when one of them is. */
#define _GNU_SOURCE
#include "pogue_controllers.h"

#include <ctype.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <pthread.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/file.h>
#include <sys/inotify.h>
#include <sys/stat.h>
#include <sys/timerfd.h>
#include <time.h>
#include <unistd.h>

#ifndef POGUE_CONTROLLERS_SYS
#define POGUE_CONTROLLERS_SYS "/sys"
#endif
#ifndef POGUE_CONTROLLERS_PROC
#define POGUE_CONTROLLERS_PROC "/proc"
#endif
#ifndef POGUE_CONTROLLERS_ALL
#define POGUE_CONTROLLERS_ALL 0xEFFFFFFCu   /* the number of the namespace that sees every process (Linux's PROC_PID_INIT_INO) */
#endif

#define MOST 32                    /* controllers */
#define KEY 512
#define NOTE 16384
#define NOTES 128
#define UNSURE_FOR 1000            /* ms that a program has to say that a controller is one it was given */
#define LET_GO 100                 /* ms in which the lock of a program that ended is gone: Linux tells of the file first */
#define LOOK_EVERY 2000            /* ms, where Linux doesn't tell of changes */
#define HOME_SHORT 700             /* ms that a press of the Xbox or PS button may last */
#define HOME_NEW 500               /* ms in which one may still be what switched the controller on */

/* What the system says of a controller, without opening it */
typedef struct Device {
    char path[128];                /* what the program calls it */
    char key[KEY];                 /* its place in /sys, which no other has until the computer is started again */
    char serial[64], socket[64];   /* empty: it has none, or it isn't known */
    unsigned vendor, product;      /* 0: not known */
} Device;

/* One that was given to this program */
typedef struct Given {
    char id[POGUE_CONTROLLERS_ID];
    unsigned vendor, product;
    bool known, plugged;           /* `device` is it, or was */
    Device device;
} Given;

/* Every controller seen since the start, also when it is unplugged now: its id waits for it */
typedef struct Known {
    Device device;
    char model[33], place[192];
    int number;                    /* of several alike, from 1; 0: it isn't known yet which it is */
    bool plugged;
} Known;

/* One that may be what another program waits for. Over: that one had its time to say so, or there was no doubt at first */
typedef struct Doubt {
    char key[KEY];
    int64_t since;
    bool over;
} Doubt;

/* What a program says */
typedef struct Note {
    char start[POGUE_CONTROLLERS_START];   /* empty: one of its own */
    bool given;
    int front;                     /* -1: it has no window */
    int64_t since;
    const char *text;
} Note;

struct PogueControllers {
    pthread_mutex_t lock;
    char folder[PATH_MAX - 128], name[64];
    char start[POGUE_CONTROLLERS_START];
    int note, news, timer, both;   /* both: tells of the news, and of the time to look again */
    bool unwritten;
    char *said;                    /* what is in the note, without its version */
    size_t written;
    uint64_t version;
    int64_t looked;
    int front;
    int64_t since;
    bool background;
    bool only;
    Given given[MOST];
    int givens;
    Known known[MOST];
    int knowns;
    Doubt doubts[MOST];
    int next_doubt;
    char *others;                  /* their notes, each with a 0 at its end */
    Note notes[NOTES];             /* the first is this program's own */
    int count;
    int64_t again;                 /* when to look at them again; 0: when told */
};

static int64_t now_ns(void)
{
    struct timespec t;

    clock_gettime(CLOCK_MONOTONIC, &t);
    return (int64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

/* ---- what a device is */

__attribute__((format(printf, 3, 4)))
static bool print(char *out, size_t size, const char *format, ...)
{
    va_list more;
    int n;

    va_start(more, format);
    n = vsnprintf(out, size, format, more);
    va_end(more);
    if (n >= 0 && (size_t)n < size) return true;
    *out = 0;
    return false;
}

/* The rest of the line of folder/file that starts with `name` */
static void line_of(const char *folder, const char *file, const char *name, char *out, size_t size)
{
    char path[PATH_MAX], line[512];
    size_t length = strlen(name);
    FILE *f;

    *out = 0;
    if (!print(path, sizeof(path), "%s/%s", folder, file) || !(f = fopen(path, "re"))) return;
    while (fgets(line, sizeof(line), f))
    {
        line[strcspn(line, "\n")] = 0;
        if (strncmp(line, name, length)) continue;
        print(out, size, "%s", line + length);
        break;
    }
    fclose(f);
}

static unsigned number_of(const char *folder, const char *file)
{
    char text[16];

    line_of(folder, file, "", text, sizeof(text));
    return (unsigned)strtoul(text, NULL, 16);
}

/* One word for a note, the same however it was written */
static void one_word(char *text)
{
    char *c;

    for (c = text; *c; c++) *c = isspace((unsigned char)*c) ? '_' : (char)tolower((unsigned char)*c);
}

/* As 1-2:1.0: the part of a USB device that is one controller, where several are on one receiver */
static bool is_socket(const char *name, size_t length)
{
    return length && isdigit((unsigned char)*name) && memchr(name, '-', length) && memchr(name, ':', length);
}

static void describe(const char *path, Device *d)
{
    const char *name = path && *path ? path : "unknown", *part, *next;
    char at[PATH_MAX], real[PATH_MAX], text[64], *end;
    unsigned bus;

    memset(d, 0, sizeof(*d));
    print(d->path, sizeof(d->path), "%s", name);
    if ((part = strrchr(name, '/'))) name = part + 1;
    if (!strncmp(name, "event", 5)) print(at, sizeof(at), "%s/class/input/%s/device", POGUE_CONTROLLERS_SYS, name);
    else if (!strncmp(name, "hidraw", 6)) print(at, sizeof(at), "%s/class/hidraw/%s/device", POGUE_CONTROLLERS_SYS, name);
    else if (is_socket(name, strlen(name))) print(at, sizeof(at), "%s/bus/usb/devices/%s", POGUE_CONTROLLERS_SYS, name);
    else *at = 0;
    if (!*at || !realpath(at, real) || strlen(real) >= KEY)
    {
        /* one that only its own library knows: at least the same in every program that has it from there */
        print(d->key, sizeof(d->key), "%s", d->path);
        for (end = d->key; *end; end++) if (isspace((unsigned char)*end)) *end = '_';
        return;
    }
    if (!strncmp(name, "event", 5))
    {
        d->vendor = number_of(real, "id/vendor"), d->product = number_of(real, "id/product");
        line_of(real, "uniq", "", d->serial, sizeof(d->serial));
    }
    else if (!strncmp(name, "hidraw", 6))
    {
        line_of(real, "uevent", "HID_ID=", text, sizeof(text));
        if (sscanf(text, "%x:%x:%x", &bus, &d->vendor, &d->product) != 3) d->vendor = d->product = 0;
        line_of(real, "uevent", "HID_UNIQ=", d->serial, sizeof(d->serial));
        /* Linux makes a second device beside a Steam Controller's or a Steam Deck's for programs that open it themselves */
        if (strcasestr(real, ":28DE:") && (end = strrchr(real, '/'))) *end = 0;
    }
    else
    {
        d->vendor = number_of(real, "../idVendor"), d->product = number_of(real, "../idProduct");
        line_of(real, "../serial", "", d->serial, sizeof(d->serial));
    }
    print(d->key, sizeof(d->key), "%s", real);
    if (!d->serial[strspn(d->serial, "0:-. ")]) *d->serial = 0;   /* it has none, and says 000000 */
    one_word(d->serial);
    for (part = real; part; part = next ? next + 1 : NULL)
    {
        next = strchr(part, '/');
        if (is_socket(part, next ? (size_t)(next - part) : strlen(part)))
            print(d->socket, sizeof(d->socket), "%.*s", next ? (int)(next - part) : 63, part);
    }
}

/* Whether two of these are one controller: one may be the whole of it, and the other what Linux made of that */
static bool same(const char *a, const char *b)
{
    size_t x = strlen(a), y = strlen(b), least = x < y ? x : y;

    if (!least || strncmp(a, b, least)) return false;
    return x == y || (x < y ? b : a)[least] == '/';
}

/* ---- the notes */

/* The next line of `*at` */
static bool next_line(const char **at, char *line, size_t size)
{
    size_t length = strcspn(*at, "\n");

    if (!**at) return false;
    if (length < size) memcpy(line, *at, length), line[length] = 0;
    else *line = 0;
    *at += length + ((*at)[length] == '\n');
    return true;
}

static void understand(Note *n, const char *text)
{
    char line[KEY + 64];
    long long since;

    memset(n, 0, sizeof(*n));
    n->text = text;
    n->front = -1;
    while (next_line(&text, line, sizeof(line)))
    {
        if (!strncmp(line, "start ", 6)) print(n->start, sizeof(n->start), "%s", line + 6);
        else if (!strcmp(line, "takes given")) n->given = true;
        else if (sscanf(line, "window %d %lld", &n->front, &since) == 2) n->since = since;
    }
}

static void add(char *text, size_t *length, const char *format, ...)
{
    va_list more;
    int n;

    va_start(more, format);
    n = vsnprintf(text + *length, NOTE - *length, format, more);
    va_end(more);
    /* (what there is no room for is left out, whole) */
    if (n > 0 && *length + (size_t)n < NOTE - 64) *length += (size_t)n;
    text[*length] = 0;
}

static void write_note(PogueControllers *c)
{
    char path[PATH_MAX], new[PATH_MAX], *text, *said;
    size_t length = 0, whole, head;
    int i, file = c->note;

    if (!(text = malloc(NOTE))) return;
    add(text, &length, "pogue-controllers 1 %llu\n", (unsigned long long)c->version + 1);
    head = length;
    if (*c->start) add(text, &length, "start %s\n", c->start);
    add(text, &length, "takes %s\n", c->only ? "given" : "any");
    if (c->front >= 0) add(text, &length, "window %d %lld\n", c->front, (long long)c->since);
    for (i = 0; c->only && i < c->givens; i++)
    {
        const Given *g = &c->given[i];

        if (g->known && g->plugged) add(text, &length, "given %s\n", g->device.key);
        else if (g->vendor)
            add(text, &length, "waits %04x %04x %s %s\n", g->vendor, g->product, g->known && *g->device.serial ? g->device.serial : "-",
                g->known && *g->device.socket ? g->device.socket : "-");
    }
    /* (writing wakes the others, and this program too) */
    if (!(said = strdup(text + head)) || (c->said && !strcmp(said, c->said)))
    {
        free(said);
        free(text);
        return;
    }
    free(c->said);
    c->said = said;
    understand(&c->notes[0], said);
    /* (one that only asks leaves nothing there) */
    if (!*c->folder || (file < 0 && c->front < 0 && !c->only))
    {
        free(text);
        return;
    }
    c->version++;
    c->unwritten = file < 0;
    length += (size_t)snprintf(text + length, NOTE - length, "end %llu\n", (unsigned long long)c->version);
    if (file < 0)
    {
        /* nobody looks at it before it is locked: one that isn't is taken for a dead program's */
        if (!print(new, sizeof(new), "%s/.%s", c->folder, c->name) || !print(path, sizeof(path), "%s/%s", c->folder, c->name) ||
            (file = open(new, O_RDWR | O_CREAT | O_EXCL | O_CLOEXEC, 0600)) < 0)
        {
            free(text);
            return;
        }
    }
    /* never shorter than it was, so that one write is all of the change */
    for (whole = length; whole < c->written; whole++) text[whole] = '\n';
    if (pwrite(file, text, whole, 0) != (ssize_t)whole) whole = 0;
    free(text);
    if (c->note < 0)
    {
        if (!whole || flock(file, LOCK_EX | LOCK_NB) || rename(new, path))
        {
            unlink(new);
            close(file);
            return;
        }
        c->note = file;
    }
    if (whole) c->written = whole;
    c->unwritten = !whole;
}

/* A note as it was written, or false: it is being changed, which is told of */
static bool whole_note(char *text, ssize_t length)
{
    unsigned long long first, last;
    char *end;

    if (length <= 0) return false;
    text[length] = 0;
    while (length && text[length - 1] == '\n') text[--length] = 0;
    if (sscanf(text, "pogue-controllers %*u %llu", &first) != 1 || !(end = strrchr(text, '\n'))) return false;
    return sscanf(end, "\nend %llu", &last) == 1 && first == last;
}

static void read_notes(PogueControllers *c)
{
    size_t length = 0, room = 0, begin[NOTES];
    char path[PATH_MAX], *all = NULL, *more;
    struct dirent *e;
    DIR *folder;
    int file, tries, count = 1, i;

    c->looked = now_ns();
    if (!*c->folder || !(folder = opendir(c->folder))) return;
    while ((e = readdir(folder)))
    {
        ssize_t n = 0;
        bool good = false;

        if (*e->d_name == '.' || !strcmp(e->d_name, c->name)) continue;
        if (!print(path, sizeof(path), "%s/%s", c->folder, e->d_name) || (file = open(path, O_RDONLY | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK)) < 0) continue;
        if (!flock(file, LOCK_SH | LOCK_NB))
        {
            unlink(path);          /* its program has ended */
            close(file);
            continue;
        }
        if (room - length < NOTE + 1)
        {
            if (!(more = realloc(all, room += 4 * (NOTE + 1))))
            {
                close(file);
                break;
            }
            all = more;
        }
        for (tries = 0; tries < 5 && !good; tries++)
        {
            n = pread(file, all + length, NOTE, 0);
            good = whole_note(all + length, n);
        }
        close(file);
        if (!good || count == NOTES) continue;
        begin[count++] = length;
        length += strlen(all + length) + 1;
    }
    closedir(folder);
    free(c->others);
    c->others = all;
    for (i = 1; i < count; i++) understand(&c->notes[i], all + begin[i]);
    c->count = count;
}

/* ---- the ids */

/* The vendor, the product and the number in an id, where it is one of SDL's */
static int read_id(const char *id, unsigned *vendor, unsigned *product)
{
    unsigned b[4];
    size_t length = strcspn(id, "#");
    const char *hash = id[length] ? id + length + 1 : NULL;
    int number = hash ? atoi(hash) : 1;

    *vendor = *product = 0;
    /* (without a vendor the name is there) */
    if (length == 32 && sscanf(id + 8, "%2x%2x", &b[0], &b[1]) == 2 && !strncmp(id + 12, "0000", 4) &&
        sscanf(id + 16, "%2x%2x", &b[2], &b[3]) == 2 && !strncmp(id + 20, "0000", 4))
        *vendor = b[1] << 8 | b[0], *product = b[3] << 8 | b[2];
    return number > 0 ? number : 1;
}

/* SDL's GUID of a device in /dev/input (SDL_CreateJoystickGUID) */
static void guid_of(const char *folder, char model[33])
{
    unsigned bus = number_of(folder, "id/bustype"), vendor = number_of(folder, "id/vendor");
    unsigned product = number_of(folder, "id/product"), version = number_of(folder, "id/version"), crc = 0;
    unsigned char guid[16] = {0};
    char name[256];
    size_t i;
    int bit;

    line_of(folder, "name", "", name, sizeof(name));
    for (i = 0; name[i]; i++)
        for (crc ^= (unsigned char)name[i], bit = 0; bit < 8; bit++) crc = crc & 1 ? crc >> 1 ^ 0xA001 : crc >> 1;
    guid[0] = bus & 255, guid[1] = bus >> 8 & 255, guid[2] = crc & 255, guid[3] = crc >> 8 & 255;
    if (vendor)
    {
        guid[4] = vendor & 255, guid[5] = vendor >> 8 & 255, guid[8] = product & 255, guid[9] = product >> 8 & 255;
        guid[12] = version & 255, guid[13] = version >> 8 & 255;
    }
    else memcpy(guid + 4, name, strnlen(name, 11));
    for (i = 0; i < 16; i++) snprintf(model + i * 2, 3, "%02x", guid[i]);
}

static bool look(const char *path, Known *k)
{
    char folder[PATH_MAX], phys[96];
    const char *name = strrchr(path, '/');

    memset(k, 0, sizeof(*k));
    describe(path, &k->device);
    if (k->device.key[0] != '/' || !print(folder, sizeof(folder), "%s/class/input/%s/device", POGUE_CONTROLLERS_SYS, name ? name + 1 : path)) return false;
    guid_of(folder, k->model);
    line_of(folder, "phys", "", phys, sizeof(phys));
    /* (several on one receiver say the same of where they are, but each has a part of its own) */
    print(k->place, sizeof(k->place), "%s %s", phys, k->device.socket);
    k->plugged = true;
    return true;
}

static bool alike(const Known *a, const Known *b)
{
    if (a->device.vendor && b->device.vendor) return a->device.vendor == b->device.vendor && a->device.product == b->device.product;
    return !strcmp(a->model, b->model);
}

/* An order that is the same in every program that looks now, and the consoles' own */
static int before(const void *x, const void *y)
{
    const Known *a = x, *b = y;
    int n;

    if ((n = strcmp(a->model, b->model)) || (n = strcmp(a->device.serial, b->device.serial))) return n;
    return strcmp(a->place, b->place);
}

/* Whether `k`, which is unplugged, could be `now` */
static bool could_be(const Known *k, const Known *now)
{
    return k->number && !k->plugged && alike(k, now) &&
           (!*k->device.serial || !*now->device.serial || !strcmp(k->device.serial, now->device.serial));
}

/* The one that is away and fits, if it is the only one. How well: 0 serial number and place, 1 serial number, 2 any */
static Known *only_one(PogueControllers *c, const Known *now, int how)
{
    Known *found = NULL;
    int i;

    for (i = 0; i < c->knowns; i++)
    {
        Known *k = &c->known[i];

        if (!could_be(k, now)) continue;
        if (how < 2 && strcmp(k->device.serial, now->device.serial)) continue;
        if (how == 0 && strcmp(k->place, now->place)) continue;
        if (how == 1 && !*now->device.serial) continue;
        if (found) return NULL;
        found = k;
    }
    return found;
}

static void come_back(Known *k, const Known *now)
{
    int number = k->number;

    *k = *now;
    k->number = number;
}

/* Gives a controller that was plugged in its number: the one it had, or the next of its kind. In another socket and without a
 * serial number it is the one that is away. When several are, any choice could give a player another's controller: it waits
 * until as many are back as are away, and they then have the order of before, as when a hub was moved. */
static void name_it(PogueControllers *c, const Known *now)
{
    Known *k, *away[MOST], *back[MOST];
    int i, j, aways = 0, backs = 0, most = 0, kept;

    if ((k = only_one(c, now, 0)) || (k = only_one(c, now, 1))) come_back(k, now);
    else
    {
        if (c->knowns == MOST)
        {
            for (i = kept = 0; i < c->knowns; i++) if (c->known[i].plugged) c->known[kept++] = c->known[i];
            if ((c->knowns = kept) == MOST) return;
        }
        for (i = 0; i < c->knowns; i++) aways += could_be(&c->known[i], now);
        for (i = 0; i < c->knowns; i++) if (alike(&c->known[i], now) && c->known[i].number > most) most = c->known[i].number;
        k = &c->known[c->knowns++];
        *k = *now;
        k->number = aways ? 0 : most + 1;
    }
    aways = 0;
    for (i = 0; i < c->knowns; i++)
    {
        k = &c->known[i];
        if (could_be(k, now)) away[aways++] = k;
        else if (!k->number && k->plugged && alike(k, now)) back[backs++] = k;
    }
    if (!backs || backs < aways) return;
    for (i = 0; i < aways; i++)
        for (j = i + 1; j < aways; j++) if (before(away[j], away[i]) < 0) k = away[i], away[i] = away[j], away[j] = k;
    for (i = 0; i < backs; i++)
        for (j = i + 1; j < backs; j++) if (before(back[j], back[i]) < 0) k = back[i], back[i] = back[j], back[j] = k;
    for (i = 0; i < c->knowns; i++) if (alike(&c->known[i], now) && c->known[i].number > most) most = c->known[i].number;
    for (i = 0; i < backs; i++) back[i]->number = i < aways ? away[i]->number : ++most;
    /* (what was known of those that were away is of no more use) */
    for (i = 0; i < aways; i++) away[i]->number = -1;
    for (i = kept = 0; i < c->knowns; i++) if (c->known[i].number >= 0) c->known[kept++] = c->known[i];
    c->knowns = kept;
}

static bool is_id(const Known *k, const char *id, bool exactly)
{
    char own[POGUE_CONTROLLERS_ID];
    unsigned vendor, product;
    int number;

    if (k->number <= 0) return false;
    if (k->number == 1) print(own, sizeof(own), "%s", k->model);
    else print(own, sizeof(own), "%s#%d", k->model, k->number);
    if (exactly) return !strcmp(own, id);
    number = read_id(id, &vendor, &product);
    return vendor && vendor == k->device.vendor && product == k->device.product && number == k->number;
}

/* ---- those this program was given */

static void own(PogueControllers *c, const Device *devices, int count)
{
    bool placed[MOST] = {false};
    int i, j, how;

    for (i = 0; i < c->givens; i++)
    {
        c->given[i].plugged = false;
        for (j = 0; j < count; j++)
            if (!placed[j] && c->given[i].known && !strcmp(c->given[i].device.key, devices[j].key))
            {
                c->given[i].plugged = placed[j] = true;
                break;
            }
    }
    /* new ones go where one like it is awaited: the same serial number, the same socket, one never seen, any of its kind */
    for (how = 0; how < 4; how++)
        for (j = 0; j < count; j++)
            for (i = 0; i < c->givens && !placed[j]; i++)
            {
                Given *g = &c->given[i];

                if (g->plugged || (g->vendor && devices[j].vendor && (g->vendor != devices[j].vendor || g->product != devices[j].product))) continue;
                if (how == 0 && !(g->known && *g->device.serial && !strcmp(g->device.serial, devices[j].serial))) continue;
                if (how == 1 && !(g->known && *g->device.socket && !strcmp(g->device.socket, devices[j].socket))) continue;
                if (how == 2 && g->known) continue;
                g->device = devices[j];
                g->known = g->plugged = placed[j] = true;
                if (devices[j].vendor) g->vendor = devices[j].vendor, g->product = devices[j].product;
            }
    for (j = 0; j < count; j++)
        if (!placed[j] && c->givens < MOST)
        {
            Given *g = &c->given[c->givens++];

            memset(g, 0, sizeof(*g));
            g->device = devices[j];
            g->known = g->plugged = true;
            g->vendor = devices[j].vendor, g->product = devices[j].product;
        }
    write_note(c);
}

/* By their ids, of those that are known here */
static void find_given(PogueControllers *c)
{
    Device *mine;
    int i, j, count = 0;

    if (!c->only) write_note(c);
    if (!c->only || !(mine = calloc(MOST, sizeof(*mine)))) return;
    for (i = 0; i < c->givens; i++)
    {
        Known *found = NULL;

        for (j = 0; j < c->knowns && !found; j++) if (is_id(&c->known[j], c->given[i].id, true)) found = &c->known[j];
        for (j = 0; j < c->knowns && !found; j++) if (is_id(&c->known[j], c->given[i].id, false)) found = &c->known[j];
        if (found && found->plugged) mine[count++] = found->device;
    }
    own(c, mine, count);
    free(mine);
}

/* ---- the rule */

/* Whether to wait for another program's word on this one. Not for one that was plainly nobody's when it was first asked about */
static bool in_doubt(PogueControllers *c, const char *key, bool maybe)
{
    Doubt *d = NULL;
    int i;

    for (i = 0; i < MOST && !d; i++) if (!strcmp(c->doubts[i].key, key)) d = &c->doubts[i];
    if (!d)
    {
        d = &c->doubts[c->next_doubt++ % MOST];
        print(d->key, sizeof(d->key), "%s", key);
        d->since = now_ns();
        d->over = !maybe;
    }
    if (now_ns() - d->since >= (int64_t)UNSURE_FOR * 1000000) d->over = true;
    return maybe && !d->over;
}

/* Whether the program that says this has been given the device ... */
static bool has_now(const Note *n, const Device *d)
{
    char line[KEY + 64];
    const char *at = n->text;

    while (next_line(&at, line, sizeof(line))) if (!strncmp(line, "given ", 6) && same(line + 6, d->key)) return true;
    return false;
}

/* ... or will have it, by its serial number. `maybe`: it waits for one like it */
static bool has(const Note *n, const Device *d, bool *maybe)
{
    char line[KEY + 64], serial[64], socket[64];
    const char *at = n->text;
    unsigned vendor, product;

    if (has_now(n, d)) return true;
    while (next_line(&at, line, sizeof(line)))
    {
        if (sscanf(line, "waits %x %x %63s %63s", &vendor, &product, serial, socket) != 4) continue;
        if (!d->vendor || vendor != d->vendor || product != d->product) continue;
        if (!strcmp(serial, "-") || !*d->serial) *maybe = true;
        else if (!strcmp(serial, d->serial)) return true;
    }
    return false;
}

/* `start` as pogue_controllers_ask has it */
static bool is_of(const PogueControllers *c, const Note *n, const char *start)
{
    if (!start) return n == c->notes || (*c->start && !strcmp(n->start, c->start));
    return *start && !strcmp(n->start, start);
}

/* Whether the start that this is a program of was given controllers, by the word of any of them */
static bool was_given(const PogueControllers *c, const Note *n)
{
    int i;

    for (i = 0; i < c->count; i++)
        if (c->notes[i].given && (&c->notes[i] == n || (*n->start && !strcmp(n->start, c->notes[i].start)))) return true;
    return false;
}

static PogueControllersAnswer answer(PogueControllers *c, const char *start, const Device *d)
{
    bool given = false, its = false, anothers = false, maybe = false;
    int64_t since = 0;
    int i, front = -1;

    for (i = 0; i < c->count; i++)
    {
        const Note *n = &c->notes[i];

        if (!is_of(c, n, start))
        {
            anothers |= has(n, d, &maybe);
            continue;
        }
        given |= n->given;
        its |= has_now(n, d);
        if (n->front > front) front = n->front;
        if (n->since > since) since = n->since;
    }
    if (given) return its ? POGUE_CONTROLLERS_YES : POGUE_CONTROLLERS_ELSEWHERE;
    /* (one that waits for it knows better which it is, and says so at once) */
    if (anothers || in_doubt(c, d->key, maybe)) return POGUE_CONTROLLERS_ELSEWHERE;
    /* one without a window has them, and so has each where none was ever in front */
    for (i = 0; !front && i < c->count; i++)
        if (!is_of(c, &c->notes[i], start) && c->notes[i].since > since && !was_given(c, &c->notes[i])) return POGUE_CONTROLLERS_AT_REST;
    return POGUE_CONTROLLERS_YES;
}

/* ---- for the program */

static void name_start(PogueControllers *c, const char *name)
{
    char *at;

    print(c->start, sizeof(c->start), "%s", name ? name : "");
    for (at = c->start; *at; at++) if (!isalnum((unsigned char)*at) && !strchr("._-", *at)) *at = '_';
}

PogueControllers *pogue_controllers_new(const char *runtime)
{
    PogueControllers *c = calloc(1, sizeof(*c));
    struct epoll_event in = {.events = EPOLLIN};
    struct stat info;

    if (!c) return NULL;
    pthread_mutex_init(&c->lock, NULL);
    c->note = c->news = c->timer = c->both = c->front = -1;
    c->count = 1;
    name_start(c, getenv("POGUE_START"));
    write_note(c);
    c->background = !getenv("POGUE_OVERLAY_LANGUAGE") || getenv("POGUE_CONTROLLERS");
    if (!runtime) runtime = getenv("XDG_RUNTIME_DIR");
    if (!runtime || *runtime != '/' || !print(c->folder, sizeof(c->folder), "%s/pogue-controllers", runtime)) return c;
    print(c->name, sizeof(c->name), "%d-%llx", (int)getpid(), (unsigned long long)now_ns());
    mkdir(c->folder, 0700);
    if (lstat(c->folder, &info) || !S_ISDIR(info.st_mode) || info.st_uid != geteuid())
    {
        *c->folder = 0;
        return c;
    }
    /* (Linux also tells of a file that is closed, however its program ended) */
    if ((c->news = inotify_init1(IN_CLOEXEC | IN_NONBLOCK)) >= 0 &&
        inotify_add_watch(c->news, c->folder, IN_MODIFY | IN_CLOSE_WRITE | IN_MOVED_TO | IN_DELETE | IN_ONLYDIR) < 0)
    {
        close(c->news);
        c->news = -1;
    }
    /* (a device that never pauses can't keep this one from being heard, nor what is only a matter of time) */
    if (c->news >= 0 && (c->timer = timerfd_create(CLOCK_MONOTONIC, TFD_CLOEXEC | TFD_NONBLOCK)) >= 0 && (c->both = epoll_create1(EPOLL_CLOEXEC)) >= 0 &&
        (epoll_ctl(c->both, EPOLL_CTL_ADD, c->news, &in) || epoll_ctl(c->both, EPOLL_CTL_ADD, c->timer, &in)))
    {
        close(c->both);
        c->both = -1;
    }
    read_notes(c);
    return c;
}

void pogue_controllers_start(PogueControllers *c, const char *name)
{
    if (!c) return;
    pthread_mutex_lock(&c->lock);
    name_start(c, name);
    write_note(c);
    pthread_mutex_unlock(&c->lock);
}

void pogue_controllers_free(PogueControllers *c)
{
    char path[PATH_MAX];

    if (!c) return;
    if (c->note >= 0 && print(path, sizeof(path), "%s/%s", c->folder, c->name)) unlink(path);
    if (c->note >= 0) close(c->note);
    if (c->news >= 0) close(c->news);
    if (c->timer >= 0) close(c->timer);
    if (c->both >= 0) close(c->both);
    pthread_mutex_destroy(&c->lock);
    free(c->others);
    free(c->said);
    free(c);
}

void pogue_controllers_window(PogueControllers *c, int front)
{
    if (!c) return;
    front = front < 0 ? -1 : front > 0;
    pthread_mutex_lock(&c->lock);
    if (c->front != front)
    {
        if ((c->front = front) == 1) c->since = now_ns();
        write_note(c);
    }
    pthread_mutex_unlock(&c->lock);
}

bool pogue_controllers_background(PogueControllers *c)
{
    return c && ((c->background && *c->folder && !c->unwritten) || c->only);
}

void pogue_controllers_give(PogueControllers *c, const char *const *ids, int count)
{
    int i;

    if (!c) return;
    pthread_mutex_lock(&c->lock);
    memset(c->given, 0, sizeof(c->given));
    c->givens = 0;
    c->only = ids != NULL;
    for (i = 0; ids && i < count && c->givens < MOST; i++)
    {
        Given *g = &c->given[c->givens];

        if (!ids[i] || !strcmp(ids[i], "keyboard") || !print(g->id, sizeof(g->id), "%s", ids[i])) continue;
        read_id(g->id, &g->vendor, &g->product);
        c->givens++;
    }
    if (c->knowns) find_given(c);
    else write_note(c);
    pthread_mutex_unlock(&c->lock);
}

void pogue_controllers_own(PogueControllers *c, const char *const *devices, int count)
{
    Device *mine;
    int i;

    if (!c || !(mine = calloc(MOST, sizeof(*mine)))) return;
    if (count > MOST) count = MOST;
    for (i = 0; i < count; i++) describe(devices[i], &mine[i]);
    pthread_mutex_lock(&c->lock);
    if (c->only) own(c, mine, count);
    pthread_mutex_unlock(&c->lock);
    free(mine);
}

void pogue_controllers_plugged(PogueControllers *c, const char *const *devices, int count)
{
    Known *now;
    int i, j, found = 0, kept;

    if (!c || !(now = calloc(MOST, sizeof(*now)))) return;
    for (i = 0; i < count && found < MOST; i++) found += look(devices[i], &now[found]);
    pthread_mutex_lock(&c->lock);
    for (i = 0; i < c->knowns; i++)
    {
        c->known[i].plugged = false;
        for (j = 0; j < found; j++)
            if (*now[j].model && !strcmp(c->known[i].device.key, now[j].device.key))
            {
                c->known[i].plugged = true;
                *now[j].model = 0;
            }
    }
    /* (one that went before it had a number was never known) */
    for (i = kept = 0; i < c->knowns; i++) if (c->known[i].plugged || c->known[i].number) c->known[kept++] = c->known[i];
    c->knowns = kept;
    qsort(now, (size_t)found, sizeof(*now), before);
    for (j = 0; j < found; j++) if (*now[j].model) name_it(c, &now[j]);
    find_given(c);
    pthread_mutex_unlock(&c->lock);
    free(now);
}

bool pogue_controllers_id(PogueControllers *c, const char *device, char id[POGUE_CONTROLLERS_ID])
{
    Device d;
    int i;

    *id = 0;
    if (!c) return false;
    describe(device, &d);
    pthread_mutex_lock(&c->lock);
    for (i = 0; i < c->knowns; i++)
    {
        const Known *k = &c->known[i];

        if (!k->plugged || k->number <= 0 || strcmp(k->device.key, d.key)) continue;
        if (k->number == 1) print(id, POGUE_CONTROLLERS_ID, "%s", k->model);
        else print(id, POGUE_CONTROLLERS_ID, "%s#%d", k->model, k->number);
        break;
    }
    pthread_mutex_unlock(&c->lock);
    return *id;
}

static int wait_for(PogueControllers *c)
{
    int64_t now = now_ns(), least = INT64_MAX, left;
    int i;

    if (c->both < 0 && *c->folder) least = c->looked + (int64_t)LOOK_EVERY * 1000000 - now;
    if (c->again && (left = c->again - now) < least) least = left;
    for (i = 0; i < MOST; i++)
        if (c->doubts[i].since && !c->doubts[i].over && (left = c->doubts[i].since + (int64_t)UNSURE_FOR * 1000000 - now) < least) least = left;
    return least == INT64_MAX ? -1 : least <= 0 ? 0 : (int)(least / 1000000) + 1;
}

/* The descriptor tells when that time has come */
static void set_timer(PogueControllers *c)
{
    struct itimerspec at = {0};
    int wait = wait_for(c);

    if (c->timer < 0) return;
    if (wait >= 0) at.it_value.tv_sec = wait / 1000, at.it_value.tv_nsec = wait % 1000 * 1000000 + 1;
    timerfd_settime(c->timer, 0, &at, NULL);
}

PogueControllersAnswer pogue_controllers_ask(PogueControllers *c, const char *start, const char *device)
{
    PogueControllersAnswer is;
    Device d;

    if (!c) return POGUE_CONTROLLERS_YES;
    describe(device, &d);
    pthread_mutex_lock(&c->lock);
    is = answer(c, start, &d);
    set_timer(c);
    pthread_mutex_unlock(&c->lock);
    return is;
}

bool pogue_controllers_mine(PogueControllers *c, const char *device)
{
    return pogue_controllers_ask(c, NULL, device) == POGUE_CONTROLLERS_YES;
}

int pogue_controllers_fd(PogueControllers *c)
{
    return c ? c->both : -1;
}

int pogue_controllers_wait(PogueControllers *c)
{
    int wait;

    if (!c) return -1;
    pthread_mutex_lock(&c->lock);
    wait = wait_for(c);
    pthread_mutex_unlock(&c->lock);
    return wait;
}

bool pogue_controllers_changed(PogueControllers *c)
{
    char events[4096] __attribute__((aligned(8)));
    bool any = false;
    ssize_t n, at;
    int i;

    if (!c) return false;
    pthread_mutex_lock(&c->lock);
    any = wait_for(c) == 0;
    if (c->again && c->again <= now_ns()) c->again = 0;
    while (c->news >= 0 && (n = read(c->news, events, sizeof(events))) > 0)
        for (any = true, at = 0; at < n; at += (ssize_t)(sizeof(struct inotify_event) + ((struct inotify_event *)(events + at))->len))
            if (((struct inotify_event *)(events + at))->mask & IN_CLOSE_WRITE) c->again = now_ns() + (int64_t)LET_GO * 1000000;
    for (i = 0; any && i < MOST; i++)
        if (now_ns() - c->doubts[i].since >= (int64_t)UNSURE_FOR * 1000000) c->doubts[i].over = true;
    if (any) read_notes(c);
    set_timer(c);
    pthread_mutex_unlock(&c->lock);
    return any;
}

/* ---- the Xbox or PS button */

/* Whether Steam runs, or may. Its own steam.pid isn't asked: that stays when Steam is ended, and names another program later. From
 * outside, the processes of its Flatpak and its Snap are seen as any others are. One that is called steam.exe is a Windows game's */
static bool steam_runs(void)
{
    const char *desktop = getenv("XDG_CURRENT_DESKTOP");
    char path[PATH_MAX], text[64];
    struct dirent *e;
    struct stat info;
    bool runs = false;
    ssize_t length;
    DIR *all;

    if (desktop && strcasestr(desktop, "gamescope")) return true;   /* SteamOS's gaming mode is Steam */
    /* a program in a namespace of its own, or with another's /proc, doesn't see them all */
    if (!print(path, sizeof(path), "%s/self/ns/pid", POGUE_CONTROLLERS_PROC) || stat(path, &info) || info.st_ino != POGUE_CONTROLLERS_ALL) return true;
    if (!print(path, sizeof(path), "%s/self", POGUE_CONTROLLERS_PROC) || (length = readlink(path, text, sizeof(text) - 1)) <= 0) return true;
    text[length] = 0;
    if (atoi(text) != (int)getpid() || !(all = opendir(POGUE_CONTROLLERS_PROC))) return true;
    while (!runs && (errno = 0, e = readdir(all)))
    {
        if (!isdigit((unsigned char)*e->d_name) || !print(path, sizeof(path), "%s/%s", POGUE_CONTROLLERS_PROC, e->d_name)) continue;
        errno = 0;
        line_of(path, "comm", "", text, sizeof(text));
        if (strcmp(text, "steam"))
        {
            /* (one that may not be read, and hasn't just ended, can be Steam) */
            runs = !*text && errno && errno != ENOENT && errno != ESRCH;
            continue;
        }
        line_of(path, "status", "Uid:", text, sizeof(text));
        if (*text && strtoul(text, NULL, 10) != getuid()) continue;   /* another player's, who is signed in too */
        /* one that ended and that nobody has asked about yet is still there */
        line_of(path, "status", "State:", text, sizeof(text));
        runs = !strpbrk(text, "ZX");
    }
    runs |= !e && errno;
    closedir(all);
    return runs;
}

bool pogue_controllers_home(PogueControllersHome *home, bool down, bool others, uint64_t milliseconds)
{
    const char *with_steam;
    bool was = home->down;

    if (!home->there)
    {
        home->there = true;
        home->arrived = milliseconds;
    }
    home->down = down;
    if (down && !was)
    {
        home->pressed = milliseconds;
        home->alone = milliseconds >= home->arrived + HOME_NEW;
    }
    if (others) home->alone = false;
    if (down || !was || !home->alone || milliseconds - home->pressed > HOME_SHORT) return false;
    with_steam = getenv("POGUE_OVERLAY_HOME_WITH_STEAM");
    return (with_steam && *with_steam && strcmp(with_steam, "0")) || !steam_runs();
}
