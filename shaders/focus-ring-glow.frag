// Reference FocusRing Shader: Animated Rotating Gradient Glow
// Loaded externally via `sauce-compositor ctl shader set focus-ring --file shaders/focus-ring-glow.frag`
precision highp float;

varying vec2 v_uv;

uniform float u_time;
uniform float u_speed;      // rotation speed (rad/s)
uniform vec4 u_color_a;     // primary accent RGBA
uniform vec4 u_color_b;     // secondary accent RGBA
uniform float u_pulse;      // subtle breathing amplitude (0.0..0.3)

void main() {
    vec2 p = v_uv - 0.5;
    float angle = atan(p.y, p.x) + u_time * u_speed;
    float wave = 0.5 + 0.5 * sin(angle);
    vec4 grad = mix(u_color_a, u_color_b, wave);
    float breath = 1.0 + u_pulse * sin(u_time * 2.0);
    gl_FragColor = vec4(clamp(grad.rgb * breath, 0.0, 1.0), grad.a);
}
