#version 450

layout(location = 0) in vec2 coordinates;
layout(location = 0) out vec4 color;
layout(set = 0, binding = 0) uniform texture2D image;
layout(set = 0, binding = 1) uniform sampler filtering;
layout(push_constant) uniform Inset {
  vec4 rectangle;
} inset;

// Sample the completed scene twice without rendering a second set of labels.
void main() {
  vec2 local = (coordinates - inset.rectangle.xy) / inset.rectangle.zw;
  vec2 edge = min(local, vec2(1.0) - local);
  float distance = min(edge.x, edge.y);
  vec2 source = distance >= 0.0 ? local : coordinates;
  color = texture(sampler2D(image, filtering), source);
  if (distance < 0.0 && distance > -0.005) {
    color = vec4(0.2, 0.88, 0.73, 1.0);
  }
}
