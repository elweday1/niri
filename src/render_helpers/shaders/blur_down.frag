#version 100

precision highp float;

varying vec2 v_coords;

uniform sampler2D tex;
uniform vec2 half_pixel;
uniform float offset;
uniform float is_first_pass;

vec4 sample_linear(vec2 uv) {
    vec4 c = texture2D(tex, uv);
    if (is_first_pass > 0.5) {
        c.rgb = pow(max(c.rgb, vec3(0.0)), vec3(2.2));
    }
    return c;
}

void main() {
    vec2 o = half_pixel * offset;

    vec4 sum = sample_linear(v_coords) * 4.0;
    sum += sample_linear(v_coords + vec2(-o.x, -o.y));
    sum += sample_linear(v_coords + vec2( o.x, -o.y));
    sum += sample_linear(v_coords + vec2(-o.x,  o.y));
    sum += sample_linear(v_coords + vec2( o.x,  o.y));

    gl_FragColor = sum / 8.0;
}
