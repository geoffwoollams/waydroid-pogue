/* LGPL-3.0-or-later. The bar's behaviour is wine-pogue's; SDL moves and resizes the window. */
#include "pogue_overlay_sdl3.h"

#include "pogue_controllers.h"

#define MOST_PADS 16
#define RESIZE_BORDER 6
#define TRIGGER_HELD 8000
#define BATTERY_EVERY 30000   /* milliseconds */

typedef struct Pad {
    SDL_JoystickID id;
    SDL_Gamepad *gamepad;
    Uint32 buttons;
    Sint16 x, y;
    Uint32 seen;              /* the buttons whose press the game saw */
    bool triggers[2];         /* held */
    PogueControllersHome home;
    Uint64 released;          /* when the last button was let go while the Xbox or PS button is down; 0: none */
} Pad;

/* A controller, open or not, and what the program has heard of it */
typedef struct Heard {
    SDL_JoystickID id;
    bool ours;                /* the program hears it now */
    bool letting_go;
    Uint32 fingers;           /* that are on its touchpads */
    Uint64 buttons, hats;
} Heard;

/* A pointer of our own on SDL's Wayland connection. */
typedef struct WaylandPointer {
    SDL_SharedObject *library;
    void *registry, *seat, *pointer;
    const void *seat_interface, *pointer_interface;
    void *(*request)(void *proxy, Uint32 opcode, const void *interface, Uint32 version, ...);
    int (*listen)(void *proxy, void (**functions)(void), void *data);
    void (*destroy)(void *proxy);
    bool on_window;
} WaylandPointer;

struct PogueOverlaySDL3 {
    PogueOverlay *overlay;
    SDL_Window *window;
    float scale;              /* 0: the display's */
    Uint64 attached_at;
    int wanted_width, wanted_height;
    bool has_bar;
    bool window_changed;
    bool wayland;
    WaylandPointer wl;
    Pad pads[MOST_PADS];
    float mouse_x, mouse_y;   /* in pixels */
    bool mouse_ours;
    bool touch_ours;
    SDL_Point title_at;       /* the last point of the title SDL asked about */
    bool on_title;
    Uint64 pressed_at;
    bool relative_before;     /* the game's mouse mode, put back as the menu closes */
    bool grab_before;
    bool cursor_shown;        /* the game hides the cursor, and we show it */
    bool dragging;            /* out of full screen: the window follows the pointer */
    float drag_along, drag_down;
    Uint64 battery_at;
    SDL_Thread *battery_thread;
    SDL_AtomicInt battery;    /* percent, and 256 while charging; -1: none */
    PogueControllers *controllers;
    bool given;               /* this start has the controllers it was given, and no others */
    SDL_EventFilter filter_before;
    void *filter_before_data;
    SDL_SpinLock heard_lock;
    Heard heard[MOST_PADS];
    SDL_AtomicInt pads_changed;
    bool let_go_again;
};

static float density(const PogueOverlaySDL3 *h)
{
    float d = SDL_GetWindowPixelDensity(h->window);
    return d > 0 ? d : 1;
}

/* ---- the window */

static void window_changed(PogueOverlaySDL3 *h)
{
    int width = 0, height = 0;
    SDL_WindowFlags flags = SDL_GetWindowFlags(h->window);
    float scale = h->scale > 0 ? h->scale : SDL_GetWindowDisplayScale(h->window);

    SDL_GetWindowSizeInPixels(h->window, &width, &height);
    pogue_overlay_set_window_state(h->overlay, (flags & SDL_WINDOW_FULLSCREEN) != 0, (flags & SDL_WINDOW_MAXIMIZED) != 0,
                                   (flags & SDL_WINDOW_INPUT_FOCUS) != 0);
    pogue_controllers_window(h->controllers, (flags & SDL_WINDOW_INPUT_FOCUS) != 0);
    pogue_overlay_set_size(h->overlay, width, height, scale > 0 ? scale : 1);
    pogue_overlay_set_dark(h->overlay, SDL_GetSystemTheme() != SDL_SYSTEM_THEME_LIGHT);
    h->window_changed = false;
}

/* SDL asks what is under the pointer; the desktop then moves or resizes the window itself. */
static SDL_HitTestResult SDLCALL hit_test(SDL_Window *window, const SDL_Point *at, void *data)
{
    PogueOverlaySDL3 *h = data;
    SDL_WindowFlags flags = SDL_GetWindowFlags(window);
    float d = density(h);
    int width, height, border;
    bool left, right, top, bottom;
    int spot;

    h->on_title = false;
    if (flags & SDL_WINDOW_FULLSCREEN) return SDL_HITTEST_NORMAL;
    spot = pogue_overlay_spot(h->overlay, at->x * d, at->y * d);
    if ((flags & SDL_WINDOW_RESIZABLE) && !(flags & SDL_WINDOW_MAXIMIZED))
    {
        SDL_GetWindowSize(window, &width, &height);
        border = (int)(RESIZE_BORDER * SDL_GetWindowDisplayScale(window) / d);
        if (border < RESIZE_BORDER) border = RESIZE_BORDER;
        left = at->x < border;
        right = at->x >= width - border;
        top = at->y < border;
        bottom = at->y >= height - border;
        if (top && left) return SDL_HITTEST_RESIZE_TOPLEFT;
        if (top && right) return SDL_HITTEST_RESIZE_TOPRIGHT;
        if (bottom && left) return SDL_HITTEST_RESIZE_BOTTOMLEFT;
        if (bottom && right) return SDL_HITTEST_RESIZE_BOTTOMRIGHT;
        if (top) return SDL_HITTEST_RESIZE_TOP;
        if (bottom) return SDL_HITTEST_RESIZE_BOTTOM;
        if (left) return SDL_HITTEST_RESIZE_LEFT;
        if (right) return SDL_HITTEST_RESIZE_RIGHT;
    }
    if (spot != POGUE_OVERLAY_SPOT_TITLE) return SDL_HITTEST_NORMAL;
    h->on_title = true;
    h->title_at = *at;
    return SDL_HITTEST_DRAGGABLE;
}

