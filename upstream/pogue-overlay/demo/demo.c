/* A "game" with pogue-overlay over it: a moving picture, save slots that only remember when, and two discs.
 * It prints what the game is told, so it can be seen that nothing leaks through the menu. LGPL-3.0-or-later. */
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#include <SDL3/SDL.h>

#include "draw.h"
#include "pogue_overlay_sdl3.h"

#define SLOTS 5
#define CHANGE_DISC 1

static const char USAGE[] =
    "usage: pogue-overlay-demo [options]\n"
    "  --gl, --vulkan       what draws (OpenGL)\n"
    "  --language CODE      such as fr, ja or mi (the desktop's)\n"
    "  --scale NUMBER       such as 2 (the display's)\n"
    "  --size WIDTHxHEIGHT  the game's picture (1280x720)\n"
    "  --fullscreen\n"
    "  --title TEXT         the game's name\n"
    "  --slots NUMBER       how many states can be saved (5)\n"
    "  --battery PERCENT    another battery than the computer's\n"
    "  --folder FOLDER      where screenshots go (.)\n"
    "  --script FILE        does what the file says, for tests: see tests/\n"
    "  --validate           with Vulkan's validation layer\n"
    "  --late               the window has the desktop's title bar first, as in a program that wasn't made for this\n"
    "  --frames             a line for each frame, for a test that waits for them\n"
    "The POGUE_OVERLAY_* variables work too: see README.md.\n";

static SDL_Window *window;
static PogueOverlay *overlay;
static PogueOverlaySDL3 *helper;
static const Drawer *drawer = &draw_gl;
static bool running = true, paused, quiet;
static double game_time;
static Sint64 slots[100];
static int slot_count = SLOTS, disc, battery = -2;
static const char *folder = ".";
static char *want_shot;          /* where the whole picture goes */
static double spent, worst;       /* milliseconds on the overlay, for the script's "measure" */
static int frames;
static bool want_screenshot;     /* the player's, of the game alone */

static void say(const char *format, ...)
{
    va_list args;

    if (quiet) return;
    va_start(args, format);
    vprintf(format, args);
    va_end(args);
    putchar('\n');
    fflush(stdout);
}

static void set_disc_item(void)
{
    char names[2][64], text[64];
    const char *choices[2] = { names[0], names[1] };
    PogueOverlayItem item = { CHANGE_DISC, text, NULL, choices, 2, disc, false };

    pogue_overlay_text(overlay, "Change Disc", 0, text, sizeof(text));
    pogue_overlay_text(overlay, "Disc {number}", 1, names[0], sizeof(names[0]));
    pogue_overlay_text(overlay, "Disc {number}", 2, names[1], sizeof(names[1]));
    pogue_overlay_set_item(overlay, &item);
}

static void do_action(const PogueOverlayAction *a)
{
    switch (a->type)
    {
    case POGUE_OVERLAY_MENU_OPENED: say("action: menu opened"); break;
    case POGUE_OVERLAY_MENU_CLOSED: say("action: menu closed"); break;
    case POGUE_OVERLAY_SET_PAUSED:
        say("action: pause %d", a->a);
        paused = a->a;
        break;
    case POGUE_OVERLAY_PAUSE_SETTING: say("action: pause setting %d", a->a); break;
    case POGUE_OVERLAY_SAVE_STATE:
        say("action: save %d", a->a);
        slots[a->a] = time(NULL);
        pogue_overlay_state_result(overlay, true);
        break;
    case POGUE_OVERLAY_LOAD_STATE:
        say("action: load %d", a->a);
        pogue_overlay_state_result(overlay, true);
        break;
    case POGUE_OVERLAY_SET_VOLUME: say("action: volume %d", a->a); break;
    case POGUE_OVERLAY_SCREENSHOT:
        say("action: screenshot");
        want_screenshot = true;
        break;
    case POGUE_OVERLAY_HOST_ITEM:
        say("action: item %d choice %d", a->a, a->b);
        disc = a->b;
        set_disc_item();
        break;
    case POGUE_OVERLAY_QUIT:
        say("action: quit %d", a->a);
        running = false;
        break;
    }
}

