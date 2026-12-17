// Reference ClipMask Surface Shader: G2 Curvature-Continuous Superellipse (Squircle) SDF
// Compiled by `src/render_helpers/shaders/mod.rs` with `surface_prelude.frag` + `surface_epilogue.frag`.
// Loaded externally via `sauce-compositor ctl shader set clip-mask --file shaders/squircle-mask.frag`

float sd_squircle(vec2 p, vec2 half_size, float r, float n) {
    vec2 q = abs(p) - (half_size - vec2(r));
    vec2 clamped = max(q, 0.0);
    float outside = pow(pow(clamped.x, n) + pow(clamped.y, n), 1.0 / n);
    float inside = min(max(q.x, q.y), 0.0);
    return outside + inside - r;
}

vec4 surface_color(vec4 color, vec2 coords_geo, vec2 size_geo) {
    vec2 half_size = size_geo * 0.5;
    vec2 p = (coords_geo - 0.5) * size_geo;
    float r = max(niri_corner_radius.x, 12.0);
    r = min(r, min(half_size.x, half_size.y));
    float d = sd_squircle(p, half_size, r, 4.5);
    float px = 1.0 / max(niri_scale, 0.5);
    float mask = 1.0 - smoothstep(-0.6 * px, 0.6 * px, d);
    return color * mask;
}
