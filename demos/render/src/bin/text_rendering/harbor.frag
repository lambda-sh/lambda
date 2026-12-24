#version 450

layout(location = 0) in vec2 coordinates;
layout(location = 0) out vec4 color;

layout(push_constant) uniform Harbor {
  vec4 surface;  // Physical extent, panel width and display scale.
  vec4 across;   // World origin and vector across the surface.
  vec4 down;     // World vector down the surface and player pixel position.
  vec4 overlay;  // Opaque for scissored selection and caret draws.
} scene;

// Shade blocks, channels and piers on the same world plane as the road name.
vec3 chart(vec2 world) {
  vec2 block = abs(mod(world + vec2(50, 0), vec2(100, 72)) - vec2(50, 36));
  float channel = abs(world.x - 105.0 + world.y * 0.45);
  bool water = channel < 71.0 || abs(world.y) > 238.0;
  vec3 land = mix(vec3(0.024, 0.084, 0.125), vec3(0.042, 0.14, 0.17),
                  step(block.x, 45.0) * step(block.y, 31.0));
  if (block.x < 40.0 && block.y < 26.0) {
    land *= 0.76;
  }
  vec3 sea = mix(vec3(0.006, 0.051, 0.095), vec3(0.009, 0.081, 0.13),
                 smoothstep(25.0, 70.0, channel));
  if (channel > 44.0 && abs(world.y) < 200.0 && block.y < 5.0) {
    sea = vec3(0.07, 0.23, 0.25);
  }
  vec3 base = water ? sea : land;
  if (abs(world.y) < 19.0) {
    base = abs(world.y) > 17.5 ? vec3(0.15, 0.51, 0.47)
                               : vec3(0.014, 0.048, 0.078);
  }
  return base;
}

// Render the panel and harbor once, then fill clipped selection rectangles.
void main() {
  vec2 pixel = coordinates * scene.surface.xy;
  float scale = scene.surface.w;
  vec2 world = scene.across.xy + coordinates.x * scene.across.zw
             + coordinates.y * scene.down.xy;
  vec3 base = chart(world);
  float radius = length((pixel - scene.down.zw) / scale + vec2(0, 9));
  if (radius < 5.0 || abs(radius - 9.0) < 0.9) {
    base = vec3(1.0, 0.62, 0.15);
  }
  if (pixel.x < scene.surface.z) {
    float row = pixel.y / scale;
    float edge = min(abs(row - 106.0), min(abs(row - 271.0), abs(row - 438.0)));
    base = vec3(0.009, 0.018, 0.038);
    if (edge < 0.6 && min(pixel.x, scene.surface.z - pixel.x) > 28.0 * scale) {
      base = vec3(0.042, 0.085, 0.135);
    }
  }
  color = mix(vec4(base, 1), scene.overlay, scene.overlay.a);
}
