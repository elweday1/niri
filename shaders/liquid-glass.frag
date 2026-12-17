// Reference Backdrop Shader: Liquid Glass (Dual-Kawase vibrancy + chromatic edge refraction + specular rim + noise)
// Compiled by `src/render_helpers/shaders/mod.rs` with `backdrop_prelude.frag` + `backdrop_epilogue.frag`.
// Loaded externally via `sauce-compositor ctl shader set backdrop --file shaders/liquid-glass.frag`

vec4 backdrop_color(vec2 coords_geo, vec2 size_geo) {
    float mask = niri_clip_alpha(coords_geo, size_geo, niri_corner_radius);
    if (mask <= 0.001) {
        return vec4(0.0);
    }

    vec2 centered = coords_geo - 0.5;
    float edge_dist = length(centered) * 2.0;
    vec2 dir = normalize(centered + vec2(1e-5));

    // Subtle chromatic edge refraction near capsule perimeter (in logical px)
    float refr_px = 4.0 * smoothstep(0.4, 1.0, edge_dist);
    float r = niri_sample_blur(dir * refr_px * 1.15).r;
    float g = niri_sample_blur(dir * refr_px * 0.65).g;
    float b = niri_sample_blur(-dir * refr_px * 0.90).b;
    vec3 col = niri_saturate(vec3(r, g, b), max(niri_saturation, 1.2));

    // Specular rim highlight along glass edge + subtle film grain
    float rim = smoothstep(0.80, 1.0, edge_dist) * 0.18;
    float grain = (niri_hash12(coords_geo * size_geo) - 0.5) * max(niri_noise, 0.012);
    col = clamp(col + vec3(rim + grain), 0.0, 1.0);

    return vec4(col * mask, mask);
}
