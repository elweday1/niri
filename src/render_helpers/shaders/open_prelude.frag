precision highp float;

#if defined(DEBUG_FLAGS)
uniform float sauce_tint;
#endif

varying vec2 sauce_v_coords;
uniform vec2 sauce_size;

uniform mat3 sauce_input_to_geo;
uniform vec2 sauce_geo_size;

uniform sampler2D sauce_tex;
uniform mat3 sauce_geo_to_tex;

uniform float sauce_progress;
uniform float sauce_clamped_progress;
uniform float sauce_random_seed;
uniform vec2 sauce_popup_pivot;
uniform vec2 sauce_popup_dir;
uniform vec4 sauce_origin_rect;
uniform float sauce_has_origin;

uniform float sauce_alpha;
uniform float sauce_scale;

