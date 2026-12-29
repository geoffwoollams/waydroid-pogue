/* Tests of controllers/pogue_controllers.c, with a made-up /sys and /proc: controllers.c FOLDER, an empty one. */
#define _GNU_SOURCE
#include <stdlib.h>
static char proc[4096];
static unsigned long all_processes;
#define POGUE_CONTROLLERS_SYS getenv("TEST_SYS")
#define POGUE_CONTROLLERS_PROC proc
#define POGUE_CONTROLLERS_ALL all_processes
#include "../controllers/pogue_controllers.c"

#include <poll.h>
#include <sys/wait.h>

#define XPAD "/pci/usb1/1-1/1-1:1.0"

static int failed, checks;
static char sys[PATH_MAX], runtime[PATH_MAX];

#define CHECK(what) check(what, #what, __LINE__)

static void check(bool good, const char *what, int line)
{
    checks++;
    if (good) return;
    failed++;
    printf("FAILED  line %d: %s\n", line, what);
}

static void put(const char *path, const char *text)
{
    char at[PATH_MAX], *slash;
    FILE *f;

    snprintf(at, sizeof(at), "%s%s", sys, path);
    for (slash = at + 1; (slash = strchr(slash, '/')); slash++) *slash = 0, mkdir(at, 0700), *slash = '/';
    if (!(f = fopen(at, "w"))) perror(at), exit(1);
    fprintf(f, "%s\n", text);
    fclose(f);
}

static void link_to(const char *link, const char *path)
{
    char at[PATH_MAX], target[PATH_MAX];

    snprintf(at, sizeof(at), "%s%s", sys, link), snprintf(target, sizeof(target), "%s/devices%s", sys, path);
    unlink(at);
    if (symlink(target, at)) perror(at), exit(1);
}

/* A controller in /dev/input, below `where` */
static void plug(int event, const char *where, const char *ids, const char *name, const char *serial, const char *phys)
{
    static const char *const files[] = { "id/bustype", "id/vendor", "id/product", "id/version" };
    char at[PATH_MAX], folder[PATH_MAX], number[8];
    int i;

    snprintf(folder, sizeof(folder), "/devices%s/input/input%d", where, event);
    for (i = 0; i < 4; i++)
    {
        snprintf(at, sizeof(at), "%s/%s", folder, files[i]);
        snprintf(number, sizeof(number), "%.4s", ids + i * 5);
        put(at, number);
    }
    snprintf(at, sizeof(at), "%s/name", folder), put(at, name);
    snprintf(at, sizeof(at), "%s/uniq", folder), put(at, serial);
    snprintf(at, sizeof(at), "%s/phys", folder), put(at, phys);
    snprintf(at, sizeof(at), "/class/input/event%d/x", event), put(at, "");
    snprintf(at, sizeof(at), "/class/input/event%d/device", event), link_to(at, folder + strlen("/devices"));
}

static void hidraw(int n, const char *where, const char *uevent)
{
    char at[PATH_MAX];

    snprintf(at, sizeof(at), "/devices%s/uevent", where), put(at, uevent);
    snprintf(at, sizeof(at), "/class/hidraw/hidraw%d/x", n), put(at, "");
    snprintf(at, sizeof(at), "/class/hidraw/hidraw%d/device", n), link_to(at, where);
}

static bool told(PogueControllers *c)
{
    struct pollfd p = { pogue_controllers_fd(c), POLLIN, 0 };

    return poll(&p, 1, 0) > 0;
}

static bool mine(PogueControllers *c, const char *device)
{
    pogue_controllers_changed(c);
    return pogue_controllers_mine(c, device);
}

static void there(PogueControllers *c, const char *a, const char *b, const char *more)
{
    const char *all[] = { a, b, more };

    pogue_controllers_plugged(c, all, more ? 3 : b ? 2 : a ? 1 : 0);
}

static char *id(PogueControllers *c, const char *device)
{
    static char text[4][POGUE_CONTROLLERS_ID];
    static int n;
    char *at = text[n++ % 4];

    pogue_controllers_id(c, device, at);
    return at;
}

/* one kind of controller, by USB, in two sockets; and one by Bluetooth that has a serial number */
#define PAD "0003 1209 0001 0001"
#define ONE "/dev/input/event1"
#define TWO "/dev/input/event2"
#define SENSE "/dev/input/event3"
#define PADS "03000000091200000100000001000000"