/* What a game would do with an event: here, only say so. */
static void game_event(const SDL_Event *e)
{
    switch (e->type)
    {
    case SDL_EVENT_KEY_DOWN:
        if (!e->key.repeat) say("game: key %s down", SDL_GetScancodeName(e->key.scancode));
        break;
    case SDL_EVENT_KEY_UP: say("game: key %s up", SDL_GetScancodeName(e->key.scancode)); break;
    case SDL_EVENT_MOUSE_BUTTON_DOWN:
        say("game: mouse %d down at %.0f,%.0f", e->button.button, e->button.x, e->button.y);
        break;
    case SDL_EVENT_MOUSE_BUTTON_UP:
        say("game: mouse %d up at %.0f,%.0f", e->button.button, e->button.x, e->button.y);
        break;
    case SDL_EVENT_MOUSE_WHEEL: say("game: wheel"); break;
    case SDL_EVENT_FINGER_DOWN: say("game: finger down"); break;
    case SDL_EVENT_FINGER_UP: say("game: finger up"); break;
    case SDL_EVENT_GAMEPAD_BUTTON_DOWN:
        say("game: pad %s down", SDL_GetGamepadStringForButton(e->gbutton.button));
        break;
    case SDL_EVENT_GAMEPAD_BUTTON_UP: say("game: pad %s up", SDL_GetGamepadStringForButton(e->gbutton.button)); break;
    }
}

static void window_event(const SDL_Event *e)
{
    int x, y, width, height;

    switch (e->type)
    {
    case SDL_EVENT_WINDOW_PIXEL_SIZE_CHANGED:
        SDL_GetWindowSizeInPixels(window, &width, &height);
        say("window: size %dx%d", width, height);
        break;
    case SDL_EVENT_WINDOW_MOVED:
        SDL_GetWindowPosition(window, &x, &y);
        say("window: at %d,%d", x, y);
        break;
    case SDL_EVENT_WINDOW_ENTER_FULLSCREEN: say("window: full screen"); break;
    case SDL_EVENT_WINDOW_LEAVE_FULLSCREEN: say("window: window"); break;
    case SDL_EVENT_WINDOW_MINIMIZED: say("window: minimised"); break;
    case SDL_EVENT_WINDOW_MAXIMIZED: say("window: maximised"); break;
    case SDL_EVENT_WINDOW_RESTORED: say("window: restored"); break;
    case SDL_EVENT_WINDOW_FOCUS_GAINED: say("window: focus"); break;
    case SDL_EVENT_WINDOW_FOCUS_LOST: say("window: no focus"); break;
    }
}

/* ---- a script: one command a line. Input goes through SDL, as a player's does. A line with > is what a test expects */

static char *script;
static Uint64 script_until;
static SDL_JoystickID pad_id;
static SDL_Joystick *pad;

static void push_key(const char *name, bool down)
{
    SDL_Event e = { 0 };

    e.type = down ? SDL_EVENT_KEY_DOWN : SDL_EVENT_KEY_UP;
    e.key.windowID = SDL_GetWindowID(window);
    e.key.scancode = SDL_GetScancodeFromName(name);
    if (!e.key.scancode) say("script: no key %s", name);
    e.key.down = down;
    SDL_PushEvent(&e);
}

static void push_mouse(Uint32 type, int button, float x, float y)
{
    static float last_x, last_y;
    SDL_Event e = { 0 };

    if (type == SDL_EVENT_MOUSE_MOTION)
    {
        e.motion.windowID = SDL_GetWindowID(window);
        e.motion.x = last_x = x;
        e.motion.y = last_y = y;
    }
    else
    {
        e.button.windowID = SDL_GetWindowID(window);
        e.button.button = button;
        e.button.down = type == SDL_EVENT_MOUSE_BUTTON_DOWN;
        e.button.x = last_x;
        e.button.y = last_y;
    }
    e.type = type;
    SDL_PushEvent(&e);
}

