#version 450

// Vanilla `rendertype_end_portal.vsh`: the face in clip space, and its
// screen position for the fragment shader's projected layers.

#include "fog.glsl"

#include "camera_ubo.glsl"

// A face an instance: its block's corner and its side.
layout(location = 0) in vec3 origin;
layout(location = 1) in uint side;

layout(location = 0) out vec4 tex_proj;
layout(location = 1) flat out int portal_layers;
layout(location = 2) out float fog;
layout(location = 3) flat out vec3 fog_tint;

// `AbstractEndPortalRenderer`'s cube, by `Direction` (down, up, north, south,
// west, east).
const vec3[] CORNERS = vec3[](
    vec3(0, 0, 0), vec3(1, 0, 0), vec3(1, 0, 1), vec3(0, 0, 1),
    vec3(0, 1, 1), vec3(1, 1, 1), vec3(1, 1, 0), vec3(0, 1, 0),
    vec3(0, 1, 0), vec3(1, 1, 0), vec3(1, 0, 0), vec3(0, 0, 0),
    vec3(0, 0, 1), vec3(1, 0, 1), vec3(1, 1, 1), vec3(0, 1, 1),
    vec3(0, 0, 0), vec3(0, 0, 1), vec3(0, 1, 1), vec3(0, 1, 0),
    vec3(1, 1, 0), vec3(1, 1, 1), vec3(1, 0, 1), vec3(1, 0, 0)
);
const uint[] TRIANGLES = uint[](0, 1, 2, 0, 2, 3);

// Vanilla `projection_from_position` (projection.glsl).
vec4 projection_from_position(vec4 pos) {
    vec4 projection = pos * 0.5;
    projection.xy = vec2(projection.x + projection.w, projection.y + projection.w);
    projection.zw = pos.zw;
    return projection;
}

void main() {
    bool gateway = side >= 8u;
    vec3 corner = CORNERS[(side & 7u) * 4u + TRIANGLES[gl_VertexIndex]];
    if (!gateway) {
        // The end portal is a slab.
        corner.y = mix(0.375, 0.75, corner.y);
    }
    // Anchor-relative in, eye-relative for `view_proj`.
    vec3 rel = origin + corner - camera_pos.xyz;
    gl_Position = view_proj * vec4(rel, 1.0);
    tex_proj = projection_from_position(gl_Position);
    portal_layers = gateway ? 16 : 15;
    fog = total_fog_value(rel, fog_env, camera_pos.w, fog_color.w);
    fog_tint = fog_color.rgb;
}
