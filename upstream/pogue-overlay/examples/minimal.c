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
