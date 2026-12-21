precision highp float;

#if defined(DEBUG_FLAGS)
uniform float sauce_tint;
#endif

varying vec2 sauce_v_coords;
uniform vec2 sauce_size;
uniform float sauce_scale;
uniform float sauce_alpha;

uniform sampler2D sauce_tex_blur;
uniform sampler2D sauce_tex_sharp;
uniform sampler2D sauce_tex_ambient;
uniform float sauce_ambient_is_linear;

uniform mat3 sauce_input_to_geo;
uniform mat3 sauce_v_to_tex;
uniform vec2 sauce_geo_to_tex_x;
uniform vec2 sauce_geo_to_tex_y;
uniform vec2 sauce_geo_size;
uniform vec4 sauce_corner_radius;
uniform vec2 sauce_tex_uv_min;
uniform vec2 sauce_tex_uv_max;

uniform float sauce_time;
uniform float sauce_noise;
uniform float sauce_saturation;
uniform vec3 sauce_accent_rgb;
uniform float sauce_light_mode;
uniform float sauce_reactive_energy;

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
// Corner radius order matches Niri: (x=TL, y=TR, z=BR, w=BL), y+ is down.
float sauce_sd_rounded_box(vec2 p, vec2 b, vec4 r) {
    vec2 r_side = (p.x > 0.0) ? vec2(r.y, r.z) : vec2(r.x, r.w);
    float rad = (p.y > 0.0) ? r_side.y : r_side.x;
    vec2 q = abs(p) - b + vec2(rad);
    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - rad;
}

// Subpixel anti-aliased alpha mask for the capsule/window rounded rectangle.
float sauce_clip_alpha(vec2 coords_geo, vec2 size_geo, vec4 radius) {
    vec2 half_size = size_geo * 0.5;
    float min_half = min(half_size.x, half_size.y);
    vec4 r = min(radius, vec4(min_half));
    float d = sauce_sd_rounded_box(coords_geo * size_geo - half_size, half_size, r);
    float px = 1.0 / max(sauce_scale, 0.5);
    return 1.0 - smoothstep(-0.6 * px, 0.4 * px, d);
}

// Base backdrop UV at this fragment inside the live captured framebuffer.
vec2 sauce_base_uv() {
    return (sauce_v_to_tex * vec3(sauce_v_coords, 1.0)).xy;
}

// Backdrop UV shifted by `delta_px` logical pixels (transform-safe, clamped inside capture bounds).
vec2 sauce_offset_uv(vec2 delta_px) {
    vec2 uv = sauce_base_uv() + sauce_geo_to_tex_x * delta_px.x + sauce_geo_to_tex_y * delta_px.y;
    return clamp(uv, sauce_tex_uv_min, sauce_tex_uv_max);
}

// Sample the Dual-Kawase blurred backdrop shifted by `delta_px` logical pixels.
vec3 sauce_sample_blur(vec2 delta_px) {
    return texture2D(sauce_tex_blur, sauce_offset_uv(delta_px)).rgb;
}

// Sample the sharp live backdrop shifted by `delta_px` logical pixels.
vec3 sauce_sample_sharp(vec2 delta_px) {
    return texture2D(sauce_tex_sharp, sauce_offset_uv(delta_px)).rgb;
}

// Sample the coarsest mip of the linear-light blur pyramid (flicker-free wide ambient + bounce light).
vec3 sauce_sample_ambient(vec2 delta_px) {
    vec3 c = texture2D(sauce_tex_ambient, sauce_offset_uv(delta_px)).rgb;
    if (sauce_ambient_is_linear > 0.5) {
        c = pow(max(c, vec3(0.0)), vec3(1.0 / 2.2));
    }
    return c;
}

// Wide-area perceptual luminance from the coarsest blur pyramid mip.
float sauce_sample_luma(vec2 delta_px) {
    const vec3 w = vec3(0.2126, 0.7152, 0.0722);
    return dot(sauce_sample_ambient(delta_px), w);
}
