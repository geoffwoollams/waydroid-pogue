/* Draws pogue-overlay's layers with OpenGL 3.3, OpenGL ES 3.0 or later. An example to copy into a host and change.
 * LGPL-3.0-or-later. */
#ifndef POGUE_OVERLAY_GL_H
#define POGUE_OVERLAY_GL_H

#include "pogue_overlay.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef struct PogueOverlayGL PogueOverlayGL;
typedef void (*PogueOverlayGLFunction)(void);

/* With the context current. `get` finds OpenGL's functions, as SDL_GL_GetProcAddress does. Null if it can't. */
PogueOverlayGL *pogue_overlay_gl_new(PogueOverlayGLFunction (*get)(const char *name));
void pogue_overlay_gl_free(PogueOverlayGL *gl);
/* Into the framebuffer that is bound, of this size in pixels. OpenGL's state is as before after it. */
void pogue_overlay_gl_draw(PogueOverlayGL *gl, PogueOverlay *overlay, int width, int height);

#ifdef __cplusplus
}
#endif

#endif