static void last_used(void)
{
    PogueControllers *a = pogue_controllers_new(runtime), *b;

    CHECK(mine(a, ONE));                          /* alone, whatever its window is */
    pogue_controllers_window(a, 0), CHECK(mine(a, ONE));
    pogue_controllers_window(a, 1), CHECK(mine(a, ONE));
    b = pogue_controllers_new(runtime);
    CHECK(!told(a) && mine(a, ONE) && mine(b, ONE));  /* the second has no window yet, and says nothing */
    pogue_controllers_window(b, 0);
    CHECK(mine(a, ONE) && !mine(b, ONE));
    /* from one to the other, in either order: never both without them */
    pogue_controllers_window(a, 0);
    CHECK(mine(a, ONE) && !mine(b, ONE));
    pogue_controllers_window(b, 1);
    CHECK(told(a) && !mine(a, ONE) && mine(b, ONE) && !told(a) && !told(b));
    pogue_controllers_window(a, 1);
    CHECK(mine(a, ONE) && mine(b, ONE));
    pogue_controllers_window(b, 0);
    CHECK(mine(a, ONE) && !mine(b, ONE));
    pogue_controllers_changed(a), pogue_controllers_changed(b);
    pogue_controllers_window(a, 1);               /* the same again is no news */
    CHECK(!told(b));
    pogue_controllers_window(a, 0);               /* both are behind another program's window */
    CHECK(mine(a, ONE) && !mine(b, ONE));
    pogue_controllers_window(a, -1);
    CHECK(mine(a, ONE) && mine(b, ONE));
    pogue_controllers_window(a, 1);
    CHECK(!mine(b, ONE));
    pogue_controllers_free(a);
    CHECK(told(b) && mine(b, ONE));
    /* neither was ever in front: that can't be all there is to know */
    pogue_controllers_free(b);
    a = pogue_controllers_new(runtime), b = pogue_controllers_new(runtime);
    pogue_controllers_window(a, 0), pogue_controllers_window(b, 0);
    CHECK(mine(a, ONE) && mine(b, ONE));
    pogue_controllers_free(a), pogue_controllers_free(b);
    CHECK(pogue_controllers_mine(NULL, ONE) && pogue_controllers_fd(NULL) == -1 && pogue_controllers_wait(NULL) == -1);
}

static void given(void)
{
    PogueControllers *a = pogue_controllers_new(runtime), *b = pogue_controllers_new(runtime), *c = pogue_controllers_new(runtime);
    const char *second[] = { "keyboard", PADS "#2" }, *mine_too[] = { "/dev/hidraw3" }, *sense[] = { "050057564c050000e60c000000006800" };

    CHECK(!strcmp(id(a, ONE), ""));
    there(a, TWO, SENSE, ONE);
    CHECK(!strncmp(id(a, ONE), "0300", 4) && !strcmp(id(a, ONE) + 8, &PADS[8]) && !strchr(id(a, ONE), '#'));
    CHECK(!strcmp(id(a, TWO) + 8, &PADS "#2"[8]) && !strncmp(id(a, SENSE), "0500", 4));
    pogue_controllers_window(b, 1);
    pogue_controllers_give(a, second, 2);
    CHECK(mine(a, TWO) && !mine(a, ONE) && !mine(a, SENSE));
    CHECK(told(b) && !mine(b, TWO) && mine(b, ONE) && mine(b, SENSE));
    pogue_controllers_window(a, 1), pogue_controllers_window(b, 0);   /* its window doesn't take the others */
    CHECK(mine(b, ONE) && !mine(a, ONE) && mine(a, TWO));
    /* one that finds its own out itself, by the other way into the same controller; and its id is as that way has it */
    pogue_controllers_give(c, sense, 1);
    CHECK(!mine(c, SENSE));
    pogue_controllers_own(c, mine_too, 1);
    CHECK(mine(c, SENSE) && mine(c, "/dev/hidraw3") && !mine(b, SENSE) && !mine(b, "/dev/hidraw3") && !mine(a, "/dev/hidraw3"));
    there(b, TWO, SENSE, ONE);
    pogue_controllers_give(b, sense, 1);          /* two may be given the same one */
    CHECK(mine(b, SENSE) && mine(c, SENSE) && !mine(b, ONE));
    pogue_controllers_give(b, NULL, 0);
    CHECK(!mine(b, SENSE) && mine(b, ONE));
    pogue_controllers_give(b, sense, 0);
    CHECK(!mine(b, ONE) && !mine(b, SENSE));
    CHECK(!told(a) || !pogue_controllers_changed(a) || !told(a));
    pogue_controllers_free(a), pogue_controllers_free(b), pogue_controllers_free(c);
}

