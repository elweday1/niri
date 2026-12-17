// Reference Surface/PostProcess Shader: Night Light (Kelvin color temperature + gamma CTM)
// Compiled by `src/render_helpers/shaders/mod.rs` with `surface_prelude.frag` + `surface_epilogue.frag`.
// Loaded externally via `sauce-compositor ctl shader set post-process --file shaders/night-light.frag`

vec3 kelvin_to_rgb(float k) {
    float t = clamp(k, 1500.0, 12000.0) / 100.0;
    float r = (t <= 66.0) ? 1.0 : clamp(1.292936 * pow(t - 60.0, -0.133205), 0.0, 1.0);
    float g = (t <= 66.0)
        ? clamp(0.390081 * log(t) - 0.631841, 0.0, 1.0)
        : clamp(1.129891 * pow(t - 60.0, -0.075515), 0.0, 1.0);
    float b = (t >= 66.0)
        ? 1.0
        : (t <= 19.0 ? 0.0 : clamp(0.543207 * log(t - 10.0) - 1.196254, 0.0, 1.0));
    return vec3(r, g, b);
}

vec4 surface_color(vec4 color, vec2 coords_geo, vec2 size_geo) {
    vec3 warm = color.rgb * kelvin_to_rgb(3800.0);
    vec3 col = mix(color.rgb, warm, 0.65);
    return vec4(col, color.a);
}
