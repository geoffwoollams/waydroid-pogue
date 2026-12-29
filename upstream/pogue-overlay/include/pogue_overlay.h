/* pogue-overlay: an in-game menu and a title bar for programs that show one game.
 *
 * It knows nothing of windows or graphics: it takes events and returns pixels to draw over the game, and actions to do.
 * examples/minimal.c is a small host. With SDL3, sdl3/pogue_overlay_sdl3.h does most of this.
 *
 * - Use an overlay from one thread at a time.
 * - Texts are UTF-8. The overlay copies what it is given.
 * - Sizes and positions are in the window's pixels, from its top left.
 * - A function that returns "whether it is the overlay's" returns true if the game must not see the event.
 * - A null overlay is allowed everywhere: it does nothing, and everything is the game's.
 *
 * LGPL-3.0-or-later. */
#ifndef POGUE_OVERLAY_H
#define POGUE_OVERLAY_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct PogueOverlay PogueOverlay;

/* What it does when a controller is lost. */
enum {
    POGUE_OVERLAY_DISCONNECT_NOTHING = 0,
    POGUE_OVERLAY_DISCONNECT_OPEN = 1,       /* opens the menu, which pauses the game unless `pause` is off */
    POGUE_OVERLAY_DISCONNECT_PAUSE = 2       /* opens the menu and always pauses */
};

enum {
    POGUE_OVERLAY_THEME_AUTO = 0,            /* as pogue_overlay_set_dark says */
    POGUE_OVERLAY_THEME_LIGHT = 1,
    POGUE_OVERLAY_THEME_DARK = 2
};

typedef struct PogueOverlaySettings {
    uint32_t size;                           /* set by pogue_overlay_settings_init */
    uint32_t color;                          /* the accent: 0xRRGGBB */
    const char *language;                    /* "fr", "pt-BR"...; null: the desktop's */
    const char *title;                       /* the game's name */
    const char *icon;                        /* paths of PNG or JPEG pictures */
    const char *logo;                        /* the launcher's, at the top of the menu */
    const char *gamertag;
    const char *gamerpic;
    const char *font;                        /* for characters the built-in fonts lack; null: the system's */
    void (*log)(void *user, const char *line);  /* null: stderr */
    void *user;
    int32_t disconnect;                      /* POGUE_OVERLAY_DISCONNECT_* */
    int32_t theme;                           /* POGUE_OVERLAY_THEME_* */
    bool menu;
    bool bar;
    bool pause;                              /* opening the menu pauses the game */
    bool pause_item;                         /* ...and the player can change that. False if the game can't be paused */
    bool motion;                             /* the menu slides */
} PogueOverlaySettings;

/* Fills in the defaults, and what the POGUE_OVERLAY_* variables say. The texts are valid until the next call. */
void pogue_overlay_settings_init(PogueOverlaySettings *settings);

/* Settings may be null: the defaults and variables. Returns null only if something is badly wrong. */
PogueOverlay *pogue_overlay_new(const PogueOverlaySettings *settings);
void pogue_overlay_free(PogueOverlay *overlay);

/* Whether this runs in Steam's game mode, where there is no title bar. */
bool pogue_overlay_in_gamescope(void);

/* ---- each frame */

/* First: the time in milliseconds, from any clock that never goes back. */
void pogue_overlay_tick(PogueOverlay *overlay, uint64_t milliseconds);

enum {
    /* The menu has the input now: tell the game every key and button it holds is let go. */
    POGUE_OVERLAY_MENU_OPENED = 1,
    POGUE_OVERLAY_MENU_CLOSED = 2,
    POGUE_OVERLAY_SET_PAUSED = 3,            /* a: 1 pause the game and its sound, 0 go on */
    POGUE_OVERLAY_PAUSE_SETTING = 4,         /* a: whether the menu pauses from now on, for hosts that remember it */
    POGUE_OVERLAY_SAVE_STATE = 5,            /* a: the slot, from 0. Answer with pogue_overlay_state_result */
    POGUE_OVERLAY_LOAD_STATE = 6,            /* a: the slot. Answer with pogue_overlay_state_result */
    POGUE_OVERLAY_SET_VOLUME = 7,            /* a: 0 to 100 */
    POGUE_OVERLAY_SCREENSHOT = 8,            /* of the game alone. Answer with pogue_overlay_screenshot_result */
    POGUE_OVERLAY_HOST_ITEM = 9,             /* a: your item's id, b: which of its choices, or -1 */
    POGUE_OVERLAY_QUIT = 10,                 /* a: 0 from the menu, 1 with the bar's button */
    POGUE_OVERLAY_MINIMIZE = 11,
    POGUE_OVERLAY_SET_FULLSCREEN = 12,       /* a: 1 full screen, 0 a window */
    POGUE_OVERLAY_RESTORE = 13,              /* from maximised */
    /* The title was dragged in full screen: a window under the pointer. x: where along the title it is held, 0 to 1;
     * y: how far down it, in pixels. */
    POGUE_OVERLAY_DRAG_OUT = 14
};

typedef struct PogueOverlayAction {
    int32_t type;
    int32_t a, b;
    float x, y;
} PogueOverlayAction;