static void unplugged(void)
{
    PogueControllers *a = pogue_controllers_new(runtime), *b = pogue_controllers_new(runtime);
    const char *second[] = { PADS "#2" }, *never[] = { "0300abcd091200000200000001000000" }, *sense[] = { "050057564c050000e60c000000006800" };
    const char *raw[] = { "/dev/hidraw3" };
    int64_t start;

    pogue_controllers_window(b, 1);
    there(a, ONE, TWO, NULL);
    pogue_controllers_give(a, second, 1);
    CHECK(mine(b, ONE) && !mine(b, TWO));
    there(a, ONE, NULL, NULL);
    CHECK(!mine(a, TWO) && !mine(a, ONE) && mine(b, ONE));      /* no other takes its place, and none is kept from the other */
    /* back in another socket: it is waited for, and known by being the one that was away */
    plug(4, "/pci/usb1/1-4/1-4:1.0", PAD, "Test pad", "", "usb-4/input0");
    CHECK(!mine(b, "/dev/input/event4") && pogue_controllers_wait(b) > 0 && pogue_controllers_wait(b) <= UNSURE_FOR + 1);
    there(a, ONE, "/dev/input/event4", NULL);
    CHECK(mine(a, "/dev/input/event4") && !mine(b, "/dev/input/event4") && !strcmp(id(a, "/dev/input/event4") + 32, "#2"));
    /* both away, and both back somewhere else: the order of before */
    there(a, NULL, NULL, NULL);
    plug(5, "/pci/usb1/1-6/1-6:1.0", PAD, "Test pad", "", "usb-6/input0");
    plug(6, "/pci/usb1/1-7/1-7:1.0", PAD, "Test pad", "", "usb-7/input0");
    there(a, "/dev/input/event6", NULL, NULL);
    CHECK(!mine(a, "/dev/input/event6") && !*id(a, "/dev/input/event6"));
    there(a, "/dev/input/event5", "/dev/input/event6", NULL);
    CHECK(mine(a, "/dev/input/event6") && !mine(a, "/dev/input/event5") && mine(b, "/dev/input/event5") && !mine(b, "/dev/input/event6"));
    /* one that was never there: nobody says that this is it, and then it is free */
    pogue_controllers_give(a, never, 1);
    plug(7, "/pci/usb1/1-8/1-8:1.0", "0003 1209 0002 0001", "Other pad", "", "usb-8/input0");
    start = now_ns();
    CHECK(!mine(b, "/dev/input/event7"));
    while (!pogue_controllers_mine(b, "/dev/input/event7") && pogue_controllers_wait(b) >= 0)
        usleep((useconds_t)pogue_controllers_wait(b) * 1000), CHECK(pogue_controllers_changed(b));
    CHECK(now_ns() - start < 3000000000 && now_ns() - start > 990000000 && pogue_controllers_wait(b) == -1 && !pogue_controllers_changed(b));
    /* by its serial number there is no doubt */
    pogue_controllers_give(a, sense, 1);
    pogue_controllers_own(a, raw, 1);
    pogue_controllers_own(a, raw, 0);
    CHECK(!mine(a, SENSE) && !mine(b, SENSE) && !mine(b, "/dev/hidraw3") && pogue_controllers_wait(b) == -1);
    pogue_controllers_free(a);
    CHECK(mine(b, SENSE));
    pogue_controllers_free(b);
}