static void title_pressed(PogueOverlaySDL3 *h)
{
    float d = density(h);
    Uint64 now = SDL_GetTicks();

    /* SDL can tell of one press twice on X11, from two of its events. On Wayland there is one, and two may be a double
     * click that waited for a slow frame */
    if (h->on_title && (h->wayland || now - h->pressed_at > 30))
        pogue_overlay_title_pressed(h->overlay, h->title_at.x * d, h->title_at.y * d);
    h->pressed_at = now;
}

/* On Wayland SDL doesn't tell of a press on the title at all, so a double click would go unseen. A second wl_pointer on
 * its connection gets the same events. Its functions run while SDL reads its events. libwayland-client is the one SDL
 * uses, found as SDL finds it; wayland-client.h isn't needed for these few calls, whose numbers are the protocol's. */
static void wayland_enter(void *data, void *pointer, Uint32 serial, void *surface, Sint32 x, Sint32 y)
{
    PogueOverlaySDL3 *h = data;

    (void)pointer, (void)serial, (void)x, (void)y;
    h->wl.on_window = surface == SDL_GetPointerProperty(SDL_GetWindowProperties(h->window),
                                                        SDL_PROP_WINDOW_WAYLAND_SURFACE_POINTER, NULL);
}

static void wayland_leave(void *data, void *pointer, Uint32 serial, void *surface)
{
    PogueOverlaySDL3 *h = data;

    (void)pointer, (void)serial, (void)surface;
    h->wl.on_window = false;
}

static void wayland_motion(void *data, void *pointer, Uint32 time, Sint32 x, Sint32 y)
{
    (void)data, (void)pointer, (void)time, (void)x, (void)y;
}

static void wayland_button(void *data, void *pointer, Uint32 serial, Uint32 time, Uint32 button, Uint32 down)
{
    PogueOverlaySDL3 *h = data;

    (void)pointer, (void)serial, (void)time;
    if (h->wl.on_window && button == 0x110 /* the left */ && down) title_pressed(h);
}

static void wayland_axis(void *data, void *pointer, Uint32 time, Uint32 axis, Sint32 value)
{
    (void)data, (void)pointer, (void)time, (void)axis, (void)value;
}

static void wayland_seat(void *data, void *seat, Uint32 can)
{
    static void (*const functions[])(void) = {
        (void (*)(void))wayland_enter, (void (*)(void))wayland_leave, (void (*)(void))wayland_motion,
        (void (*)(void))wayland_button, (void (*)(void))wayland_axis };
    PogueOverlaySDL3 *h = data;
    WaylandPointer *wl = &h->wl;

    if ((can & 1) && !wl->pointer && (wl->pointer = wl->request(seat, 0, wl->pointer_interface, 1, NULL)))
        wl->listen(wl->pointer, (void (**)(void))functions, h);
    else if (!(can & 1) && wl->pointer)
    {
        wl->destroy(wl->pointer);
        wl->pointer = NULL;
        wl->on_window = false;
    }
}

static void wayland_global(void *data, void *registry, Uint32 name, const char *interface, Uint32 version)
{
    static void (*const functions[])(void) = { (void (*)(void))wayland_seat };
    PogueOverlaySDL3 *h = data;
    WaylandPointer *wl = &h->wl;

    (void)version;
    if (wl->seat || SDL_strcmp(interface, "wl_seat")) return;
    if ((wl->seat = wl->request(registry, 0, wl->seat_interface, 1, name, "wl_seat", 1, NULL)))
        wl->listen(wl->seat, (void (**)(void))functions, h);
}

static void wayland_global_remove(void *data, void *registry, Uint32 name)
{
    (void)data, (void)registry, (void)name;
}

static void wayland_stop(PogueOverlaySDL3 *h)
{
    WaylandPointer *wl = &h->wl;

    if (wl->pointer) wl->destroy(wl->pointer);
    if (wl->seat) wl->destroy(wl->seat);
    if (wl->registry) wl->destroy(wl->registry);
    if (wl->library) SDL_UnloadObject(wl->library);
    SDL_zerop(wl);
}

