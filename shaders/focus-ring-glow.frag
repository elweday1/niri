// Reference FocusRing Surface Shader: Animated Rotating Gradient Glow
// Compiled by `src/render_helpers/shaders/mod.rs` with `surface_prelude.frag` + `surface_epilogue.frag`.
// Loaded externally via `sauce-compositor ctl shader set focus-ring --file shaders/focus-ring-glow.frag`

vec4 surface_color(vec4 color, vec2 coords_geo, vec2 size_geo) {
    vec2 p = coords_geo - 0.5;
    float edge = max(abs(p.x), abs(p.y)) * 2.0;
    float ring = smoothstep(0.94, 1.0, edge) * clamp(niri_is_focused, 0.0, 1.0);
    float angle = atan(p.y, p.x) + niri_time * 1.5;
    vec3 glow = mix(vec3(0.49, 0.78, 1.0), vec3(0.85, 0.45, 1.0), 0.5 + 0.5 * sin(angle));
    return vec4(mix(color.rgb, glow, ring * 0.75), color.a);
}