/* The next thing to do, until it returns false. */
bool pogue_overlay_next_action(PogueOverlay *overlay, PogueOverlayAction *action);

enum {
    POGUE_OVERLAY_LAYER_TINT = 0,            /* a small picture, stretched: draw it with linear filtering */
    POGUE_OVERLAY_LAYER_PANEL = 1,
    POGUE_OVERLAY_LAYER_BAR = 2,
    POGUE_OVERLAY_LAYER_COUNT = 3
};

/* A picture to draw over the game: premultiplied 0xAARRGGBB, so blend with (one, one minus source alpha). */
typedef struct PogueOverlayLayer {
    int32_t id;
    int32_t x, y, width, height;             /* where, in the window; may be partly outside */
    int32_t pixel_width, pixel_height;       /* of the picture: rows of pixel_width, with nothing between */
    const uint32_t *pixels;                  /* until the next call with this overlay */
    uint32_t generation;                     /* a new number: another picture, so make its texture anew */
    float opacity;                           /* of the whole picture */
    /* What changed since the last call, in the picture's pixels. Width 0: nothing. */
    int32_t changed_x, changed_y, changed_width, changed_height;
} PogueOverlayLayer;

/* What to draw, in order. Returns how many: 0 while everything is hidden. The changes are told once, so upload them even
 * if the frame isn't shown. */
int32_t pogue_overlay_layers(PogueOverlay *overlay, PogueOverlayLayer layers[POGUE_OVERLAY_LAYER_COUNT]);

/* In how many milliseconds the picture may change by itself, for hosts that wait while the game is paused; -1: never. */
int32_t pogue_overlay_next_change(PogueOverlay *overlay);

/* ---- the window */

/* The window's size in pixels, and the display's scale (1.0: 100 %). */
void pogue_overlay_set_size(PogueOverlay *overlay, int32_t width, int32_t height, float scale);
void pogue_overlay_set_window_state(PogueOverlay *overlay, bool fullscreen, bool maximized, bool focused);
void pogue_overlay_set_dark(PogueOverlay *overlay, bool dark);
/* Where the game's picture goes: under the bar in a window, else all of it. */
void pogue_overlay_picture_rect(PogueOverlay *overlay, int32_t *x, int32_t *y, int32_t *width, int32_t *height);
/* The bar's height in pixels, also while it is hidden; 0 without one. A window is this much higher than its game. */
int32_t pogue_overlay_bar_height(PogueOverlay *overlay);

enum { POGUE_OVERLAY_SPOT_PICTURE = 0, POGUE_OVERLAY_SPOT_TITLE = 1, POGUE_OVERLAY_SPOT_BUTTON = 2 };
/* What is at a point: the title is where a window is dragged. */
int32_t pogue_overlay_spot(PogueOverlay *overlay, float x, float y);
/* The title was pressed. Only if the desktop takes that press and the overlay isn't told of it: it finds double clicks. */
void pogue_overlay_title_pressed(PogueOverlay *overlay, float x, float y);

/* ---- input. Each returns whether it is the overlay's */

/* The menu is open: no input is the game's, whatever it is. */
bool pogue_overlay_has_input(PogueOverlay *overlay);
/* A key, by its USB number (SDL's scancode). */
bool pogue_overlay_key(PogueOverlay *overlay, uint32_t code, bool down, bool repeat);
bool pogue_overlay_pointer_moved(PogueOverlay *overlay, float x, float y);
void pogue_overlay_pointer_left(PogueOverlay *overlay);
/* 1: left, 2: middle, 3: right. */
bool pogue_overlay_pointer_button(PogueOverlay *overlay, uint32_t button, bool down, float x, float y);
/* More than 0: up. */
bool pogue_overlay_wheel(PogueOverlay *overlay, float up);
bool pogue_overlay_finger_down(PogueOverlay *overlay, uint64_t id, float x, float y);
bool pogue_overlay_finger_moved(PogueOverlay *overlay, uint64_t id, float x, float y);
bool pogue_overlay_finger_up(PogueOverlay *overlay, uint64_t id, float x, float y, bool cancelled);

/* A controller's buttons, by their place: SDL's gamepad buttons, 1 << SDL_GAMEPAD_BUTTON_*. A is the lowest of the four. */
enum {
    POGUE_OVERLAY_PAD_A = 1 << 0,
    POGUE_OVERLAY_PAD_B = 1 << 1,
    POGUE_OVERLAY_PAD_X = 1 << 2,
    POGUE_OVERLAY_PAD_Y = 1 << 3,
    POGUE_OVERLAY_PAD_BACK = 1 << 4,
    POGUE_OVERLAY_PAD_GUIDE = 1 << 5,
    POGUE_OVERLAY_PAD_START = 1 << 6,
    POGUE_OVERLAY_PAD_UP = 1 << 11,
    POGUE_OVERLAY_PAD_DOWN = 1 << 12,
    POGUE_OVERLAY_PAD_LEFT = 1 << 13,
    POGUE_OVERLAY_PAD_RIGHT = 1 << 14
};
/* A controller now, on every change or every frame: its buttons and left stick (-32768 to 32767, down and right are more
 * than 0). The first call connects it. Returns the buttons the game may see; its sticks and triggers it may see unless
 * pogue_overlay_has_input. */
