// Reference UnfocusedWindow Surface Shader: Focus Dim + Desaturate
// Compiled by `src/render_helpers/shaders/mod.rs` with `surface_prelude.frag` + `surface_epilogue.frag`.
// Loaded externally via `sauce-compositor ctl shader set unfocused-window --file shaders/focus-dim.frag`

vec4 surface_color(vec4 color, vec2 coords_geo, vec2 size_geo) {
    float dim_mask = 1.0 - clamp(niri_is_focused, 0.0, 1.0);
    vec3 desat = niri_saturate(color.rgb, mix(1.0, 0.72, dim_mask));
    vec3 dimmed = desat * mix(1.0, 0.88, dim_mask);
    return vec4(dimmed, color.a);
}
