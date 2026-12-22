/* LGPL-3.0-or-later */
#include "pogue_overlay_gl.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <GL/gl.h>
#include <GL/glext.h>

#define FUNCTIONS(F) \
    F(PFNGLACTIVETEXTUREPROC, glActiveTexture) \
    F(PFNGLATTACHSHADERPROC, glAttachShader) \
    F(PFNGLBINDBUFFERPROC, glBindBuffer) \
    F(PFNGLBINDSAMPLERPROC, glBindSampler) \
    F(PFNGLBINDVERTEXARRAYPROC, glBindVertexArray) \
    F(PFNGLBLENDEQUATIONSEPARATEPROC, glBlendEquationSeparate) \
    F(PFNGLBLENDFUNCSEPARATEPROC, glBlendFuncSeparate) \
    F(PFNGLCOMPILESHADERPROC, glCompileShader) \
    F(PFNGLCREATEPROGRAMPROC, glCreateProgram) \
    F(PFNGLCREATESHADERPROC, glCreateShader) \
    F(PFNGLDELETEPROGRAMPROC, glDeleteProgram) \
    F(PFNGLDELETESHADERPROC, glDeleteShader) \
    F(PFNGLDELETEVERTEXARRAYSPROC, glDeleteVertexArrays) \
    F(PFNGLGENVERTEXARRAYSPROC, glGenVertexArrays) \
    F(PFNGLGETPROGRAMINFOLOGPROC, glGetProgramInfoLog) \
    F(PFNGLGETPROGRAMIVPROC, glGetProgramiv) \
    F(PFNGLGETUNIFORMLOCATIONPROC, glGetUniformLocation) \
    F(PFNGLLINKPROGRAMPROC, glLinkProgram) \
    F(PFNGLSHADERSOURCEPROC, glShaderSource) \
    F(PFNGLUNIFORM1FPROC, glUniform1f) \
    F(PFNGLUNIFORM1IPROC, glUniform1i) \
    F(PFNGLUNIFORM4FPROC, glUniform4f) \
    F(PFNGLUSEPROGRAMPROC, glUseProgram) \
    F(void (APIENTRY *)(GLenum, GLuint), glBindTexture_) \
    F(void (APIENTRY *)(GLboolean, GLboolean, GLboolean, GLboolean), glColorMask_) \
    F(void (APIENTRY *)(GLsizei, const GLuint *), glDeleteTextures_) \
    F(void (APIENTRY *)(GLenum), glDisable_) \
    F(void (APIENTRY *)(GLenum, GLint, GLsizei), glDrawArrays_) \
    F(void (APIENTRY *)(GLenum), glEnable_) \
    F(void (APIENTRY *)(GLsizei, GLuint *), glGenTextures_) \
    F(void (APIENTRY *)(GLenum, GLboolean *), glGetBooleanv_) \
    F(void (APIENTRY *)(GLenum, GLint *), glGetIntegerv_) \
    F(GLboolean (APIENTRY *)(GLenum), glIsEnabled_) \
    F(void (APIENTRY *)(GLenum, GLint), glPixelStorei_) \
    F(void (APIENTRY *)(GLenum, GLint, GLint, GLsizei, GLsizei, GLint, GLenum, GLenum, const void *), glTexImage2D_) \
    F(void (APIENTRY *)(GLenum, GLenum, GLint), glTexParameteri_) \
    F(void (APIENTRY *)(GLenum, GLint, GLint, GLint, GLsizei, GLsizei, GLenum, GLenum, const void *), glTexSubImage2D_) \
    F(void (APIENTRY *)(GLint, GLint, GLsizei, GLsizei), glViewport_)

/* the functions, found through `get`; a _ at the end keeps a name apart from gl.h's own */
struct Functions {
#define GCC_TYPE(type, name) __typeof__(type) name;
    FUNCTIONS(GCC_TYPE)
};

typedef struct Texture {
    GLuint name;
    uint32_t generation;
} Texture;

struct PogueOverlayGL {
    struct Functions f;
    GLuint program, vertex_array;
    GLint rect, opacity;
    bool es;
    Texture textures[POGUE_OVERLAY_LAYER_COUNT];
};

static const char VERTEX[] =
    "uniform vec4 rect;\n"
    "out vec2 at;\n"
    "void main() {\n"
    "    at = vec2(gl_VertexID & 1, gl_VertexID >> 1);\n"
    "    gl_Position = vec4(rect.xy + at * rect.zw, 0.0, 1.0);\n"
    "}\n";
/* 0xAARRGGBB is B, G, R, A in memory. Sent as RGBA and turned here, as OpenGL ES may not know BGRA */
static const char FRAGMENT[] =
    "in vec2 at;\n"
    "out vec4 colour;\n"
    "uniform sampler2D layer;\n"
    "uniform float opacity;\n"
    "void main() { colour = texture(layer, at).bgra * opacity; }\n";

