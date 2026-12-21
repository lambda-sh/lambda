#version 450
layout(set = 0, binding = 0) uniform Camera {
  mat4 view_projection;
} camera;

vec2 positions[3];

void main() {
  positions[0] = vec2(0.0, -0.5);
  positions[1] = vec2(-0.5, 0.5);
  positions[2] = vec2(0.5, 0.5);

  vec2 pos = positions[gl_VertexIndex];
  gl_Position = camera.view_projection * vec4(pos, 0.0, 1.0);
}
