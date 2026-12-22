/* LGPL-3.0-or-later */
#include <GL/gl.h>

#include "draw.h"
#include "pogue_overlay_gl.h"

static SDL_Window *window;
static SDL_GLContext context;
static PogueOverlayGL *layers;

static bool start(SDL_Window *w, bool validate)
{
    (void)validate;
    window = w;
    SDL_GL_SetAttribute(SDL_GL_CONTEXT_MAJOR_VERSION, 3);
    SDL_GL_SetAttribute(SDL_GL_CONTEXT_MINOR_VERSION, 3);
    SDL_GL_SetAttribute(SDL_GL_CONTEXT_PROFILE_MASK, SDL_GL_CONTEXT_PROFILE_CORE);
    if (!(context = SDL_GL_CreateContext(window))) return false;
    SDL_GL_SetSwapInterval(1);
    return (layers = pogue_overlay_gl_new((PogueOverlayGLFunction (*)(const char *))SDL_GL_GetProcAddress)) != NULL;
}

static SDL_Surface *draw(Frame *f)
{
    SDL_Surface *shot = NULL;
    Uint64 before;
    int i;

    glDisable(GL_SCISSOR_TEST);
    glClearColor(0, 0, 0, 1);
    glClear(GL_COLOR_BUFFER_BIT);
    glEnable(GL_SCISSOR_TEST);
    for (i = 0; i < f->block_count; i++)
    {
        const Block *b = &f->blocks[i];

        glScissor(b->at.x, f->height - b->at.y - b->at.h, b->at.w, b->at.h);
        glClearColor(b->red, b->green, b->blue, 1);
        glClear(GL_COLOR_BUFFER_BIT);
    }
    before = SDL_GetTicksNS();
    if (f->overlay) pogue_overlay_gl_draw(layers, f->overlay, f->width, f->height);
    f->overlay_ms = (SDL_GetTicksNS() - before) / 1e6;
    if (f->shot && (shot = SDL_CreateSurface(f->width, f->height, SDL_PIXELFORMAT_RGBX32)))
    {
        glPixelStorei(GL_PACK_ALIGNMENT, 4);
        glReadPixels(0, 0, f->width, f->height, GL_RGBA, GL_UNSIGNED_BYTE, shot->pixels);
        SDL_FlipSurface(shot, SDL_FLIP_VERTICAL);
    }
    SDL_GL_SwapWindow(window);
    return shot;
}

static void stop(void)
{
    pogue_overlay_gl_free(layers);
    SDL_GL_DestroyContext(context);
}

const Drawer draw_gl = { "OpenGL", SDL_WINDOW_OPENGL, start, draw, stop };
