/* The demo's two ways of drawing. The "game" is coloured rectangles, so it needs no shaders of its own. */
#ifndef DEMO_DRAW_H
#define DEMO_DRAW_H

#include <SDL3/SDL.h>

#include "pogue_overlay.h"

typedef struct Block {
    SDL_Rect at;              /* in the window, in pixels, inside it */
    float red, green, blue;
} Block;

typedef struct Frame {
    int width, height;        /* the window's, in pixels */
    const Block *blocks;
    int block_count;
    PogueOverlay *overlay;    /* null: the game alone */
    bool shot;                /* read the picture back */
    double overlay_ms;        /* out: what uploading and drawing the overlay took */
} Frame;

typedef struct Drawer {
    const char *name;
    SDL_WindowFlags flag;
    bool (*start)(SDL_Window *window, bool validate);
    /* Returns the picture if it was asked for. */
    SDL_Surface *(*draw)(Frame *frame);
    void (*stop)(void);
} Drawer;

extern const Drawer draw_gl, draw_vulkan;

#endif
