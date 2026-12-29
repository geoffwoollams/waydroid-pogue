/* pogue-overlay for a program with an SDL3 window: gives the overlay SDL's events, and does what it asks of the window.
 *
 *     PogueOverlay *overlay = pogue_overlay_new(NULL);
 *     window = SDL_CreateWindow(title, 1280, 720, SDL_WINDOW_RESIZABLE | pogue_overlay_sdl3_window_flags(overlay));
 *     PogueOverlaySDL3 *helper = pogue_overlay_sdl3_attach(overlay, window);
 *     each frame:
 *         while (SDL_PollEvent(&event))
 *             if (!pogue_overlay_sdl3_event(helper, &event)) the game may see it
 *         pogue_overlay_sdl3_update(helper);
 *         while (pogue_overlay_sdl3_next_action(helper, &action)) pause, save, quit...
 *         draw the game in pogue_overlay_picture_rect, then pogue_overlay_layers
 *
 * Call it from the thread that handles the window's events. LGPL-3.0-or-later. */
#ifndef POGUE_OVERLAY_SDL3_H
#define POGUE_OVERLAY_SDL3_H

#include <SDL3/SDL.h>

#include "pogue_overlay.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef struct PogueOverlaySDL3 PogueOverlaySDL3;

/* Flags to make the window with: without the desktop's title bar, if the overlay has one. A window that has been made
 * already works too, but its own title bar may be seen for a moment. */
SDL_WindowFlags pogue_overlay_sdl3_window_flags(PogueOverlay *overlay);

/* With a bar, this takes the desktop's own title bar off the window and makes the window higher by the bar. Needs SDL's
 * video, and its gamepads for controllers. Returns null without memory. */
PogueOverlaySDL3 *pogue_overlay_sdl3_attach(PogueOverlay *overlay, SDL_Window *window);
/* Before the window goes. The overlay is still the caller's to free. */
void pogue_overlay_sdl3_detach(PogueOverlaySDL3 *helper);

/* Returns whether the event is the overlay's: the game must not see it. */
bool pogue_overlay_sdl3_event(PogueOverlaySDL3 *helper, const SDL_Event *event);
/* Once a frame, after the events. */
void pogue_overlay_sdl3_update(PogueOverlaySDL3 *helper);
/* As pogue_overlay_next_action, without those for the window, which it does. */
bool pogue_overlay_sdl3_next_action(PogueOverlaySDL3 *helper, PogueOverlayAction *action);

/* Makes the window as large as it must be for a picture of this size (in SDL's window units), with the bar above it. */
void pogue_overlay_sdl3_set_picture_size(PogueOverlaySDL3 *helper, int width, int height);
/* A scale other than the display's; 0: the display's. */
void pogue_overlay_sdl3_set_scale(PogueOverlaySDL3 *helper, float scale);

/* Controllers are for one program at a time (controllers/pogue_controllers.h): the window used last, also while another program's
 * is in front, unless they were given to a game. The helper sees to that by itself, once a frame: SDL has no events of a
 * controller that isn't for this program, and as it is lost, those of everything on it being let go.
 *
 * A start that was given controllers (as `--only-players` has it) says their ids here, right after pogue_overlay_sdl3_attach and
 * before it starts SDL's gamepads. A count of 0: it was given none. It has to keep to its own by itself: those are the ones whose
 * SDL_EVENT_GAMEPAD_ADDED it hands to pogue_overlay_sdl3_event. */
void pogue_overlay_sdl3_give(PogueOverlaySDL3 *helper, const char *const *ids, int count);
/* Whether this program hears the controller now. Only for what isn't an event: a game that isn't heard shouldn't make it rumble. */
bool pogue_overlay_sdl3_hears(PogueOverlaySDL3 *helper, SDL_JoystickID id);

#ifdef __cplusplus
}
#endif

#endif
