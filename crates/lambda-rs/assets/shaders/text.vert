#version 450

// The five rows match render::text::prepare::Instance.
layout(location = 0) in vec3 horizontal;
layout(location = 1) in vec3 vertical;
layout(location = 2) in vec3 region;
layout(location = 3) in vec3 height_alpha_mode;
layout(location = 4) in vec3 color;

layout(location = 0) out vec2 coordinates;
layout(location = 1) flat out vec4 paint;
layout(location = 2) flat out uint technique;

const vec2 corners[6] = vec2[](
  vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(1.0, 1.0),
  vec2(0.0, 0.0), vec2(1.0, 1.0), vec2(0.0, 1.0)
);

void main() {
  vec2 corner = corners[gl_VertexIndex];
  vec3 weights = vec3(1.0, corner);
  gl_Position = vec4(dot(horizontal, weights), dot(vertical, weights), 0.0, 1.0);
  coordinates = region.xy + corner * vec2(region.z, height_alpha_mode.x);
  paint = vec4(color, height_alpha_mode.y);
  technique = uint(height_alpha_mode.z);
}
