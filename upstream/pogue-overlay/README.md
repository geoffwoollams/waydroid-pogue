# pogue-overlay

An in-game menu and a title bar for programs that show one game: emulators and other runners. They look and behave like
wine-pogue's, by controller, keyboard, mouse and touch, in 15 languages.

![The menu over the demo](docs/menu.png)

- **The menu** opens with View+B (Create+Circle, Minus+A) or Shift+Esc: resume, save and load states, volume, screenshot,
  pause, quit, and items of the host's own such as changing discs. While it is open no input reaches the game.
- **The title bar** has the game's name and picture, and buttons for the menu, minimise, full screen and close. It is above
  the picture in a window, and slides down in full screen when the pointer is at the top or on a swipe down from there. In
  Steam's game mode it is left out.

It draws into plain pixels, so it works with any graphics API. [DESIGN.md](DESIGN.md) says how and why.

## Try it

```bash
scripts/build.sh
```

This builds everything and runs the tests in a container (it needs Docker). `scripts/build.sh --here` uses this computer's
tools instead: cargo, cmake, ninja, SDL3, and the headers of OpenGL and Vulkan. Then:

```bash
build/pogue-overlay-demo --language ja
```

`--help` lists the demo's options.

## Use it

With CMake:

```cmake
add_subdirectory(pogue-overlay)
target_link_libraries(game PRIVATE pogue-overlay-sdl3)
```

That needs `cargo`. Without it, set `POGUE_OVERLAY_LIBRARY` to a `libpogue_overlay.a` that is already built. A program without
SDL3 links `pogue-overlay` and gives it the events itself: every function is described in
[include/pogue_overlay.h](include/pogue_overlay.h).

A whole host, with SDL3 and OpenGL ([examples/minimal.c](examples/minimal.c), which the tests build and run):

```c
#include <GL/gl.h>
#include <SDL3/SDL.h>

#include "pogue_overlay_gl.h"
#include "pogue_overlay_sdl3.h"

int main(void)
{
    SDL_Init(SDL_INIT_VIDEO | SDL_INIT_GAMEPAD);
    SDL_GL_SetAttribute(SDL_GL_CONTEXT_MAJOR_VERSION, 3);
    SDL_GL_SetAttribute(SDL_GL_CONTEXT_MINOR_VERSION, 3);
    SDL_GL_SetAttribute(SDL_GL_CONTEXT_PROFILE_MASK, SDL_GL_CONTEXT_PROFILE_CORE);
    PogueOverlay *overlay = pogue_overlay_new(NULL);   /* the POGUE_OVERLAY_* variables */
    SDL_Window *window = SDL_CreateWindow("My Game", 1280, 720, SDL_WINDOW_OPENGL | SDL_WINDOW_RESIZABLE |
                                          pogue_overlay_sdl3_window_flags(overlay));
    SDL_GLContext context = SDL_GL_CreateContext(window);

    PogueOverlaySDL3 *helper = pogue_overlay_sdl3_attach(overlay, window);
    PogueOverlayGL *gl = pogue_overlay_gl_new((PogueOverlayGLFunction (*)(const char *))SDL_GL_GetProcAddress);
    pogue_overlay_set_title(overlay, "My Game");

    bool running = true, paused = false;
    float red = 0;
    while (running)
    {
        SDL_Event event;
        while (SDL_PollEvent(&event))
        {
            if (pogue_overlay_sdl3_event(helper, &event)) continue;   /* the menu's or the bar's */
            if (event.type == SDL_EVENT_QUIT) running = false;
            /* the game's input goes here */
        }
        pogue_overlay_sdl3_update(helper);

        PogueOverlayAction action;
        while (pogue_overlay_sdl3_next_action(helper, &action))
        {
            if (action.type == POGUE_OVERLAY_SET_PAUSED) paused = action.a;
            if (action.type == POGUE_OVERLAY_QUIT) running = false;
            if (action.type == POGUE_OVERLAY_MENU_OPENED) { /* let go of all the game's keys and buttons */ }
        }

        int x, y, width, height, window_width, window_height;
        SDL_GetWindowSizeInPixels(window, &window_width, &window_height);
        pogue_overlay_picture_rect(overlay, &x, &y, &width, &height);
        glViewport(x, window_height - y - height, width, height);
        if (!paused) red = red < 1 ? red + 0.005f : 0;
        glClearColor(red, 0.3f, 0.5f, 1);   /* the game */
        glClear(GL_COLOR_BUFFER_BIT);

        pogue_overlay_gl_draw(gl, overlay, window_width, window_height);
        SDL_GL_SwapWindow(window);
    }

    pogue_overlay_gl_free(gl);
    pogue_overlay_sdl3_detach(helper);
    pogue_overlay_free(overlay);
    SDL_GL_DestroyContext(context);
    SDL_DestroyWindow(window);
    SDL_Quit();
    return 0;
}
```