static void one_controller(void)
{
    Device a, b;

    describe(ONE, &a), describe("1-1:1.0", &b);
    CHECK(same(a.key, b.key) && a.vendor == 0x1209 && b.vendor == 0x1209 && !strcmp(a.socket, "1-1:1.0") && !strcmp(a.socket, b.socket));
    describe(TWO, &b), CHECK(!same(a.key, b.key));
    describe(SENSE, &a), describe("/dev/hidraw3", &b);
    CHECK(same(a.key, b.key) && a.vendor == 0x054c && b.product == 0x0ce6 && !strcmp(a.serial, "aa:bb:cc:dd:ee:ff") && !strcmp(a.serial, b.serial));
    /* the Steam Deck's own: Linux's driver has a device beside the one that programs open */
    plug(8, "/pci/usb3/3-3/3-3:1.2/0003:28DE:1205.0006", "0003 28de 1205 0001", "Steam Deck", "", "usb-3/input2");
    hidraw(4, "/pci/usb3/3-3/3-3:1.2/0003:28DE:1205.0007", "HID_ID=0003:000028DE:00001205");
    describe("/dev/input/event8", &a), describe("/dev/hidraw4", &b);
    CHECK(same(a.key, b.key) && b.vendor == 0x28de);
    /* two made up by programs, as Steam's */
    plug(10, "/virtual", "0003 28de 11ff 0001", "Microsoft X-Box 360 pad 0", "", "");
    plug(11, "/virtual", "0003 28de 11ff 0001", "Microsoft X-Box 360 pad 1", "", "");
    describe("/dev/input/event10", &a), describe("/dev/input/event11", &b);
    CHECK(!same(a.key, b.key) && a.product == 0x11ff);
    /* two on one adapter */
    plug(12, "/pci/usb1/1-9/1-9:1.0/0003:0079:1843.0009", "0003 0079 1843 0001", "Adapter", "", "usb-9/input0");
    plug(13, "/pci/usb1/1-9/1-9:1.0/0003:0079:1843.0009", "0003 0079 1843 0001", "Adapter", "", "usb-9/input0");
    describe("/dev/input/event12", &a), describe("/dev/input/event13", &b);
    CHECK(!same(a.key, b.key));
    describe("nintendo_joycons_combined", &a), describe("nintendo_joycons_combined", &b), CHECK(same(a.key, b.key));
    describe(NULL, &a), CHECK(*a.key);
    CHECK(!same("/a/input1", "/a/input12") && same("/a", "/a/input12") && !same("", "/a"));
}

static void dead_and_strange_ones(void)
{
    char path[PATH_MAX], text[NOTE + 1];
    PogueControllers *a = pogue_controllers_new(runtime), *b;
    int file, status;
    pid_t child;

    pogue_controllers_window(a, 0);
    if (!(child = fork()))
    {
        b = pogue_controllers_new(runtime);
        pogue_controllers_window(b, 1);
        _exit(!b);                 /* without a word: its file stays */
    }
    waitpid(child, &status, 0);
    CHECK(status == 0 && told(a) && mine(a, ONE));
    /* a newer version, with lines not known here; and one that is only half written */
    snprintf(path, sizeof(path), "%s/pogue-controllers/newer", runtime);
    file = open(path, O_RDWR | O_CREAT, 0600);
    flock(file, LOCK_EX);
    snprintf(text, sizeof(text), "pogue-controllers 2 7\nhello there\ntakes any\nwindow 1 %lld more\nend 7\n\n\n", (long long)now_ns());
    CHECK(pwrite(file, text, strlen(text), 0) > 0 && !mine(a, ONE));
    CHECK(pwrite(file, "pogue-controllers 2 8", 21, 0) > 0 && mine(a, ONE));
    close(file);
    CHECK(told(a) && mine(a, ONE) && access(path, F_OK));
    pogue_controllers_free(a);
    /* no folder: as if alone, and not heard in the background */
    a = pogue_controllers_new("/nonexistent"), b = pogue_controllers_new("/nonexistent");
    pogue_controllers_window(a, 0), pogue_controllers_window(b, 1);
    CHECK(mine(a, ONE) && mine(b, ONE) && !pogue_controllers_background(a) && pogue_controllers_wait(a) == -1);
    pogue_controllers_free(a), pogue_controllers_free(b);
    /* a Pogue that doesn't keep to this */
    setenv("POGUE_OVERLAY_LANGUAGE", "en", 1);
    a = pogue_controllers_new(runtime);
    CHECK(!pogue_controllers_background(a));
    pogue_controllers_free(a);
    setenv("POGUE_CONTROLLERS", "1", 1);
    a = pogue_controllers_new(runtime);
    CHECK(pogue_controllers_background(a));
    pogue_controllers_free(a);
    snprintf(path, sizeof(path), "%s/pogue-controllers", runtime);
    CHECK(rmdir(path) == 0);       /* nobody left anything */
}