static void push_finger(Uint32 type, float x, float y)
{
    SDL_Event e = { 0 };
    int width, height;

    SDL_GetWindowSize(window, &width, &height);
    e.tfinger.windowID = SDL_GetWindowID(window);
    e.tfinger.touchID = e.tfinger.fingerID = 1;
    e.tfinger.x = x / width;
    e.tfinger.y = y / height;
    e.type = type;
    SDL_PushEvent(&e);
}

static void connect_pad(void)
{
    SDL_VirtualJoystickDesc desc;

    SDL_INIT_INTERFACE(&desc);
    desc.type = SDL_JOYSTICK_TYPE_GAMEPAD;
    desc.naxes = SDL_GAMEPAD_AXIS_COUNT;
    desc.nbuttons = 15;
    desc.name = "Test controller";
    pad_id = SDL_AttachVirtualJoystick(&desc);
    pad = SDL_OpenJoystick(pad_id);
    if (!pad) say("script: no controller: %s", SDL_GetError());
}

static void script_line(char *line)
{
    char a[256] = "", b[256] = "";
    int x = 0, y = 0;

    if (sscanf(line, "wait %d", &x) == 1) script_until = SDL_GetTicks() + x;
    else if (sscanf(line, "say %255[^\n]", a) == 1) say("-- %s", a);
    else if (sscanf(line, "key %255[^\"\n:]:%255s", a, b) == 2) push_key(a, !strcmp(b, "down"));
    else if (sscanf(line, "tap %255[^\n]", a) == 1)
    {
        push_key(a, true);
        push_key(a, false);
    }
    else if (!strcmp(line, "pad connect")) connect_pad();
    else if (!strcmp(line, "pad disconnect"))
    {
        SDL_CloseJoystick(pad);
        SDL_DetachVirtualJoystick(pad_id);
    }
    else if (sscanf(line, "pad %255s %255s", a, b) == 2)
        SDL_SetJoystickVirtualButton(pad, SDL_GetGamepadButtonFromString(a), !strcmp(b, "down"));
    else if (sscanf(line, "stick %d %d", &x, &y) == 2)
    {
        SDL_SetJoystickVirtualAxis(pad, SDL_GAMEPAD_AXIS_LEFTX, x);
        SDL_SetJoystickVirtualAxis(pad, SDL_GAMEPAD_AXIS_LEFTY, y);
    }
    else if (sscanf(line, "trigger %d", &x) == 1) SDL_SetJoystickVirtualAxis(pad, SDL_GAMEPAD_AXIS_LEFT_TRIGGER, x);
    else if (sscanf(line, "mouse %d %d", &x, &y) == 2) push_mouse(SDL_EVENT_MOUSE_MOTION, 0, x, y);
    else if (sscanf(line, "button %d %255s", &x, a) == 2)
        push_mouse(strcmp(a, "down") ? SDL_EVENT_MOUSE_BUTTON_UP : SDL_EVENT_MOUSE_BUTTON_DOWN, x, 0, 0);
    else if (sscanf(line, "touch %255s %d %d", a, &x, &y) == 3)
        push_finger(!strcmp(a, "down") ? SDL_EVENT_FINGER_DOWN : !strcmp(a, "move") ? SDL_EVENT_FINGER_MOTION
                    : SDL_EVENT_FINGER_UP, x, y);
    else if (sscanf(line, "shot %255s", a) == 1) want_shot = SDL_strdup(a);
    else if (!strcmp(line, "state"))
        say("state: menu %s, game %s", pogue_overlay_has_input(overlay) ? "open" : "closed", paused ? "paused" : "running");
    else if (!strcmp(line, "measure"))
    {
        say("measure: %d frames, %.4f ms each, at most %.2f ms", frames, spent / SDL_max(frames, 1), worst);
        spent = worst = frames = 0;
    }
    else if (!strcmp(line, "quit")) running = false;
    else if (*line && *line != '#' && *line != '>') say("script: what is \"%s\"?", line);
}

