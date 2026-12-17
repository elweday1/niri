// Reference ClipMask Shader: G2 Curvature-Continuous Superellipse (Squircle) SDF
// Loaded externally via `sauce-compositor ctl shader set clip-mask --file shaders/squircle-mask.frag`
precision highp float;

varying vec2 v_uv;

uniform vec2 u_size;
uniform float u_radius;     // corner radius in logical px
uniform float u_exponent;   // superellipse exponent (e.g. 4.0-5.0 for Apple-style G2 squircle)
uniform float u_aa_width;   // antialiasing feather width in px (default ~1.0)

float sd_squircle(vec2 p, vec2 half_size, float r, float n) {
    vec2 q = abs(p) - (half_size - vec2(r));
    vec2 clamped = max(q, 0.0);
    float outside = pow(pow(clamped.x, n) + pow(clamped.y, n), 1.0 / n);
    float inside = min(max(q.x, q.y), 0.0);
    return outside + inside - r;
}

void main() {
    vec2 half_size = u_size * 0.5;
    vec2 p = (v_uv - 0.5) * u_size;
    float r = min(u_radius, min(half_size.x, half_size.y));
    float n = max(u_exponent, 2.0);
    float d = sd_squircle(p, half_size, r, n);
    float aa = max(u_aa_width, 0.5);
    float alpha = 1.0 - smoothstep(-aa * 0.5, aa * 0.5, d);
    gl_FragColor = vec4(1.0, 1.0, 1.0, alpha);
}