static void wayland_start(PogueOverlaySDL3 *h)
{
    static void (*const functions[])(void) = {
        (void (*)(void))wayland_global, (void (*)(void))wayland_global_remove };
    WaylandPointer *wl = &h->wl;
    void *display = SDL_GetPointerProperty(SDL_GetWindowProperties(h->window), SDL_PROP_WINDOW_WAYLAND_DISPLAY_POINTER, NULL);
    const void *registry_interface;

    if (!display || !(wl->library = SDL_LoadObject("libwayland-client.so.0"))) return;
    *(SDL_FunctionPointer *)&wl->request = SDL_LoadFunction(wl->library, "wl_proxy_marshal_constructor_versioned");
    *(SDL_FunctionPointer *)&wl->listen = SDL_LoadFunction(wl->library, "wl_proxy_add_listener");
    *(SDL_FunctionPointer *)&wl->destroy = SDL_LoadFunction(wl->library, "wl_proxy_destroy");
    registry_interface = (const void *)SDL_LoadFunction(wl->library, "wl_registry_interface");
    wl->seat_interface = (const void *)SDL_LoadFunction(wl->library, "wl_seat_interface");
    wl->pointer_interface = (const void *)SDL_LoadFunction(wl->library, "wl_pointer_interface");
    if (!wl->request || !wl->listen || !wl->destroy || !registry_interface || !wl->seat_interface ||
        !wl->pointer_interface || !(wl->registry = wl->request(display, 1, registry_interface, 1, NULL)))
    {
        wayland_stop(h);
        return;
    }
    wl->listen(wl->registry, (void (**)(void))functions, h);
}

void pogue_overlay_sdl3_set_picture_size(PogueOverlaySDL3 *h, int width, int height)
{
    int bar;

    if (!h) return;
    if (h->window_changed) window_changed(h);
    bar = (int)(pogue_overlay_bar_height(h->overlay) / density(h) + 0.5f);
    h->wanted_width = width;
    h->wanted_height = height + bar;
    SDL_SetWindowSize(h->window, width, height + bar);
    h->window_changed = true;
}

void pogue_overlay_sdl3_set_scale(PogueOverlaySDL3 *h, float scale)
{
    int width, height, bar;

    if (!h || h->scale == scale) return;
    SDL_GetWindowSize(h->window, &width, &height);
    bar = (int)(pogue_overlay_bar_height(h->overlay) / density(h) + 0.5f);
    h->scale = scale;
    window_changed(h);
    if (h->has_bar && !(SDL_GetWindowFlags(h->window) & (SDL_WINDOW_FULLSCREEN | SDL_WINDOW_MAXIMIZED)))
        pogue_overlay_sdl3_set_picture_size(h, width, height - bar);
}

/* The title was dragged in full screen: back to a window, held where the title was. X11 lets it follow the pointer until
 * the button is let go; on Wayland the desktop places windows, and it can be dragged again from there. */
static void drag_out(PogueOverlaySDL3 *h, const PogueOverlayAction *action)
{
    SDL_SetWindowFullscreen(h->window, false);
    if (h->wayland) return;
    SDL_SyncWindow(h->window);
    h->dragging = true;
    h->drag_along = action->x;
    h->drag_down = action->y / density(h);
}

static void follow_pointer(PogueOverlaySDL3 *h)
{
    float x, y;
    int width, height;

    if (!(SDL_GetGlobalMouseState(&x, &y) & SDL_BUTTON_LMASK)) h->dragging = false;
    SDL_GetWindowSize(h->window, &width, &height);
    SDL_SetWindowPosition(h->window, (int)(x - h->drag_along * width), (int)(y - h->drag_down));
}

/* ---- the mouse */

static void show_cursor(PogueOverlaySDL3 *h, bool wanted)
{
    if (wanted && !SDL_CursorVisible())
    {
        SDL_ShowCursor();
        h->cursor_shown = true;
    }
    else if (!wanted && h->cursor_shown)
    {
        SDL_HideCursor();
        h->cursor_shown = false;
    }
}

static void menu_opened(PogueOverlaySDL3 *h)
{
    int i;

    /* the host lets go of everything: what goes up now isn't for the game */
    for (i = 0; i < MOST_PADS; i++) h->pads[i].seen = 0;
    h->relative_before = SDL_GetWindowRelativeMouseMode(h->window);
    h->grab_before = SDL_GetWindowMouseGrab(h->window);
    if (h->relative_before) SDL_SetWindowRelativeMouseMode(h->window, false);
    if (h->grab_before) SDL_SetWindowMouseGrab(h->window, false);
}

static void menu_closed(PogueOverlaySDL3 *h)
{
    h->let_go_again = true;   /* a host may ask SDL now where the sticks are, also of those it doesn't hear */
    if (h->relative_before) SDL_SetWindowRelativeMouseMode(h->window, true);
    if (h->grab_before) SDL_SetWindowMouseGrab(h->window, true);
    h->relative_before = h->grab_before = false;
}

/* ---- whose the controllers are. SDL's filter for events keeps from the whole program what isn't for it, so that a host need
 * not know. It runs in whichever thread SDL has something to tell in */

static Heard *find_heard(PogueOverlaySDL3 *h, SDL_JoystickID id)
{
    int i;

    for (i = 0; i < MOST_PADS; i++)
        if (h->heard[i].id == id) return &h->heard[i];
    return NULL;
}

static void mark(Uint64 *all, unsigned number, bool on)
{
    if (number >= 64) return;
    if (on) *all |= (Uint64)1 << number;
    else *all &= ~((Uint64)1 << number);
}