/* A start of many programs, and one that answers for all of them */
static void starts(void)
{
    PogueControllers *holder = pogue_controllers_new(runtime), *window, *other, *service = pogue_controllers_new(runtime);
    const char *one[] = { PADS }, *none = NULL;
    char path[PATH_MAX];
    struct pollfd p;
    int64_t since;
    int woken;

#define ASK(start, device) (pogue_controllers_changed(service), pogue_controllers_ask(service, start, device))
    snprintf(path, sizeof(path), "%s/pogue-controllers", runtime);
    CHECK(ASK("first", ONE) == POGUE_CONTROLLERS_YES && ASK("", ONE) == POGUE_CONTROLLERS_YES);
    pogue_controllers_start(holder, "first");
    setenv("POGUE_START", "first", 1), window = pogue_controllers_new(runtime);
    setenv("POGUE_START", "an other", 1), other = pogue_controllers_new(runtime), unsetenv("POGUE_START");
    there(holder, ONE, TWO, NULL);
    CHECK(rmdir(path) == 0 && mkdir(path, 0700) == 0);   /* none of them has said anything */
    pogue_controllers_free(holder), pogue_controllers_free(window), pogue_controllers_free(other), pogue_controllers_free(service);
    service = pogue_controllers_new(runtime), holder = pogue_controllers_new(runtime);
    pogue_controllers_start(holder, "first");
    setenv("POGUE_START", "first", 1), window = pogue_controllers_new(runtime);
    setenv("POGUE_START", "an other", 1), other = pogue_controllers_new(runtime), unsetenv("POGUE_START");
    there(holder, ONE, TWO, NULL);
    /* neither was given any: the one used last */
    pogue_controllers_window(window, 1), pogue_controllers_window(window, 0), pogue_controllers_window(other, 1);
    CHECK(ASK("first", ONE) == POGUE_CONTROLLERS_AT_REST && ASK("an_other", ONE) == POGUE_CONTROLLERS_YES);
    CHECK(!mine(holder, ONE) && !mine(window, ONE) && mine(other, ONE) && ASK("unheard-of", ONE) == POGUE_CONTROLLERS_YES);
    pogue_controllers_window(other, 0), pogue_controllers_window(window, 1);
    CHECK(ASK("first", ONE) == POGUE_CONTROLLERS_YES && ASK("an_other", ONE) == POGUE_CONTROLLERS_AT_REST && mine(holder, ONE));
    /* one program has them, another the window */
    pogue_controllers_give(holder, one, 1);
    CHECK(mine(window, ONE) && !mine(window, TWO) && mine(holder, ONE));
    CHECK(ASK("first", ONE) == POGUE_CONTROLLERS_YES && ASK("first", TWO) == POGUE_CONTROLLERS_ELSEWHERE);
    CHECK(ASK("an_other", ONE) == POGUE_CONTROLLERS_ELSEWHERE && ASK("an_other", TWO) == POGUE_CONTROLLERS_YES);
    CHECK(ASK("", ONE) == POGUE_CONTROLLERS_ELSEWHERE && ASK("", TWO) == POGUE_CONTROLLERS_YES);
    pogue_controllers_window(window, 0), pogue_controllers_window(window, 1);
    CHECK(mine(other, TWO));                      /* a start that was given some isn't the one used last */
    pogue_controllers_give(holder, &none, 0);
    CHECK(ASK("first", ONE) == POGUE_CONTROLLERS_ELSEWHERE && ASK("an_other", ONE) == POGUE_CONTROLLERS_YES);
    /* time alone is told of by the descriptor, too */
    pogue_controllers_free(holder), holder = pogue_controllers_new(runtime);
    pogue_controllers_start(holder, "first");
    pogue_controllers_give(holder, one, 1);
    pogue_controllers_changed(service);
    CHECK(pogue_controllers_ask(service, "an_other", "/dev/input/event4") == POGUE_CONTROLLERS_ELSEWHERE);
    p = (struct pollfd){ pogue_controllers_fd(service), POLLIN, 0 }, since = now_ns();
    for (woken = 0; woken < 5 && poll(&p, 1, 3000) == 1 && ASK("an_other", "/dev/input/event4") != POGUE_CONTROLLERS_YES; woken++) { }
    CHECK(woken < 5 && now_ns() - since > 900000000 && now_ns() - since < 1500000000 && !told(service));
    pogue_controllers_free(holder), pogue_controllers_free(window), pogue_controllers_free(other), pogue_controllers_free(service);
#undef ASK
}