uint32_t pogue_overlay_pad(PogueOverlay *overlay, uint32_t id, uint32_t buttons, int32_t left_x, int32_t left_y);
void pogue_overlay_pad_removed(PogueOverlay *overlay, uint32_t id);
/* It is another program's for now (controllers/pogue_controllers.h), which isn't losing it. pogue_overlay_pad has it back. */
void pogue_overlay_pad_elsewhere(PogueOverlay *overlay, uint32_t id);

enum { POGUE_OVERLAY_PAD_XBOX = 0, POGUE_OVERLAY_PAD_PLAYSTATION = 1, POGUE_OVERLAY_PAD_NINTENDO = 2 };
/* How the hints name the buttons. */
void pogue_overlay_set_pad_style(PogueOverlay *overlay, int32_t style);

/* ---- the menu */

void pogue_overlay_open(PogueOverlay *overlay);
void pogue_overlay_close(PogueOverlay *overlay);

void pogue_overlay_set_title(PogueOverlay *overlay, const char *title);
/* Pictures from memory: rows of width x 4 bytes, red, green, blue, alpha (not premultiplied). Null takes it away. */
void pogue_overlay_set_icon(PogueOverlay *overlay, int32_t width, int32_t height, const uint8_t *rgba);
void pogue_overlay_set_logo(PogueOverlay *overlay, int32_t width, int32_t height, const uint8_t *rgba);
void pogue_overlay_set_gamer(PogueOverlay *overlay, const char *tag, int32_t width, int32_t height, const uint8_t *rgba);

/* Save and Load State are in the menu once there are slots. */
void pogue_overlay_set_state_slots(PogueOverlay *overlay, int32_t count);
/* When a slot was saved, in seconds since 1970; 0: it is empty. */
void pogue_overlay_set_slot(PogueOverlay *overlay, int32_t slot, int64_t saved);
/* How the last SAVE_STATE or LOAD_STATE went, within 15 seconds. The menu closes once a state is loaded. */
void pogue_overlay_state_result(PogueOverlay *overlay, bool worked);

/* 0 to 100; -1: the host has none, and it isn't in the menu. */
void pogue_overlay_set_volume(PogueOverlay *overlay, int32_t volume);
/* Whether the host can take a screenshot. */
void pogue_overlay_set_screenshot(PogueOverlay *overlay, bool can);
void pogue_overlay_screenshot_result(PogueOverlay *overlay, bool worked);
/* 0 to 100; -1: no battery. */
void pogue_overlay_set_battery(PogueOverlay *overlay, int32_t percent, bool charging);
/* Another time than the clock's, as text; null: the clock's. */
void pogue_overlay_set_time(PogueOverlay *overlay, const char *time);

/* An item of the host's, such as changing discs. */
typedef struct PogueOverlayItem {
    uint32_t id;                             /* the same id again changes the item */
    const char *text;
    const char *detail;                      /* on the right; null: the choice chosen */
    const char *const *choices;              /* null: choosing the item is a HOST_ITEM at once */
    int32_t choice_count;
    int32_t chosen;                          /* -1: none */
    bool disabled;
} PogueOverlayItem;
void pogue_overlay_set_item(PogueOverlay *overlay, const PogueOverlayItem *item);
void pogue_overlay_remove_item(PogueOverlay *overlay, uint32_t id);

/* A text the overlay has in every language, with {number} filled in: "Change Disc", "Disc {number}", "On", "Off", "Empty".
 * Others come back as they are. Returns how many bytes it has; writes no more than `size`, with a 0 at the end. */
size_t pogue_overlay_text(PogueOverlay *overlay, const char *english, int32_t number, char *buffer, size_t size);

/* For a host's own texts, where it draws one character at a time and can't join letters or order them (Arabic, Hindi, Thai),
 * or has no font for them: each line of the text becomes one character of the private use area, which pogue_overlay_letter
 * draws. Text that any font for Europe's languages has comes back as it is. Lines wider than `across` times the letters' size
 * are broken, also at U+200B; 0: only where the text has line breaks. Returns how many bytes it has; writes no more than
 * `size`, with a 0 at the end. The same text gives the same characters. */
size_t pogue_overlay_prepare(PogueOverlay *overlay, const char *text, float across, char *buffer, size_t size);
typedef struct PogueOverlayLetter {
    int32_t left, top;                       /* from where the letter begins on the baseline; y down */
    int32_t width, height;
    float advance;                           /* to where the next one begins */
} PogueOverlayLetter;
/* Such a character, with letters of `size` pixels: how much of each pixel it covers, width * height bytes. A null `coverage`
 * only measures. False: it isn't one, or `room` is too small. */
bool pogue_overlay_letter(PogueOverlay *overlay, uint32_t character, float size, PogueOverlayLetter *letter,
                          uint8_t *coverage, size_t room);

#ifdef __cplusplus
}
#endif

#endif