static bool SDLCALL keep_apart(void *data, SDL_Event *e)
{
    PogueOverlaySDL3 *h = data;
    bool passes = true;
    Heard *k;

    if (h->filter_before && !h->filter_before(h->filter_before_data, e)) return false;
    switch (e->type)
    {
    case SDL_EVENT_JOYSTICK_ADDED:
    case SDL_EVENT_JOYSTICK_REMOVED:
        SDL_SetAtomicInt(&h->pads_changed, 1);
        return true;
    case SDL_EVENT_JOYSTICK_AXIS_MOTION:
    case SDL_EVENT_JOYSTICK_BALL_MOTION:
    case SDL_EVENT_JOYSTICK_HAT_MOTION:
    case SDL_EVENT_JOYSTICK_BUTTON_DOWN:
    case SDL_EVENT_JOYSTICK_BUTTON_UP:
    case SDL_EVENT_GAMEPAD_AXIS_MOTION:
    case SDL_EVENT_GAMEPAD_BUTTON_DOWN:
    case SDL_EVENT_GAMEPAD_BUTTON_UP:
    case SDL_EVENT_GAMEPAD_TOUCHPAD_DOWN:
    case SDL_EVENT_GAMEPAD_TOUCHPAD_MOTION:
    case SDL_EVENT_GAMEPAD_TOUCHPAD_UP:
    case SDL_EVENT_GAMEPAD_SENSOR_UPDATE:
        break;
    default:
        return true;
    }
    /* (all of these have `which` in the same place) */
    SDL_LockSpinlock(&h->heard_lock);
    if (!h->given)
    {
        /* one that isn't known yet is looked at with the next frame */
        k = find_heard(h, e->jdevice.which);
        passes = k && (k->ours || k->letting_go);
        if (passes) switch (e->type)
        {
        case SDL_EVENT_JOYSTICK_BUTTON_DOWN:
        case SDL_EVENT_JOYSTICK_BUTTON_UP: mark(&k->buttons, e->jbutton.button, e->jbutton.down); break;
        case SDL_EVENT_JOYSTICK_HAT_MOTION: mark(&k->hats, e->jhat.hat, e->jhat.value != SDL_HAT_CENTERED); break;
        case SDL_EVENT_GAMEPAD_TOUCHPAD_DOWN:
        case SDL_EVENT_GAMEPAD_TOUCHPAD_UP:
            if (e->gtouchpad.touchpad < 4 && e->gtouchpad.finger < 8)
            {
                Uint32 bit = 1u << (e->gtouchpad.touchpad * 8 + e->gtouchpad.finger);

                k->fingers = e->type == SDL_EVENT_GAMEPAD_TOUCHPAD_DOWN ? k->fingers | bit : k->fingers & ~bit;
            }
            break;
        default: break;
        }
    }
    SDL_UnlockSpinlock(&h->heard_lock);
    return passes;
}

/* Where its sticks and triggers are now, or where they are when nobody touches them */
static void tell_axes(SDL_Joystick *joystick, SDL_JoystickID id, bool at_rest)
{
    int i, count = SDL_GetNumJoystickAxes(joystick);

    for (i = 0; i < count; i++)
    {
        SDL_Event e;

        SDL_zero(e);
        e.type = SDL_EVENT_JOYSTICK_AXIS_MOTION;
        e.jaxis.which = id;
        e.jaxis.axis = (Uint8)i;
        if (!at_rest) e.jaxis.value = SDL_GetJoystickAxis(joystick, i);
        else if (!SDL_GetJoystickAxisInitialState(joystick, i, &e.jaxis.value)) e.jaxis.value = 0;
        SDL_PushEvent(&e);
    }
}

/* The controller is another program's: everything on it is let go of here. SDL makes the gamepad's events of the joystick's */
static void let_go(PogueOverlaySDL3 *h, SDL_JoystickID id)
{
    SDL_Joystick *joystick = SDL_GetJoystickFromID(id);
    Heard before, *k;
    SDL_Event e;
    unsigned i;

    if (!joystick) return;
    SDL_LockJoysticks();      /* so that nothing it does comes in between */
    SDL_LockSpinlock(&h->heard_lock);
    if ((k = find_heard(h, id)))
    {
        before = *k;
        k->letting_go = true;
    }
    SDL_UnlockSpinlock(&h->heard_lock);
    if (k)
    {
        for (i = 0; i < 64; i++)
            if (before.buttons >> i & 1)
            {
                SDL_zero(e);
                e.type = SDL_EVENT_JOYSTICK_BUTTON_UP;
                e.jbutton.which = id;
                e.jbutton.button = (Uint8)i;
                SDL_PushEvent(&e);
            }
        for (i = 0; i < 64; i++)
            if (before.hats >> i & 1)
            {
                SDL_zero(e);
                e.type = SDL_EVENT_JOYSTICK_HAT_MOTION;
                e.jhat.which = id;
                e.jhat.hat = (Uint8)i;
                e.jhat.value = SDL_HAT_CENTERED;
                SDL_PushEvent(&e);
            }
        for (i = 0; i < 32; i++)
            if (before.fingers >> i & 1)
            {
                SDL_zero(e);
                e.type = SDL_EVENT_GAMEPAD_TOUCHPAD_UP;
                e.gtouchpad.which = id;
                e.gtouchpad.touchpad = (Sint32)i / 8;
                e.gtouchpad.finger = (Sint32)i % 8;
                SDL_PushEvent(&e);
            }
        tell_axes(joystick, id, true);
        SDL_LockSpinlock(&h->heard_lock);
        if ((k = find_heard(h, id))) k->letting_go = false;
        SDL_UnlockSpinlock(&h->heard_lock);
    }
    SDL_UnlockJoysticks();
    SDL_RumbleJoystick(joystick, 0, 0, 0);
}

