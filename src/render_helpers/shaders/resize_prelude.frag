precision highp float;

#if defined(DEBUG_FLAGS)
uniform float sauce_tint;
#endif

varying vec2 sauce_v_coords;
uniform vec2 sauce_size;

uniform mat3 sauce_input_to_curr_geo;
uniform mat3 sauce_curr_geo_to_prev_geo;
uniform mat3 sauce_curr_geo_to_next_geo;
uniform vec2 sauce_curr_geo_size;

uniform sampler2D sauce_tex_prev;
uniform mat3 sauce_geo_to_tex_prev;

uniform sampler2D sauce_tex_next;
uniform mat3 sauce_geo_to_tex_next;

uniform float sauce_progress;
uniform float sauce_clamped_progress;

uniform vec4 sauce_corner_radius;
uniform float sauce_clip_to_geometry;

uniform float sauce_alpha;
uniform float sauce_scale;

float sauce_rounding_alpha(vec2 coords, vec2 size, vec4 corner_radius);
