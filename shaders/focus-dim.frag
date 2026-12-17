// Reference UnfocusedWindow Shader: Focus Dim + Desaturate
// Loaded externally via `sauce-compositor ctl shader set unfocused-window --file shaders/focus-dim.frag`
precision highp float;

varying vec2 v_uv;

uniform sampler2D u_surface;
uniform float u_dim_amount;   // 0.0..1.0 brightness reduction (e.g. 0.12)
uniform float u_desaturate;   // 0.0..1.0 saturation reduction (e.g. 0.25)

void main() {
    vec4 src = texture2D(u_surface, v_uv);
    float luma = dot(src.rgb, vec3(0.2126, 0.7152, 0.0722));
    vec3 col = mix(src.rgb, vec3(luma), clamp(u_desaturate, 0.0, 1.0));
    col *= (1.0 - clamp(u_dim_amount, 0.0, 0.9));
    gl_FragColor = vec4(col, src.a);
}
