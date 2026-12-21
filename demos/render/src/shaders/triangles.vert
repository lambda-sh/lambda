#version 450
layout(set = 0, binding = 0) uniform Camera {
  mat4 view_projection;
} camera;

layout(push_constant) uniform PushConstant {
  vec4 color;
  vec2 pos;
  vec2 scale;
} pcs;

layout(location = 0) out vec4 vertex_color;

vec2 positions[3] = vec2[](
  vec2(0.0, -0.5),
  vec2(-0.5, 0.5),
  vec2(0.5, 0.5)
);

void main() {
  vec2 position = positions[gl_VertexIndex] * pcs.scale;
  vertex_color = pcs.color;
  gl_Position = camera.view_projection * vec4(position + pcs.pos, 0.0, 1.0);
}
