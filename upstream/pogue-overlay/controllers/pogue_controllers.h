/* Which of the games that are open a controller is for. Every program that keeps to this says in a folder they share, for each
 * of its windows, whether it is in front and which controllers it was given:
 *   - a controller that was given to a game is that game's, whatever window is in front, and no other's;
 *   - every other controller is for the window used last, of those that weren't given any.
 * Where that can't be known (the folder can't be written, no window yet, a desktop that doesn't tell), a program has them.
 *
 *     PogueControllers *c = pogue_controllers_new(NULL);
 *     pogue_controllers_give(c, ids, count);           only if the player chose controllers for this start
 *     pogue_controllers_window(c, 1);                  whenever the window comes to the front, 0 when it no longer is
 *     loop: wait for pogue_controllers_fd
 *         if (pogue_controllers_changed(c)) ask pogue_controllers_mine again for each device
 *
 * A device is what the program opens: /dev/input/event7, /dev/hidraw3, or 1-2:1.0 as libusb has it (SDL_GetJoystickPathForID gives
 * any of them). One controller is the same one by all of these. Any thread may call these. A null PogueControllers is a program
 * that is alone. With SDL3, pogue_overlay_sdl3.h does all this. Linux only. LGPL-3.0-or-later. */
#ifndef POGUE_CONTROLLERS_H
#define POGUE_CONTROLLERS_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define POGUE_CONTROLLERS_ID 80   /* room for an id */
#define POGUE_CONTROLLERS_START 64

typedef enum PogueControllersAnswer {
    POGUE_CONTROLLERS_ELSEWHERE,  /* another start was given it, or this one was given others: as if it were unplugged */
    POGUE_CONTROLLERS_AT_REST,    /* another window was used last: it is there, and nothing on it is held */
    POGUE_CONTROLLERS_YES
} PogueControllersAnswer;

typedef struct PogueControllers PogueControllers;

/* `runtime`: the folder the shared one is in; null: $XDG_RUNTIME_DIR. Null only without memory. The others hear nothing of a program
 * that only asks: not before pogue_controllers_window or pogue_controllers_give. */
PogueControllers *pogue_controllers_new(const char *runtime);
void pogue_controllers_free(PogueControllers *c);

/* A start of a game can be many programs. They count as one if they have the same name for it, from $POGUE_START, which whoever starts
 * the game sets anew each time: what one of them was given is all of theirs, and one that is in front brings the start there. This
 * sets it for the program that does that, and for those that shouldn't have what they inherited (null: none). Letters, digits, `.`,
 * `_` and `-`. */
void pogue_controllers_start(PogueControllers *c, const char *name);

/* Whether this program's window is in front: 1 or 0, or -1 as long as it has none or it isn't known. */
void pogue_controllers_window(PogueControllers *c, int front);
/* Whether to listen while the window isn't in front. Not when a Pogue started this that doesn't keep to these rules (it sets
 * POGUE_OVERLAY_LANGUAGE, but not POGUE_CONTROLLERS=1): its library would hear the same buttons. Given ones are always heard. */
bool pogue_controllers_background(PogueControllers *c);

/* The controllers this start was given, by their ids (`keyboard` is passed over). From then on it has these and no others, also
 * while they are unplugged. A count of 0: it has none. A null `ids`: none were given, as at first. */
void pogue_controllers_give(PogueControllers *c, const char *const *ids, int count);

/* Which devices the given ids are. Either the program finds that out by itself, and says which of its own are plugged in ... */
void pogue_controllers_own(PogueControllers *c, const char *const *devices, int count);
/* ... or it says which controllers are plugged in at all, each time that changes, and it is found out here. Only for those in
 * /dev/input. One of the programs of a start is enough, for as long as the game runs: a controller that is plugged in again is
 * another device, and is known by its serial number, or else by its socket. */
void pogue_controllers_plugged(PogueControllers *c, const char *const *devices, int count);
/* The id of one of those: SDL's GUID of it, and #2, #3... for more of the same kind. An id as SDL's programs have it is taken by
 * `give` too, if it is another way to say the same. Returns false while it can't be told which of several alike it is. */
bool pogue_controllers_id(PogueControllers *c, const char *device, char id[POGUE_CONTROLLERS_ID]);

/* Whether this program may hear the device now. What was held on one it loses has to be let go of. */
bool pogue_controllers_mine(PogueControllers *c, const char *device);
/* The same with its reason, for the start of that name; null: this program's own. For one that nobody knows (""): ELSEWHERE if any
 * start was given it, or else YES. */
PogueControllersAnswer pogue_controllers_ask(PogueControllers *c, const char *start, const char *device);

/* Readable when the answers may have changed, also when only time has passed; -1: ask pogue_controllers_changed every 2 seconds. Wait
 * for it beside the devices, and look at it first: one that sends without a pause is always readable too. */
int pogue_controllers_fd(PogueControllers *c);
/* How many milliseconds until they may have changed by that; -1: they won't. Only for a program that can't wait for the descriptor. */
int pogue_controllers_wait(PogueControllers *c);
/* Reads the news. Returns whether the answers may be others. */
bool pogue_controllers_changed(PogueControllers *c);

/* The Xbox or PS button (BTN_MODE, SDL_GAMEPAD_BUTTON_GUIDE) opens the menu too, and closes it: pressed shortly and by itself, as it
 * is let go. Held for longer it switches many controllers off, and with another button it means something to them. While Steam runs
 * the button is Steam's, and where that can't be known it is taken to run; POGUE_OVERLAY_HOME_WITH_STEAM=1: the button is the menu's
 * anyway. Each controller has one of these, all zeros at first. */
typedef struct PogueControllersHome {
    uint64_t arrived, pressed;
    bool there, down, alone;
} PogueControllersHome;

/* Once when the controller arrives, with what is held on it then, and with each change of its buttons, in their order: whether that
 * button is down, whether any other is (a trigger too), and when, in milliseconds by any clock that never goes back. Returns whether
 * to open the menu now, or to close it if it is open. A controller that becomes another program's has to start with zeros again when
 * it is back. */
bool pogue_controllers_home(PogueControllersHome *home, bool down, bool others, uint64_t milliseconds);

#ifdef __cplusplus
}
#endif

#endif