/* The same two again under other names, in the other order: each is still whose it was */
static void plugged_in_anew(const char *serial_a, const char *serial_b, bool moved)
{
    PogueControllers *a = pogue_controllers_new(runtime), *b = pogue_controllers_new(runtime);
    const char *first[] = { PADS }, *second[] = { PADS "#2" }, *socket_a = moved ? "1-8" : "1-5", *socket_b = moved ? "1-7" : "1-6";
    static int n = 20;
    char at[4][32], places[4][96], phys[4][32];
    const char *sockets[] = { "1-5", "1-6", socket_b, socket_a }, *serials[] = { serial_a, serial_b, serial_b, serial_a };
    int i;

    for (i = 0; i < 4; i++, n++)
    {
        snprintf(at[i], sizeof(at[i]), "/dev/input/event%d", n);
        snprintf(places[i], sizeof(places[i]), "/usb1/%s/%s:1.0", sockets[i], sockets[i]);
        snprintf(phys[i], sizeof(phys[i]), "usb-%s/input0", sockets[i]);
        plug(n, places[i], PAD, "Test pad", serials[i], phys[i]);
    }
    there(a, at[0], at[1], NULL), there(b, at[0], at[1], NULL);
    pogue_controllers_give(a, first, 1), pogue_controllers_give(b, second, 1);
    CHECK(mine(a, at[0]) && !mine(a, at[1]) && mine(b, at[1]) && !mine(b, at[0]));
    there(a, NULL, NULL, NULL), there(b, NULL, NULL, NULL);
    there(a, at[2], NULL, NULL), there(b, at[2], NULL, NULL);
    CHECK(!mine(a, at[2]) && mine(b, at[2]));
    there(a, at[2], at[3], NULL), there(b, at[2], at[3], NULL);
    CHECK(mine(a, at[3]) && !mine(a, at[2]) && mine(b, at[2]) && !mine(b, at[3]));
    CHECK(pogue_controllers_ask(a, "", at[2]) == POGUE_CONTROLLERS_ELSEWHERE);   /* the notes have the new names */
    pogue_controllers_free(a), pogue_controllers_free(b);
}

/* Many programs that change their notes all the time: none ever reads half of one */
static void busy(void)
{
    enum { PROGRAMS = 6 };
    PogueControllers *a = pogue_controllers_new(runtime);
    int64_t until = now_ns() + 1500000000;
    pid_t children[PROGRAMS];
    int i, status, bad = 0;

    pogue_controllers_window(a, 1), pogue_controllers_window(a, 0);
    for (i = 0; i < PROGRAMS; i++)
        if (!(children[i] = fork()))
        {
            PogueControllers *c = pogue_controllers_new(runtime);
            const char *two[] = { PADS, PADS "#2" }, *devices[] = { TWO, "/dev/hidraw3" };
            int n = 0;

            for (; now_ns() < until; n++) pogue_controllers_give(c, two, n % 3), pogue_controllers_own(c, devices, n % 3), pogue_controllers_changed(c);
            pogue_controllers_free(c);
            _exit(0);
        }
    while (now_ns() < until - 100000000) pogue_controllers_changed(a), bad += !pogue_controllers_mine(a, "/dev/input/event7");
    for (i = 0; i < PROGRAMS; i++) waitpid(children[i], &status, 0), CHECK(status == 0);
    CHECK(bad == 0 && mine(a, TWO));
    pogue_controllers_free(a);
}

/* ---- the Xbox or PS button */

/* A program in the made-up /proc */
static void runs(int id, const char *name, char state, unsigned user)
{
    char at[64], text[128];

    snprintf(at, sizeof(at), "/proc/%d/comm", id), put(at, name);
    snprintf(at, sizeof(at), "/proc/%d/status", id);
    snprintf(text, sizeof(text), "Name:\t%s\nState:\t%c (made up)\nUid:\t%u\t%u\t%u\t%u", name, state, user, user, user, user), put(at, text);
}

