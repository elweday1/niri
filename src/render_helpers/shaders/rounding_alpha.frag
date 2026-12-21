// Exact analytic signed distance field for a rounded rectangle in logical pixels
// (`coords` in `[0, size]`, `< 0` inside, `> 0` outside).
// Corner radius order: x = top-left, y = top-right, z = bottom-right, w = bottom-left.
float sauce_sd_rounded_box_xy(vec2 coords, vec2 size, vec4 corner_radius) {
    vec2 half_size = size * 0.5;
    vec2 p = coords - half_size;
    float max_r = min(half_size.x, half_size.y);
    vec4 r = clamp(corner_radius, vec4(0.0), vec4(max_r));
    vec2 r_side = (p.x > 0.0) ? vec2(r.y, r.z) : vec2(r.x, r.w);
    float rad = (p.y > 0.0) ? r_side.y : r_side.x;
    vec2 q = abs(p) - half_size + vec2(rad);
    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - rad;
}

float sauce_rounding_alpha(vec2 coords, vec2 size, vec4 corner_radius) {
    float dist = sauce_sd_rounded_box_xy(coords, size, corner_radius);
    float t = clamp(dist * sauce_scale + 0.5, 0.0, 1.0);
    return 1.0 - t * t * (3.0 - 2.0 * t);
}