bool pogue_overlay_sdl3_hears(PogueOverlaySDL3 *h, SDL_JoystickID id)
{
    bool ours;
    Heard *k;

    if (!h || h->given) return true;
    SDL_LockSpinlock(&h->heard_lock);
    ours = !(k = find_heard(h, id)) || k->ours;
    SDL_UnlockSpinlock(&h->heard_lock);
    return ours;
}

/* The menu has those that are heard */
static Pad *find_pad(PogueOverlaySDL3 *h, SDL_JoystickID id)
{
    int i;

    for (i = 0; i < MOST_PADS; i++)
        if (h->pads[i].id == id) return &h->pads[i];
    return NULL;
}

static Uint32 tell_pad(PogueOverlaySDL3 *h, const Pad *pad)
{
    if (pogue_overlay_sdl3_hears(h, pad->id)) return pogue_overlay_pad(h->overlay, pad->id, pad->buttons, pad->x, pad->y);
    pogue_overlay_pad_elsewhere(h->overlay, pad->id);
    return 0;
}

/* From here on its Xbox or PS button counts, if it is pressed anew */
static void home_anew(Pad *pad)
{
    SDL_zero(pad->home);
    pad->released = 0;
    pogue_controllers_home(&pad->home, false, false, SDL_GetTicks());
}

static void home_changed(PogueOverlaySDL3 *h, Pad *pad, Uint64 when)
{
    const Uint32 button = 1u << SDL_GAMEPAD_BUTTON_GUIDE;
    const bool down = (pad->buttons & button) != 0;

    /* SDL holds back that a short press is over, and then says that it is now: after a slow frame that is long ago */
    if (!down && pad->released) when = pad->released;
    if (!down) pad->released = 0;
    if (!pogue_controllers_home(&pad->home, down, (pad->buttons & ~button) || pad->triggers[0] || pad->triggers[1], SDL_NS_TO_MS(when)))
        return;
    if (pogue_overlay_has_input(h->overlay)) pogue_overlay_close(h->overlay);
    else pogue_overlay_open(h->overlay);
}

/* Looks at whose each is now */
static void look_at_pads(PogueOverlaySDL3 *h, bool anyway)
{
    int i, n, count = 0;
    SDL_JoystickID *ids;

    anyway |= SDL_SetAtomicInt(&h->pads_changed, 0) != 0;
    anyway |= pogue_controllers_changed(h->controllers);
    if (h->given || !(anyway || h->let_go_again) || !(ids = SDL_GetJoysticks(&count))) return;
    SDL_LockSpinlock(&h->heard_lock);
    for (i = 0; i < MOST_PADS; i++)
    {
        for (n = 0; n < count && ids[n] != h->heard[i].id; n++) { }
        if (n == count) SDL_zero(h->heard[i]);
    }
    SDL_UnlockSpinlock(&h->heard_lock);
    for (n = 0; n < count; n++)
    {
        Pad *pad = find_pad(h, ids[n]);
        /* (one that the program made itself is nobody else's) */
        bool ours = SDL_IsJoystickVirtual(ids[n]) || pogue_controllers_mine(h->controllers, SDL_GetJoystickPathForID(ids[n])), was, is_new;
        Heard *k;

        SDL_LockSpinlock(&h->heard_lock);
        k = find_heard(h, ids[n]);
        is_new = !k;
        if (!k && (k = find_heard(h, 0))) k->id = ids[n];
        was = k && k->ours;
        if (k) k->ours = ours;
        SDL_UnlockSpinlock(&h->heard_lock);
        if (!k) continue;
        if (pad && (is_new || ours != was))
        {
            tell_pad(h, pad);
            home_anew(pad);
        }
        if (!ours && (was || h->let_go_again)) let_go(h, ids[n]);
        else if (ours && !was && !is_new && SDL_GetJoystickFromID(ids[n])) tell_axes(SDL_GetJoystickFromID(ids[n]), ids[n], false);
    }
    h->let_go_again = false;
    SDL_free(ids);
}

/* ---- controllers */

/* Of a start that was given some: which are plugged in */
static void tell_own(PogueOverlaySDL3 *h)
{
    const char *paths[MOST_PADS];
    int i, count = 0;

    if (!h->given) return;
    for (i = 0; i < MOST_PADS; i++)
        if (h->pads[i].id && (paths[count] = SDL_GetGamepadPath(h->pads[i].gamepad))) count++;
    pogue_controllers_own(h->controllers, paths, count);
}

static void add_pad(PogueOverlaySDL3 *h, SDL_JoystickID id)
{
    Pad *pad = find_pad(h, 0);

    if (!id || find_pad(h, id) || !pad) return;
    SDL_zerop(pad);
    /* SDL counts how often it is opened, so the host's own is left alone */
    if (!(pad->gamepad = SDL_OpenGamepad(id))) return;
    pad->id = id;
    tell_own(h);
    tell_pad(h, pad);
    home_anew(pad);
}

static void remove_pad(PogueOverlaySDL3 *h, SDL_JoystickID id)
{
    Pad *pad = id ? find_pad(h, id) : NULL;

    if (!pad) return;
    SDL_CloseGamepad(pad->gamepad);
    SDL_zerop(pad);
    pogue_overlay_pad_removed(h->overlay, id);
    tell_own(h);
}