static GLuint compile(struct Functions *f, bool es, GLenum type, const char *source)
{
    const char *parts[2] = { es ? "#version 300 es\nprecision highp float;\n" : "#version 330 core\n", source };
    GLuint shader = f->glCreateShader(type);

    f->glShaderSource(shader, 2, parts, NULL);
    f->glCompileShader(shader);
    return shader;
}

PogueOverlayGL *pogue_overlay_gl_new(PogueOverlayGLFunction (*get)(const char *))
{
    PogueOverlayGL *gl = calloc(1, sizeof(*gl));
    struct Functions *f;
    const GLubyte *(APIENTRY *get_string)(GLenum) = (const GLubyte *(APIENTRY *)(GLenum))get("glGetString");
    GLuint vertex, fragment;
    GLint linked = 0;
    char name[64];
    char log[512];

    if (!gl || !get_string) goto failed;
    f = &gl->f;
#define FIND(type, function) \
    snprintf(name, sizeof(name), "%s", #function); \
    if (name[strlen(name) - 1] == '_') name[strlen(name) - 1] = 0; \
    if (!(f->function = (__typeof__(f->function))get(name))) { fprintf(stderr, "pogue-overlay: no %s\n", name); goto failed; }
    FUNCTIONS(FIND)
    gl->es = !strncmp((const char *)get_string(GL_VERSION), "OpenGL ES", 9);
    vertex = compile(f, gl->es, GL_VERTEX_SHADER, VERTEX);
    fragment = compile(f, gl->es, GL_FRAGMENT_SHADER, FRAGMENT);
    gl->program = f->glCreateProgram();
    f->glAttachShader(gl->program, vertex);
    f->glAttachShader(gl->program, fragment);
    f->glLinkProgram(gl->program);
    f->glDeleteShader(vertex);
    f->glDeleteShader(fragment);
    f->glGetProgramiv(gl->program, GL_LINK_STATUS, &linked);
    if (!linked)
    {
        f->glGetProgramInfoLog(gl->program, sizeof(log), NULL, log);
        fprintf(stderr, "pogue-overlay: shaders: %s\n", log);
        f->glDeleteProgram(gl->program);
        goto failed;
    }
    gl->rect = f->glGetUniformLocation(gl->program, "rect");
    gl->opacity = f->glGetUniformLocation(gl->program, "opacity");
    f->glGenVertexArrays(1, &gl->vertex_array);
    return gl;

failed:
    free(gl);
    return NULL;
}

static void free_texture(PogueOverlayGL *gl, Texture *t)
{
    if (t->name) gl->f.glDeleteTextures_(1, &t->name);
    memset(t, 0, sizeof(*t));
}

void pogue_overlay_gl_free(PogueOverlayGL *gl)
{
    int i;

    if (!gl) return;
    for (i = 0; i < POGUE_OVERLAY_LAYER_COUNT; i++) free_texture(gl, &gl->textures[i]);
    gl->f.glDeleteVertexArrays(1, &gl->vertex_array);
    gl->f.glDeleteProgram(gl->program);
    free(gl);
}

/* to the texture unit that is active: what changed */
static void upload(PogueOverlayGL *gl, const PogueOverlayLayer *l)
{
    struct Functions *f = &gl->f;
    Texture *t = &gl->textures[l->id];

    if (t->name && t->generation != l->generation) free_texture(gl, t);
    f->glPixelStorei_(GL_UNPACK_ALIGNMENT, 4);
    f->glPixelStorei_(GL_UNPACK_SKIP_ROWS, 0);
    f->glPixelStorei_(GL_UNPACK_SKIP_PIXELS, 0);
    f->glPixelStorei_(GL_UNPACK_ROW_LENGTH, l->pixel_width);
    if (!t->name)
    {
        f->glGenTextures_(1, &t->name);
        t->generation = l->generation;
        f->glBindTexture_(GL_TEXTURE_2D, t->name);
        f->glTexParameteri_(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
        f->glTexParameteri_(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
        f->glTexParameteri_(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
        f->glTexParameteri_(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
        f->glTexImage2D_(GL_TEXTURE_2D, 0, GL_RGBA8, l->pixel_width, l->pixel_height, 0, GL_RGBA, GL_UNSIGNED_BYTE,
                         l->pixels);
        return;
    }
    f->glBindTexture_(GL_TEXTURE_2D, t->name);
    if (l->changed_width)
        f->glTexSubImage2D_(GL_TEXTURE_2D, 0, l->changed_x, l->changed_y, l->changed_width, l->changed_height, GL_RGBA,
                            GL_UNSIGNED_BYTE, l->pixels + (size_t)l->changed_y * l->pixel_width + l->changed_x);
}

void pogue_overlay_gl_draw(PogueOverlayGL *gl, PogueOverlay *overlay, int width, int height)
{
    static const GLenum switches[] = { GL_BLEND, GL_CULL_FACE, GL_DEPTH_TEST, GL_SCISSOR_TEST, GL_STENCIL_TEST, 0x8DB9 };
    static const GLenum unpacks[] = { GL_UNPACK_ALIGNMENT, GL_UNPACK_ROW_LENGTH, GL_UNPACK_SKIP_ROWS, GL_UNPACK_SKIP_PIXELS };
    PogueOverlayLayer layers[POGUE_OVERLAY_LAYER_COUNT];
    int count = pogue_overlay_layers(overlay, layers);
    bool used[POGUE_OVERLAY_LAYER_COUNT] = { false };
    struct Functions *f;
    GLint program, vertex_array, unpack_buffer, unit, texture, sampler, viewport[4], unpack[4];
    GLint blend[6];
    GLboolean mask[4], on[6];
    int i, switch_count;

    if (!gl) return;
    f = &gl->f;
    for (i = 0; i < count; i++) used[layers[i].id] = true;
    /* the menu closed: its memory goes */
    for (i = 0; i < POGUE_OVERLAY_LAYER_COUNT; i++)
        if (!used[i] && gl->textures[i].name) free_texture(gl, &gl->textures[i]);
    if (!count) return;

    switch_count = gl->es ? 5 : 6;   /* the last, GL_FRAMEBUFFER_SRGB, isn't OpenGL ES's */
    f->glGetIntegerv_(GL_CURRENT_PROGRAM, &program);
    f->glGetIntegerv_(GL_VERTEX_ARRAY_BINDING, &vertex_array);
    f->glGetIntegerv_(GL_PIXEL_UNPACK_BUFFER_BINDING, &unpack_buffer);
    f->glGetIntegerv_(GL_ACTIVE_TEXTURE, &unit);
    f->glGetIntegerv_(GL_VIEWPORT, viewport);
    f->glGetIntegerv_(GL_BLEND_SRC_RGB, &blend[0]);
    f->glGetIntegerv_(GL_BLEND_DST_RGB, &blend[1]);
    f->glGetIntegerv_(GL_BLEND_SRC_ALPHA, &blend[2]);
    f->glGetIntegerv_(GL_BLEND_DST_ALPHA, &blend[3]);
    f->glGetIntegerv_(GL_BLEND_EQUATION_RGB, &blend[4]);
    f->glGetIntegerv_(GL_BLEND_EQUATION_ALPHA, &blend[5]);
    f->glGetBooleanv_(GL_COLOR_WRITEMASK, mask);
    for (i = 0; i < 4; i++) f->glGetIntegerv_(unpacks[i], &unpack[i]);
    for (i = 0; i < switch_count; i++)
    {
        on[i] = f->glIsEnabled_(switches[i]);
        if (i) f->glDisable_(switches[i]);
    }
    f->glActiveTexture(GL_TEXTURE0);
    f->glGetIntegerv_(GL_TEXTURE_BINDING_2D, &texture);
    f->glGetIntegerv_(GL_SAMPLER_BINDING, &sampler);

    f->glEnable_(GL_BLEND);
    f->glBlendEquationSeparate(GL_FUNC_ADD, GL_FUNC_ADD);
    f->glBlendFuncSeparate(GL_ONE, GL_ONE_MINUS_SRC_ALPHA, GL_ONE, GL_ONE_MINUS_SRC_ALPHA);
    f->glColorMask_(GL_TRUE, GL_TRUE, GL_TRUE, GL_TRUE);
    f->glViewport_(0, 0, width, height);
    f->glBindSampler(0, 0);
    f->glBindBuffer(GL_PIXEL_UNPACK_BUFFER, 0);
    f->glBindVertexArray(gl->vertex_array);
    f->glUseProgram(gl->program);
    for (i = 0; i < count; i++)
    {
        const PogueOverlayLayer *l = &layers[i];

        upload(gl, l);
        /* OpenGL's top is 1, its bottom -1 */
        f->glUniform4f(gl->rect, 2.0f * l->x / width - 1, 1 - 2.0f * l->y / height, 2.0f * l->width / width,
                       -2.0f * l->height / height);
        f->glUniform1f(gl->opacity, l->opacity);
        f->glDrawArrays_(GL_TRIANGLE_STRIP, 0, 4);
    }

    f->glBindTexture_(GL_TEXTURE_2D, texture);
    f->glBindSampler(0, sampler);
    f->glActiveTexture(unit);
    f->glBindBuffer(GL_PIXEL_UNPACK_BUFFER, unpack_buffer);
    f->glBindVertexArray(vertex_array);
    f->glUseProgram(program);
    f->glViewport_(viewport[0], viewport[1], viewport[2], viewport[3]);
    f->glBlendFuncSeparate(blend[0], blend[1], blend[2], blend[3]);
    f->glBlendEquationSeparate(blend[4], blend[5]);
    f->glColorMask_(mask[0], mask[1], mask[2], mask[3]);
    for (i = 0; i < 4; i++) f->glPixelStorei_(unpacks[i], unpack[i]);
    for (i = 0; i < switch_count; i++) on[i] ? f->glEnable_(switches[i]) : f->glDisable_(switches[i]);
}
