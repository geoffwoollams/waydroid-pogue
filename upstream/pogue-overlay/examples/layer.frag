#version 450
layout(push_constant) uniform Push { vec4 rect; float opacity; } push;
layout(set = 0, binding = 0) uniform sampler2D layer;
layout(location = 0) in vec2 at;
layout(location = 0) out vec4 colour;
void main() { colour = texture(layer, at) * push.opacity; }