/* One line a frame, so each is a frame of its own to the overlay */
static void run_script(void)
{
    static char *next;
    char *end;

    if (!script || SDL_GetTicks() < script_until || want_shot) return;
    if (!next) next = script;
    if (!*next)
    {
        running = false;
        return;
    }
    if ((end = strchr(next, '\n'))) *end = 0;
    script_line(next);
    next = end ? end + 1 : next + strlen(next);
}

/* ---- the picture: bars of colour, and squares that bounce */

static int make_blocks(Block *blocks, SDL_Rect in)
{
    int i, count = 0;

    if (in.w < 16 || in.h < 16) return 0;
    for (i = 0; i < 8; i++)
    {
        int left = in.w * i / 8, right = in.w * (i + 1) / 8;
        float light = 0.45f + 0.25f * SDL_sinf((float)(game_time + i * 0.7));
        Block b = { { in.x + left, in.y, right - left, in.h },
                    light * (0.4f + 0.6f * (i % 3 == 0)), light * (0.4f + 0.6f * (i % 3 == 1)),
                    light * (0.4f + 0.6f * (i % 3 == 2)) };
        blocks[count++] = b;
    }
    for (i = 0; i < 6; i++)
    {
        int size = in.h / 8, across = in.w - size, down = in.h - size;
        double x = SDL_fmod(game_time * (0.13 + i * 0.03) + i * 0.3, 2), y = SDL_fmod(game_time * (0.21 + i * 0.05), 2);
        Block b = { { in.x + (int)(across * (x > 1 ? 2 - x : x)), in.y + (int)(down * (y > 1 ? 2 - y : y)), size, size },
                    0.95f, 0.9f - i * 0.1f, 0.3f + i * 0.1f };
        blocks[count++] = b;
    }
    return count;
}

static void count(double ms)
{
    spent += ms;
    if (ms > worst) worst = ms;
    frames++;
}

static void draw(double update_ms)
{
    Block blocks[16];
    SDL_Rect picture;
    Frame frame = { 0 };
    SDL_Surface *shot;
    char *path = NULL;

    SDL_GetWindowSizeInPixels(window, &frame.width, &frame.height);
    pogue_overlay_picture_rect(overlay, &picture.x, &picture.y, &picture.w, &picture.h);
    frame.blocks = blocks;
    frame.block_count = make_blocks(blocks, picture);
    frame.overlay = want_screenshot ? NULL : overlay;
    frame.shot = want_screenshot || want_shot;
    shot = drawer->draw(&frame);
    count(update_ms + frame.overlay_ms);
    if (want_screenshot)
    {
        /* the game alone, without the bar's room above it */
        SDL_Surface *game = shot && picture.y + picture.h <= shot->h
            ? SDL_CreateSurfaceFrom(picture.w, picture.h, shot->format, (Uint8 *)shot->pixels + picture.y * shot->pitch,
                                    shot->pitch) : NULL;

        want_screenshot = false;
        SDL_asprintf(&path, "%s/pogue-overlay-demo.png", folder);
        pogue_overlay_screenshot_result(overlay, game && SDL_SavePNG(game, path));
        SDL_DestroySurface(game);
    }
    else if (want_shot && shot)
    {
        if (!SDL_SavePNG(shot, want_shot)) say("script: %s: %s", want_shot, SDL_GetError());
        SDL_free(want_shot);
        want_shot = NULL;
    }
    SDL_free(path);
    SDL_DestroySurface(shot);
}

