
void main() {
    vec3 coords_geo = niri_input_to_geo * vec3(niri_v_coords, 1.0);
    if (coords_geo.x < -0.02 || coords_geo.x > 1.02 || coords_geo.y < -0.02 || coords_geo.y > 1.02) {
        discard;
    }

    vec4 color = backdrop_color(coords_geo.xy, niri_geo_size);
    color = color * niri_alpha;

#if defined(DEBUG_FLAGS)
    if (niri_tint == 1.0) {
        color = vec4(0.0, 0.2, 0.0, 0.2) + color * 0.8;
    }
#endif

    gl_FragColor = color;
}