void pogue_overlay_sdl3_give(PogueOverlaySDL3 *h, const char *const *ids, int count)
{
    int i;

    if (!h) return;
    pogue_controllers_give(h->controllers, ids, count);
    SDL_LockSpinlock(&h->heard_lock);
    h->given = ids != NULL;
    SDL_UnlockSpinlock(&h->heard_lock);
    /* the host tells of its own, by their events */
    for (i = 0; h->given && i < MOST_PADS; i++) remove_pad(h, h->pads[i].id);
    if (pogue_controllers_background(h->controllers)) SDL_SetHint(SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS, "1");
    look_at_pads(h, true);
}

static bool pad_button(PogueOverlaySDL3 *h, const SDL_GamepadButtonEvent *e)
{
    Pad *pad = find_pad(h, e->which);
    Uint32 bit, visible;
    int style = POGUE_OVERLAY_PAD_XBOX;

    if (!pad || e->button >= 32) return pogue_overlay_has_input(h->overlay);
    bit = 1u << e->button;
    if (e->down)
    {
        switch (SDL_GetGamepadButtonLabel(pad->gamepad, SDL_GAMEPAD_BUTTON_SOUTH))
        {
        case SDL_GAMEPAD_BUTTON_LABEL_CROSS: style = POGUE_OVERLAY_PAD_PLAYSTATION; break;
        case SDL_GAMEPAD_BUTTON_LABEL_B: style = POGUE_OVERLAY_PAD_NINTENDO; break;
        default: break;
        }
        pogue_overlay_set_pad_style(h->overlay, style);
        pad->buttons |= bit;
        visible = tell_pad(h, pad);
        home_changed(h, pad, e->timestamp);
        if (!(visible & bit)) return true;
        pad->seen |= bit;
        return false;
    }
    pad->buttons &= ~bit;
    tell_pad(h, pad);
    home_changed(h, pad, e->timestamp);
    if (!(pad->seen & bit)) return true;
    pad->seen &= ~bit;
    return false;
}

static bool pad_axis(PogueOverlaySDL3 *h, const SDL_GamepadAxisEvent *e)
{
    Pad *pad = find_pad(h, e->which);

    if (pad && (e->axis == SDL_GAMEPAD_AXIS_LEFTX || e->axis == SDL_GAMEPAD_AXIS_LEFTY))
    {
        if (e->axis == SDL_GAMEPAD_AXIS_LEFTX) pad->x = e->value;
        else pad->y = e->value;
        tell_pad(h, pad);
    }
    if (pad && (e->axis == SDL_GAMEPAD_AXIS_LEFT_TRIGGER || e->axis == SDL_GAMEPAD_AXIS_RIGHT_TRIGGER))
    {
        pad->triggers[e->axis == SDL_GAMEPAD_AXIS_RIGHT_TRIGGER] = e->value > TRIGGER_HELD;
        home_changed(h, pad, e->timestamp);
    }
    return pogue_overlay_has_input(h->overlay);
}

/* ---- the battery. Some take a tenth of a second to answer, so a thread asks; SDL_GetPowerInfo is for the main thread */

static bool read_text(const char *folder, const char *name, char *text, size_t size)
{
    char path[256];
    SDL_IOStream *file;
    size_t length;

    SDL_snprintf(path, sizeof(path), "/sys/class/power_supply/%s/%s", folder, name);
    if (!(file = SDL_IOFromFile(path, "r"))) return false;
    length = SDL_ReadIO(file, text, size - 1);
    SDL_CloseIO(file);
    while (length && text[length - 1] == '\n') length--;
    text[length] = 0;
    return length > 0;
}

static SDL_EnumerationResult SDLCALL find_battery(void *data, const char *folder, const char *name)
{
    char text[32];
    int percent;

    (void)folder;
    if (!read_text(name, "type", text, sizeof(text)) || SDL_strcmp(text, "Battery")) return SDL_ENUM_CONTINUE;
    /* a controller's or a mouse's */
    if (read_text(name, "scope", text, sizeof(text)) && !SDL_strcmp(text, "Device")) return SDL_ENUM_CONTINUE;
    if (!read_text(name, "capacity", text, sizeof(text))) return SDL_ENUM_CONTINUE;
    percent = SDL_clamp(SDL_atoi(text), 0, 100);
    if (read_text(name, "status", text, sizeof(text)) && SDL_strcmp(text, "Discharging")) percent |= 256;
    *(int *)data = percent;
    return SDL_ENUM_SUCCESS;
}

static int SDLCALL battery_thread(void *data)
{
    int battery = -1;

    SDL_EnumerateDirectory("/sys/class/power_supply", find_battery, &battery);
    SDL_SetAtomicInt(&((PogueOverlaySDL3 *)data)->battery, battery);
    return 0;
}

static void read_battery(PogueOverlaySDL3 *h)
{
    if (h->battery_thread && SDL_GetThreadState(h->battery_thread) != SDL_THREAD_COMPLETE) return;
    SDL_WaitThread(h->battery_thread, NULL);
    h->battery_thread = SDL_CreateThread(battery_thread, "overlay battery", h);
    h->battery_at = SDL_GetTicks();
}

/* ---- events */

static bool is_touchpad(SDL_TouchID touch)
{
    SDL_TouchDeviceType type = SDL_GetTouchDeviceType(touch);

    return type == SDL_TOUCH_DEVICE_INDIRECT_ABSOLUTE || type == SDL_TOUCH_DEVICE_INDIRECT_RELATIVE;
}