static void see_all(void)
{
    char at[PATH_MAX], to[16];
    struct stat info;

    snprintf(proc, sizeof(proc), "%.3000s/proc", sys);
    snprintf(at, sizeof(at), "/proc/%d/ns/pid", (int)getpid()), put(at, "");
    runs((int)getpid(), "controllers", 'R', getuid());
    snprintf(at, sizeof(at), "%.3000s/self", proc), snprintf(to, sizeof(to), "%d", (int)getpid());
    unlink(at);
    if (symlink(to, at)) perror(at), exit(1);
    snprintf(at, sizeof(at), "%.3000s/self/ns/pid", proc), stat(at, &info);
    all_processes = info.st_ino;
}

/* One press of a controller that has been there for a while */
static bool press(int lasts)
{
    PogueControllersHome h = {0};

    return pogue_controllers_home(&h, false, false, 1000) || pogue_controllers_home(&h, true, false, 9000) ||
           pogue_controllers_home(&h, false, false, 9000 + (uint64_t)lasts);
}

static void home(void)
{
    PogueControllersHome h = {0}, second = {0};
    char at[PATH_MAX], other[PATH_MAX], next[16];
    unsigned long was;

    see_all();
    CHECK(press(1) && press(250) && press(700));
    CHECK(!press(701) && !press(5000));
    /* only as it is let go, once, and the next press counts for itself */
    CHECK(!pogue_controllers_home(&h, false, false, 0));
    CHECK(!pogue_controllers_home(&h, true, false, 2000) && !pogue_controllers_home(&h, true, false, 2100));
    CHECK(pogue_controllers_home(&h, false, false, 2200) && !pogue_controllers_home(&h, false, false, 2300));
    CHECK(!pogue_controllers_home(&h, true, false, 2310) && pogue_controllers_home(&h, false, false, 2400));
    /* with another button: held before, pressed meanwhile, or let go first */
    pogue_controllers_home(&h, false, true, 3000), pogue_controllers_home(&h, true, true, 3100);
    CHECK(!pogue_controllers_home(&h, false, true, 3200) && !pogue_controllers_home(&h, false, false, 3300));
    pogue_controllers_home(&h, true, false, 4000), pogue_controllers_home(&h, true, true, 4100), pogue_controllers_home(&h, true, false, 4200);
    CHECK(!pogue_controllers_home(&h, false, false, 4300));
    pogue_controllers_home(&h, false, true, 5000), pogue_controllers_home(&h, true, true, 5100), pogue_controllers_home(&h, true, false, 5200);
    CHECK(!pogue_controllers_home(&h, false, false, 5300));
    CHECK(!pogue_controllers_home(&h, true, false, 6000) && pogue_controllers_home(&h, false, false, 6100));
    /* another controller's buttons are its own */
    pogue_controllers_home(&second, false, true, 6000), pogue_controllers_home(&h, true, false, 7000), pogue_controllers_home(&second, false, true, 7050);
    CHECK(pogue_controllers_home(&h, false, false, 7100));
    /* the press that switched it on, held already or told a moment later */
    memset(&h, 0, sizeof(h)), pogue_controllers_home(&h, true, false, 8000);
    CHECK(!pogue_controllers_home(&h, false, false, 8200));
    memset(&h, 0, sizeof(h)), pogue_controllers_home(&h, false, false, 9000), pogue_controllers_home(&h, true, false, 9100);
    CHECK(!pogue_controllers_home(&h, false, false, 9300));
    memset(&h, 0, sizeof(h)), pogue_controllers_home(&h, false, false, 9000), pogue_controllers_home(&h, true, false, 8999);
    CHECK(!pogue_controllers_home(&h, false, false, 9300));
    /* given away while it was held */
    pogue_controllers_home(&h, true, false, 10000), memset(&h, 0, sizeof(h)), pogue_controllers_home(&h, false, false, 10100);
    CHECK(!pogue_controllers_home(&h, false, false, 10200));

    /* Steam, started and ended while this runs */
    runs(4242, "steam", 'S', getuid());
    CHECK(!press(100));
    setenv("POGUE_OVERLAY_HOME_WITH_STEAM", "1", 1);
    CHECK(press(100) && !press(701));
    setenv("POGUE_OVERLAY_HOME_WITH_STEAM", "0", 1);
    CHECK(!press(100));
    setenv("POGUE_OVERLAY_HOME_WITH_STEAM", "", 1);
    CHECK(!press(100));
    unsetenv("POGUE_OVERLAY_HOME_WITH_STEAM");
    runs(4242, "steam", 'Z', getuid());
    CHECK(press(100));
    runs(4242, "steam", 'S', getuid() + 1);
    CHECK(press(100));
    runs(4242, "steam", 'T', getuid());
    CHECK(!press(100));
    /* its number is another program's now, and its file still names that */
    runs(4242, "editor", 'S', getuid());
    snprintf(at, sizeof(at), "%.3000s/home", sys), setenv("HOME", at, 1), put("/home/.steam/steam.pid", "4242");
    CHECK(press(100));
    runs(4243, "steam.exe", 'S', getuid()), runs(4244, "steamcmd", 'S', getuid()), runs(4245, "not steam", 'S', getuid());
    CHECK(press(100));
    if (getuid())   /* (root may read everything) */
    {
        snprintf(at, sizeof(at), "%.3000s/4245/comm", proc), chmod(at, 0);
        CHECK(!press(100));
        chmod(at, 0600);
        CHECK(press(100));
    }
    /* SteamOS's gaming mode */
    setenv("XDG_CURRENT_DESKTOP", "gamescope", 1);
    CHECK(!press(100));
    setenv("XDG_CURRENT_DESKTOP", "KDE", 1);
    CHECK(press(100));
    unsetenv("XDG_CURRENT_DESKTOP");
    /* what isn't seen may be Steam: in a namespace of its own, with another's /proc, without any */
    was = all_processes++;
    CHECK(!press(100));
    setenv("POGUE_OVERLAY_HOME_WITH_STEAM", "1", 1);
    CHECK(press(100));
    unsetenv("POGUE_OVERLAY_HOME_WITH_STEAM");
    all_processes = was;
    CHECK(press(100));
    snprintf(at, sizeof(at), "%.3000s/self", proc), snprintf(next, sizeof(next), "%d", (int)getpid() + 1);
    snprintf(other, sizeof(other), "/proc/%s/ns/pid", next), put(other, "");
    unlink(at);
    if (symlink(next, at)) perror(at), exit(1);
    snprintf(other, sizeof(other), "%.3000s/self/ns/pid", proc);
    {
        struct stat info;

        stat(other, &info), all_processes = info.st_ino;
    }
    CHECK(!press(100));
    snprintf(proc, sizeof(proc), "%.3000s/none", sys);
    CHECK(!press(100));
}

