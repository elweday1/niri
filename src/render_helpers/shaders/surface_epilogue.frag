
void main() {
    vec3 coords_geo = niri_input_to_geo * vec3(v_coords, 1.0);

    vec4 color = texture2D(tex, v_coords);
#if defined(NO_ALPHA)
    color = vec4(color.rgb, 1.0);
#endif

    color = surface_color(color, coords_geo.xy, niri_geo_size);

    if (niri_clip_to_geometry > 0.5) {
        if (coords_geo.x < 0.0 || 1.0 < coords_geo.x || coords_geo.y < 0.0 || 1.0 < coords_geo.y) {
            color = vec4(0.0);
        } else {
            color = color * niri_rounding_alpha(coords_geo.xy * niri_geo_size, niri_geo_size, niri_corner_radius);
        }
    }

    color = color * alpha;

#if defined(DEBUG_FLAGS)
    if (tint == 1.0) {
        color = vec4(0.0, 0.2, 0.0, 0.2) + color * 0.8;
    }
#endif

    gl_FragColor = color;
}
