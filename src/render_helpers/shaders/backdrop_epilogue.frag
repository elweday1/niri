
void main() {
    vec3 coords_geo = sauce_input_to_geo * vec3(sauce_v_coords, 1.0);
    if (coords_geo.x < -0.02 || coords_geo.x > 1.02 || coords_geo.y < -0.02 || coords_geo.y > 1.02) {
        discard;
    }

    vec4 color = backdrop_color(coords_geo.xy, sauce_geo_size);
    color = color * sauce_alpha;

#if defined(DEBUG_FLAGS)
    if (sauce_tint == 1.0) {
        color = vec4(0.0, 0.2, 0.0, 0.2) + color * 0.8;
    }
#endif

    gl_FragColor = color;
}