int main(int count, char **words)
{
    if (count != 2) return 2;
    unsetenv("POGUE_OVERLAY_LANGUAGE"), unsetenv("POGUE_CONTROLLERS"), unsetenv("POGUE_OVERLAY_HOME_WITH_STEAM"), unsetenv("XDG_CURRENT_DESKTOP");
    snprintf(sys, sizeof(sys), "%.3000s/sys", words[1]), snprintf(runtime, sizeof(runtime), "%.3000s/run", words[1]);
    setenv("TEST_SYS", sys, 1);
    mkdir(runtime, 0700);
    put("/class/input/x", ""), put("/class/hidraw/x", ""), put("/bus/usb/devices/x", "");
    plug(1, XPAD, PAD, "Test pad", "", "usb-1/input0");
    plug(2, "/pci/usb1/1-2/1-2:1.0", PAD, "Test pad", "00:00:00:00", "usb-2/input0");
    put("/devices/pci/usb1/1-1/idVendor", "1209"), put("/devices/pci/usb1/1-1/idProduct", "0001");
    link_to("/bus/usb/devices/1-1:1.0", XPAD);
    plug(3, "/virtual/misc/uhid/0005:054C:0CE6.0009", "0005 054c 0ce6 8100", "DualSense", "aa:bb:cc:dd:ee:ff", "11:22:33:44:55:66");
    hidraw(3, "/virtual/misc/uhid/0005:054C:0CE6.0009", "HID_ID=0005:0000054C:00000CE6\nHID_NAME=DualSense\nHID_UNIQ=AA:BB:CC:DD:EE:FF");
    one_controller();
    last_used();
    given();
    unplugged();
    starts();
    plugged_in_anew("", "", false);
    plugged_in_anew("aa:01", "aa:02", true);
    dead_and_strange_ones();
    busy();
    home();
    if (!failed) printf("ok      controllers (%d checks)\n", checks);
    return failed != 0;
}