For Vulkan there is [examples/pogue_overlay_vulkan.h](examples/pogue_overlay_vulkan.h) in place of `pogue_overlay_gl.h`. Both are
examples to copy into a host and change.

To get right in a host:

- **Let go of the game's input** on `MENU_OPENED`: every key and button it holds. The ups aren't sent to the game later.
- **Controllers that are read, not listened to:** `pogue_overlay_pad` returns the buttons the game may see. While
  `pogue_overlay_has_input` is true, give it no sticks or triggers either.
- **Save states:** tell it how many slots there are and when each was saved (`pogue_overlay_set_state_slots`,
  `pogue_overlay_set_slot`), and answer `SAVE_STATE` and `LOAD_STATE` with `pogue_overlay_state_result` within 15 seconds. The
  game may be paused then.
- **Screenshots** are of the game alone: skip drawing the overlay for that frame.
- **A game that can't be paused** (online): set `pause` and `pause_item` to false in the settings.
- **Window size:** the picture gets `pogue_overlay_picture_rect`; the helper makes the window higher for the bar.

## Settings

A launcher sets these variables. A host reads them with `pogue_overlay_settings_init` (or `pogue_overlay_new(NULL)`) and can
change any of them, or fill in what it knows itself.

| Variable | |
|---|---|
| `POGUE_OVERLAY` | `0`: no menu |
| `POGUE_OVERLAY_BAR` | `0`: no title bar |
| `POGUE_OVERLAY_TITLE` | the game's name |
| `POGUE_OVERLAY_ICON` | its picture, PNG or JPEG |
| `POGUE_OVERLAY_LOGO` | the launcher's logo, at the top of the menu; without one the game's picture is there |
| `POGUE_OVERLAY_COLOR` | the accent, `#4aa3ff` |
| `POGUE_OVERLAY_GAMERTAG`, `POGUE_OVERLAY_GAMERPIC` | the player's name and picture |
| `POGUE_OVERLAY_LANGUAGE` | `en`, `mi`, `zh-CN`, `fr`, `ru`, `es`, `pt-BR`, `de`, `ja`, `ko`, `it`, `pl`, `uk`, `tr` or `en-x-pirate`; else the desktop's |
| `POGUE_OVERLAY_PAUSE` | `0`: opening the menu doesn't pause the game (the player can change it) |
| `POGUE_OVERLAY_DISCONNECT` | when a controller is lost: `1` opens the menu, `pause` also pauses the game, `0` does nothing |
| `POGUE_OVERLAY_THEME` | the bar: `light`, `dark` or `auto` |
| `POGUE_OVERLAY_MOTION` | `0`: nothing slides or moves |
| `POGUE_OVERLAY_FONT` | a font file for characters the built-in ones lack, before the system's |

## Languages

Each is a gettext file in `i18n/`. Edit those; `i18n/pogue-overlay.pot` has the English texts and where they are seen. After
changing Chinese, Japanese or Korean run `scripts/fonts.py`, which puts the characters used into the built-in fonts: a test
fails if one is missing. To see every language as pictures:

```bash
cargo run --release --manifest-path core/Cargo.toml --example pictures -- /tmp/pictures
```

## Tests

`scripts/build.sh` runs the core's tests, then the demo on invisible X11 displays with the scripts in `tests/`, by OpenGL and
by Vulkan. What needs a desktop, such as dragging the window, runs on an invisible KWin of its own:

```bash
tests/hidden-desktop.sh wayland tests/desktop.py
```

```bash
tests/hidden-desktop.sh x11 tests/desktop.py
```

## What it costs

On a laptop, with the demo's picture at 1920x1080 and 60 frames a second:

| | |
|---|---|
| Added to a program | 2.8 MB, 0.45 MB of it fonts |
| While hidden | 0.002 ms a frame; no pixels are kept |
| While open | 0.45 ms a frame on average |
| Opening | 6 ms, once |
| Memory while open | 8 MB (4 MB at 1280x720, 32 MB at 3840x2160), and as much for textures; freed on closing |

`core/examples/measure.rs` and the demo's `measure` script command give these.

## Licence

LGPL 3 or later ([COPYING.LIB](COPYING.LIB)). Parts are from wine-pogue.

One term is added under section 7(b) of the GPL 3: the attribution **"Based on pogue-overlay by Geoff Woollams,
https://github.com/geoffwoollams/pogue-overlay"** must be kept in every copy, modified version and work based on it. [NOTICE](NOTICE)
says where.

What it includes from others is in
[THIRD-PARTY.md](THIRD-PARTY.md): all of it may be linked into GPL-2.0-only, GPL-3.0 and BSD programs. A program linked with
it statically has to let its users link it again with a changed overlay (LGPL 3, section 4): with public source it does.
