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

uniform float sauce_scale;
uniform vec2 sauce_geo_size;
uniform vec4 sauce_corner_radius;
uniform mat3 sauce_input_to_geo;
uniform vec2 sauce_geo_to_tex_x;
uniform vec2 sauce_geo_to_tex_y;
uniform float sauce_clip_to_geometry;
uniform float sauce_time;
uniform float sauce_is_focused;
uniform float sauce_is_urgent;
uniform float sauce_is_minimized;
uniform float sauce_is_floating;
uniform float sauce_workspace_index;
uniform float sauce_cursor_distance;
uniform float sauce_gesture_progress;
uniform float sauce_transition_progress;
uniform float sauce_density;
uniform vec3 sauce_accent_rgb;
uniform float sauce_light_mode;
uniform float sauce_reactive_energy;

float sauce_rounding_alpha(vec2 coords, vec2 size, vec4 corner_radius);

// Sin-less white noise by David Hoskins (MIT License).
float sauce_hash12(vec2 p) {
    vec3 p3 = fract(vec3(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

// Perceptual Rec.709 saturation adjustment.
vec3 sauce_saturate(vec3 color, float sat) {
    const vec3 w = vec3(0.2126, 0.7152, 0.0722);
    return clamp(mix(vec3(dot(color, w)), color, sat), 0.0, 1.0);
}

// Exact rounded rectangle signed distance field in logical pixels (< 0 inside).
float sauce_sd_rounded_box(vec2 p, vec2 b, vec4 r) {
    vec2 r_side = (p.x > 0.0) ? vec2(r.y, r.z) : vec2(r.x, r.w);
    float rad = (p.y > 0.0) ? r_side.y : r_side.x;
    vec2 q = abs(p) - b + vec2(rad);
    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - rad;
}

// Sample the window/layer surface texture shifted by `delta_px` logical pixels.
vec4 sauce_sample_surface(vec2 delta_px) {
    vec2 uv = clamp(
        v_coords + sauce_geo_to_tex_x * delta_px.x + sauce_geo_to_tex_y * delta_px.y,
        vec2(0.0),
        vec2(1.0)
    );
    vec4 c = texture2D(tex, uv);
#if defined(NO_ALPHA)
    c = vec4(c.rgb, 1.0);
#endif
    return c;
}
