// Reference PostProcess Shader: Night Light (Kelvin color temperature + gamma CTM)
// Loaded externally via `sauce-compositor ctl shader set post-process --file shaders/night-light.frag`
precision highp float;

varying vec2 v_uv;

uniform sampler2D u_scene;
uniform float u_temperature; // Kelvin (e.g. 3400.0 warm .. 6500.0 neutral)
uniform float u_strength;    // 0.0..1.0 blend strength
uniform float u_gamma;       // display gamma adjustment (default 1.0)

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

void main() {
    vec4 src = texture2D(u_scene, v_uv);
    vec3 warm = src.rgb * kelvin_to_rgb(u_temperature);
    vec3 col = mix(src.rgb, warm, clamp(u_strength, 0.0, 1.0));
    float g = max(u_gamma, 0.2);
    col = pow(max(col, vec3(0.0)), vec3(1.0 / g));
    gl_FragColor = vec4(col, src.a);
}