int main(int argc, char **argv)
{
    PogueOverlaySettings settings;
    PogueOverlayAction action;
    int width = 1280, height = 720, i;
    float scale = 0;
    bool fullscreen = false, validate = false, late = false, tell_frames = false;
    Uint64 last;

    pogue_overlay_settings_init(&settings);
    if (!settings.title) settings.title = "Bouncing Squares";
    for (i = 1; i < argc; i++)
    {
        const char *value = i + 1 < argc ? argv[i + 1] : "";

        if (!strcmp(argv[i], "--gl")) drawer = &draw_gl;
        else if (!strcmp(argv[i], "--vulkan")) drawer = &draw_vulkan;
        else if (!strcmp(argv[i], "--fullscreen")) fullscreen = true;
        else if (!strcmp(argv[i], "--validate")) validate = true;
        else if (!strcmp(argv[i], "--late")) late = true;
        else if (!strcmp(argv[i], "--frames")) tell_frames = true;
        else if (!strcmp(argv[i], "--language")) settings.language = value, i++;
        else if (!strcmp(argv[i], "--scale")) scale = (float)atof(value), i++;
        else if (!strcmp(argv[i], "--title")) settings.title = value, i++;
        else if (!strcmp(argv[i], "--slots")) slot_count = SDL_clamp(atoi(value), 0, 100), i++;
        else if (!strcmp(argv[i], "--battery")) battery = atoi(value), i++;
        else if (!strcmp(argv[i], "--folder")) folder = value, i++;
        else if (!strcmp(argv[i], "--size") && sscanf(value, "%dx%d", &width, &height) == 2) i++;
        else if (!strcmp(argv[i], "--script"))
        {
            if (!(script = SDL_LoadFile(value, NULL)))
            {
                fprintf(stderr, "%s\n", SDL_GetError());
                return 1;
            }
            i++;
        }
        else
        {
            fputs(USAGE, strcmp(argv[i], "--help") ? stderr : stdout);
            return strcmp(argv[i], "--help") ? 2 : 0;
        }
    }

    overlay = pogue_overlay_new(&settings);
    SDL_SetHint(SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS, script ? "1" : "0");
    if (!SDL_Init(SDL_INIT_VIDEO | SDL_INIT_GAMEPAD) ||
        !(window = SDL_CreateWindow(settings.title, width, height, SDL_WINDOW_RESIZABLE | SDL_WINDOW_HIGH_PIXEL_DENSITY |
                                    drawer->flag | (late ? 0 : pogue_overlay_sdl3_window_flags(overlay)) |
                                    (fullscreen ? SDL_WINDOW_FULLSCREEN : 0))))
    {
        fprintf(stderr, "%s\n", SDL_GetError());
        return 1;
    }
    helper = pogue_overlay_sdl3_attach(overlay, window);
    if (scale > 0) pogue_overlay_sdl3_set_scale(helper, scale);
    pogue_overlay_set_state_slots(overlay, slot_count);
    pogue_overlay_set_volume(overlay, 70);
    pogue_overlay_set_screenshot(overlay, true);
    set_disc_item();
    if (!drawer->start(window, validate))
    {
        fprintf(stderr, "can't draw with %s: %s\n", drawer->name, SDL_GetError());
        return 1;
    }
    say("%s on %s", drawer->name, SDL_GetCurrentVideoDriver());

    last = SDL_GetTicksNS();
    while (running)
    {
        SDL_Event event;
        Uint64 now;
        double update_ms;

        run_script();
        while (SDL_PollEvent(&event))
        {
            if (event.type == SDL_EVENT_QUIT) running = false;
            if (!pogue_overlay_sdl3_event(helper, &event)) game_event(&event);
            window_event(&event);
        }
        now = SDL_GetTicksNS();
        pogue_overlay_sdl3_update(helper);
        while (pogue_overlay_sdl3_next_action(helper, &action)) do_action(&action);
        if (battery != -2) pogue_overlay_set_battery(overlay, battery, false);
        update_ms = (SDL_GetTicksNS() - now) / 1e6;
        now = SDL_GetTicksNS();
        if (!paused) game_time += (now - last) / 1e9;
        last = now;
        if (SDL_GetWindowFlags(window) & SDL_WINDOW_MINIMIZED) SDL_Delay(16);
        else draw(update_ms);
        if (tell_frames) say("frame");
    }
    drawer->stop();
    pogue_overlay_sdl3_detach(helper);
    pogue_overlay_free(overlay);
    SDL_DestroyWindow(window);
    SDL_Quit();
    return 0;
}
