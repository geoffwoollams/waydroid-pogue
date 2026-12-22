#version 450
/* one layer: a rectangle of four corners */
layout(push_constant) uniform Push { vec4 rect; float opacity; } push;
layout(location = 0) out vec2 at;
void main() {
    at = vec2(gl_VertexIndex & 1, gl_VertexIndex >> 1);
    gl_Position = vec4(push.rect.xy + at * push.rect.zw, 0.0, 1.0);
}
