#version 450

layout(set = 0, binding = 0) uniform texture2D atlas_page;
layout(set = 0, binding = 1) uniform sampler page_sampler;

layout(location = 0) in vec2 coordinates;
layout(location = 1) flat in vec4 paint;
layout(location = 2) flat in uint technique;
layout(location = 0) out vec4 output_color;

void main() {
  float value = texture(sampler2D(atlas_page, page_sampler), coordinates).r;
  // Both world and screen transforms preserve uniform scale. Rotation
  // changes the direction of a screen pixel while preserving its length.
  vec2 extent = vec2(textureSize(sampler2D(atlas_page, page_sampler), 0));
  // The field saturates eight texels from the contour. A wider filter
  // would turn even saturated exterior samples partially opaque.
  float texels_per_pixel = clamp(length(dFdx(coordinates * extent)), 1e-6, 16.0);
  float distance_pixels = (value - 0.5) * 16.0 / texels_per_pixel;
  float coverage = technique == 0u
    ? value : clamp(0.5 + distance_pixels, 0.0, 1.0);
  float alpha = paint.a * coverage;
  output_color = vec4(paint.rgb * alpha, alpha);
}