static bool finger(PogueOverlaySDL3 *h, const SDL_TouchFingerEvent *e, Uint32 type)
{
    int width = 0, height = 0;
    float x, y;
    PogueOverlay *o = h->overlay;

    SDL_GetWindowSizeInPixels(h->window, &width, &height);
    x = e->x * width;
    y = e->y * height;
    switch (type)
    {
    case SDL_EVENT_FINGER_DOWN: return pogue_overlay_finger_down(o, e->fingerID, x, y);
    case SDL_EVENT_FINGER_MOTION: return pogue_overlay_finger_moved(o, e->fingerID, x, y);
    default: return pogue_overlay_finger_up(o, e->fingerID, x, y, type == SDL_EVENT_FINGER_CANCELED);
    }
}

bool pogue_overlay_sdl3_event(PogueOverlaySDL3 *h, const SDL_Event *e)
{
    PogueOverlay *o;
    SDL_WindowID window;
    float d;
    Pad *pad;

    if (!h) return false;
    o = h->overlay;
    window = SDL_GetWindowID(h->window);
    if (e->type >= SDL_EVENT_WINDOW_FIRST && e->type <= SDL_EVENT_WINDOW_LAST)
    {
        if (e->window.windowID != window) return false;
        h->window_changed = true;
        if (e->type == SDL_EVENT_WINDOW_HIT_TEST) title_pressed(h);
        if (e->type == SDL_EVENT_WINDOW_FOCUS_LOST) h->dragging = false;
        /* a desktop that takes its title bar off a moment later may give the window that room too: once, back again */
        if (e->type == SDL_EVENT_WINDOW_RESIZED && h->wanted_width && SDL_GetTicks() - h->attached_at < 1000 &&
            !(SDL_GetWindowFlags(h->window) & (SDL_WINDOW_FULLSCREEN | SDL_WINDOW_MAXIMIZED)) &&
            e->window.data1 == h->wanted_width && e->window.data2 != h->wanted_height)
        {
            SDL_SetWindowSize(h->window, h->wanted_width, h->wanted_height);
            h->wanted_width = 0;
        }
        if (e->type == SDL_EVENT_WINDOW_MOUSE_LEAVE)
        {
            h->on_title = false;
            h->mouse_ours = false;
            pogue_overlay_pointer_left(o);
        }
        return false;
    }
    switch (e->type)
    {
    case SDL_EVENT_SYSTEM_THEME_CHANGED:
        h->window_changed = true;
        return false;
    case SDL_EVENT_KEY_DOWN:
    case SDL_EVENT_KEY_UP:
        return e->key.windowID == window && pogue_overlay_key(o, e->key.scancode, e->key.down, e->key.repeat);
    case SDL_EVENT_TEXT_INPUT:
    case SDL_EVENT_TEXT_EDITING:
        return pogue_overlay_has_input(o);
    case SDL_EVENT_MOUSE_MOTION:
        if (e->motion.windowID != window) return false;
        if (e->motion.which == SDL_TOUCH_MOUSEID) return h->touch_ours;
        /* the game turns or aims with it: there is no pointer to be anywhere */
        if (SDL_GetWindowRelativeMouseMode(h->window)) return pogue_overlay_has_input(o);
        d = density(h);
        h->mouse_x = e->motion.x * d;
        h->mouse_y = e->motion.y * d;
        return h->mouse_ours = pogue_overlay_pointer_moved(o, h->mouse_x, h->mouse_y);
    case SDL_EVENT_MOUSE_BUTTON_DOWN:
    case SDL_EVENT_MOUSE_BUTTON_UP:
        if (e->button.windowID != window) return false;
        if (e->button.which == SDL_TOUCH_MOUSEID) return h->touch_ours;
        if (SDL_GetWindowRelativeMouseMode(h->window))
            /* the bar isn't under it, wherever it is */
            return pogue_overlay_pointer_button(o, e->button.button, e->button.down, -1, -1);
        d = density(h);
        return pogue_overlay_pointer_button(o, e->button.button, e->button.down, e->button.x * d, e->button.y * d);
    case SDL_EVENT_MOUSE_WHEEL:
        if (e->wheel.windowID != window) return false;
        return pogue_overlay_wheel(o, e->wheel.direction == SDL_MOUSEWHEEL_FLIPPED ? -e->wheel.y : e->wheel.y);
    case SDL_EVENT_FINGER_DOWN:
    case SDL_EVENT_FINGER_MOTION:
    case SDL_EVENT_FINGER_UP:
    case SDL_EVENT_FINGER_CANCELED:
        /* a touchpad's fingers aren't on the screen */
        if (e->tfinger.windowID != window || is_touchpad(e->tfinger.touchID))
            return pogue_overlay_has_input(o);
        return h->touch_ours = finger(h, &e->tfinger, e->type);
    case SDL_EVENT_GAMEPAD_ADDED:
        add_pad(h, e->gdevice.which);
        return false;
    case SDL_EVENT_GAMEPAD_REMOVED:
        remove_pad(h, e->gdevice.which);
        return false;
    case SDL_EVENT_GAMEPAD_BUTTON_DOWN:
    case SDL_EVENT_GAMEPAD_BUTTON_UP:
        return pad_button(h, &e->gbutton);
    case SDL_EVENT_GAMEPAD_AXIS_MOTION:
        return pad_axis(h, &e->gaxis);
    case SDL_EVENT_JOYSTICK_BUTTON_UP:
        /* (told before the gamepad's) */
        if ((pad = find_pad(h, e->jbutton.which)) && pad->buttons >> SDL_GAMEPAD_BUTTON_GUIDE & 1) pad->released = e->jbutton.timestamp;
        return pogue_overlay_has_input(o);
    case SDL_EVENT_JOYSTICK_AXIS_MOTION:
    case SDL_EVENT_JOYSTICK_BALL_MOTION:
    case SDL_EVENT_JOYSTICK_HAT_MOTION:
    case SDL_EVENT_JOYSTICK_BUTTON_DOWN:
    case SDL_EVENT_GAMEPAD_TOUCHPAD_DOWN:
    case SDL_EVENT_GAMEPAD_TOUCHPAD_MOTION:
    case SDL_EVENT_GAMEPAD_TOUCHPAD_UP:
    case SDL_EVENT_GAMEPAD_SENSOR_UPDATE:
        return pogue_overlay_has_input(o);
    default:
        return false;
    }
}

