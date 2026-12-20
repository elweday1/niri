#version 100

//_DEFINES_

#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif

precision highp float;
#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif

uniform float alpha;
varying vec2 v_coords;

#if defined(DEBUG_FLAGS)
uniform float tint;
#endif

uniform float niri_scale;
uniform vec2 niri_geo_size;
uniform vec4 niri_corner_radius;
uniform mat3 niri_input_to_geo;
uniform vec2 niri_geo_to_tex_x;
uniform vec2 niri_geo_to_tex_y;
uniform float niri_clip_to_geometry;
uniform float niri_time;
uniform float niri_is_focused;
uniform float niri_is_urgent;
uniform float niri_is_minimized;
uniform float niri_is_floating;
uniform float niri_workspace_index;
uniform float niri_cursor_distance;
uniform float niri_gesture_progress;
uniform float niri_transition_progress;
uniform float niri_density;

float niri_rounding_alpha(vec2 coords, vec2 size, vec4 corner_radius);

// Sin-less white noise by David Hoskins (MIT License).
float niri_hash12(vec2 p) {
    vec3 p3 = fract(vec3(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

// Perceptual Rec.709 saturation adjustment.
vec3 niri_saturate(vec3 color, float sat) {
    const vec3 w = vec3(0.2126, 0.7152, 0.0722);
    return clamp(mix(vec3(dot(color, w)), color, sat), 0.0, 1.0);
}

// Exact rounded rectangle signed distance field in logical pixels (< 0 inside).
float niri_sd_rounded_box(vec2 p, vec2 b, vec4 r) {
    vec2 r_side = (p.x > 0.0) ? vec2(r.y, r.z) : vec2(r.x, r.w);
    float rad = (p.y > 0.0) ? r_side.y : r_side.x;
    vec2 q = abs(p) - b + vec2(rad);
    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - rad;
}

// Sample the window/layer surface texture shifted by `delta_px` logical pixels.
vec4 niri_sample_surface(vec2 delta_px) {
    vec2 uv = clamp(
        v_coords + niri_geo_to_tex_x * delta_px.x + niri_geo_to_tex_y * delta_px.y,
        vec2(0.0),
        vec2(1.0)
    );
    vec4 c = texture2D(tex, uv);
#if defined(NO_ALPHA)
    c = vec4(c.rgb, 1.0);
#endif
    return c;
}
