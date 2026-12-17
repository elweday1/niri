precision highp float;

#if defined(DEBUG_FLAGS)
uniform float niri_tint;
#endif

varying vec2 niri_v_coords;
uniform vec2 niri_size;
uniform float niri_scale;
uniform float niri_alpha;

uniform sampler2D niri_tex_blur;
uniform sampler2D niri_tex_sharp;
uniform sampler2D niri_tex_ambient;
uniform float niri_ambient_is_linear;

uniform mat3 niri_input_to_geo;
uniform mat3 niri_v_to_tex;
uniform vec2 niri_geo_to_tex_x;
uniform vec2 niri_geo_to_tex_y;
uniform vec2 niri_geo_size;
uniform vec4 niri_corner_radius;
uniform vec2 niri_tex_uv_min;
uniform vec2 niri_tex_uv_max;

uniform float niri_time;
uniform float niri_noise;
uniform float niri_saturation;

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
// Corner radius order matches Niri: (x=TL, y=TR, z=BR, w=BL), y+ is down.
float niri_sd_rounded_box(vec2 p, vec2 b, vec4 r) {
    vec2 r_side = (p.x > 0.0) ? vec2(r.y, r.z) : vec2(r.x, r.w);
    float rad = (p.y > 0.0) ? r_side.y : r_side.x;
    vec2 q = abs(p) - b + vec2(rad);
    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - rad;
}

// Subpixel anti-aliased alpha mask for the capsule/window rounded rectangle.
float niri_clip_alpha(vec2 coords_geo, vec2 size_geo, vec4 radius) {
    vec2 half_size = size_geo * 0.5;
    float min_half = min(half_size.x, half_size.y);
    vec4 r = min(radius, vec4(min_half));
    float d = niri_sd_rounded_box(coords_geo * size_geo - half_size, half_size, r);
    float px = 1.0 / max(niri_scale, 0.5);
    return 1.0 - smoothstep(-0.6 * px, 0.4 * px, d);
}

// Base backdrop UV at this fragment inside the live captured framebuffer.
vec2 niri_base_uv() {
    return (niri_v_to_tex * vec3(niri_v_coords, 1.0)).xy;
}

// Backdrop UV shifted by `delta_px` logical pixels (transform-safe, clamped inside capture bounds).
vec2 niri_offset_uv(vec2 delta_px) {
    vec2 uv = niri_base_uv() + niri_geo_to_tex_x * delta_px.x + niri_geo_to_tex_y * delta_px.y;
    return clamp(uv, niri_tex_uv_min, niri_tex_uv_max);
}

// Sample the Dual-Kawase blurred backdrop shifted by `delta_px` logical pixels.
vec3 niri_sample_blur(vec2 delta_px) {
    return texture2D(niri_tex_blur, niri_offset_uv(delta_px)).rgb;
}

// Sample the sharp live backdrop shifted by `delta_px` logical pixels.
vec3 niri_sample_sharp(vec2 delta_px) {
    return texture2D(niri_tex_sharp, niri_offset_uv(delta_px)).rgb;
}

// Sample the coarsest mip of the linear-light blur pyramid (flicker-free wide ambient + bounce light).
vec3 niri_sample_ambient(vec2 delta_px) {
    vec3 c = texture2D(niri_tex_ambient, niri_offset_uv(delta_px)).rgb;
    if (niri_ambient_is_linear > 0.5) {
        c = pow(max(c, vec3(0.0)), vec3(1.0 / 2.2));
    }
    return c;
}

// Wide-area perceptual luminance from the coarsest blur pyramid mip.
float niri_sample_luma(vec2 delta_px) {
    const vec3 w = vec3(0.2126, 0.7152, 0.0722);
    return dot(niri_sample_ambient(delta_px), w);
}