void pogue_overlay_sdl3_update(PogueOverlaySDL3 *h)
{
    Uint64 now;

    if (!h) return;
    now = SDL_GetTicks();
    if (h->window_changed) window_changed(h);
    look_at_pads(h, false);
    if (h->dragging) follow_pointer(h);
    pogue_overlay_tick(h->overlay, now);
    if (pogue_overlay_has_input(h->overlay))
    {
        int battery;

        if (now - h->battery_at >= BATTERY_EVERY) read_battery(h);
        battery = SDL_GetAtomicInt(&h->battery);
        pogue_overlay_set_battery(h->overlay, battery < 0 ? -1 : battery & 255, battery >= 256);
    }
    show_cursor(h, pogue_overlay_has_input(h->overlay) || h->mouse_ours);
}

bool pogue_overlay_sdl3_next_action(PogueOverlaySDL3 *h, PogueOverlayAction *action)
{
    if (!h) return false;
    while (pogue_overlay_next_action(h->overlay, action))
    {
        switch (action->type)
        {
        case POGUE_OVERLAY_MINIMIZE: SDL_MinimizeWindow(h->window); break;
        case POGUE_OVERLAY_SET_FULLSCREEN: SDL_SetWindowFullscreen(h->window, action->a != 0); break;
        case POGUE_OVERLAY_RESTORE: SDL_RestoreWindow(h->window); break;
        case POGUE_OVERLAY_DRAG_OUT: drag_out(h, action); break;
        case POGUE_OVERLAY_MENU_OPENED: menu_opened(h); return true;
        case POGUE_OVERLAY_MENU_CLOSED: menu_closed(h); return true;
        default: return true;
        }
    }
    return false;
}

SDL_WindowFlags pogue_overlay_sdl3_window_flags(PogueOverlay *overlay)
{
    return pogue_overlay_bar_height(overlay) > 0 ? SDL_WINDOW_BORDERLESS : 0;
}

PogueOverlaySDL3 *pogue_overlay_sdl3_attach(PogueOverlay *overlay, SDL_Window *window)
{
    PogueOverlaySDL3 *h;
    SDL_JoystickID *ids;
    const char *driver = SDL_GetCurrentVideoDriver();
    int i, count = 0, width, height;

    if (!window || !(h = SDL_calloc(1, sizeof(*h)))) return NULL;
    h->overlay = overlay;
    h->window = window;
    h->attached_at = SDL_GetTicks();
    h->controllers = pogue_controllers_new(NULL);
    h->wayland = driver && !SDL_strcmp(driver, "wayland");
    SDL_SyncWindow(window);   /* a window made for full screen may still be on its way there */
    window_changed(h);
    h->has_bar = pogue_overlay_bar_height(overlay) > 0;
    if (h->has_bar)
    {
        SDL_GetWindowSize(window, &width, &height);
        SDL_SetWindowBordered(window, false);
        SDL_SetWindowHitTest(window, hit_test, h);
        if (h->wayland) wayland_start(h);
        if (!(SDL_GetWindowFlags(window) & (SDL_WINDOW_FULLSCREEN | SDL_WINDOW_MAXIMIZED)))
            pogue_overlay_sdl3_set_picture_size(h, width, height);
    }
    SDL_SetAtomicInt(&h->battery, -1);
    read_battery(h);
    if (pogue_controllers_background(h->controllers)) SDL_SetHint(SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS, "1");
    look_at_pads(h, true);
    SDL_GetEventFilter(&h->filter_before, &h->filter_before_data);
    SDL_SetEventFilter(keep_apart, h);
    ids = SDL_GetGamepads(&count);
    for (i = 0; ids && i < count; i++) add_pad(h, ids[i]);
    SDL_free(ids);
    return h;
}

void pogue_overlay_sdl3_detach(PogueOverlaySDL3 *h)
{
    int i;

    if (!h) return;
    menu_closed(h);
    show_cursor(h, false);
    if (h->has_bar) SDL_SetWindowHitTest(h->window, NULL, NULL);
    wayland_stop(h);
    SDL_WaitThread(h->battery_thread, NULL);
    SDL_SetEventFilter(h->filter_before, h->filter_before_data);
    h->given = false;
    pogue_controllers_free(h->controllers);
    for (i = 0; i < MOST_PADS; i++) remove_pad(h, h->pads[i].id);
    SDL_free(h);
}
