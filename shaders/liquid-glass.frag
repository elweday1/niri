// Reference Backdrop Shader: Liquid Glass (Dual-Kawase vibrancy + chromatic edge refraction + specular rim + noise)
// Loaded externally via `sauce-compositor ctl shader set backdrop --file shaders/liquid-glass.frag`
precision highp float;

varying vec2 v_uv;

uniform sampler2D u_backdrop;
uniform vec2 u_resolution;
uniform float u_opacity;
uniform float u_blur_progress;
uniform float u_refraction;    // default ~0.008
uniform float u_vibrancy;      // default ~1.25
uniform float u_rim_strength;  // default ~0.22
uniform float u_noise_amount;  // default ~0.015
uniform vec4 u_tint;           // default vec4(1.0, 1.0, 1.0, 0.08)

float hash12(vec2 p) {
    vec3 p3 = fract(vec3(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

void main() {
    vec2 centered = v_uv - 0.5;
    float edge_dist = length(centered) * 2.0;
    vec2 dir = normalize(centered + vec2(1e-5));

    // Subtle chromatic edge refraction scaled by spring blur progress
    float refr = u_refraction * u_blur_progress * smoothstep(0.35, 1.0, edge_dist);
    float r = texture2D(u_backdrop, v_uv + dir * refr * 1.15).r;
    float g = texture2D(u_backdrop, v_uv + dir * refr * 0.65).g;
    float b = texture2D(u_backdrop, v_uv - dir * refr * 0.90).b;
    vec3 col = vec3(r, g, b);

    // Saturation / vibrancy boost
    float luma = dot(col, vec3(0.2126, 0.7152, 0.0722));
    col = mix(vec3(luma), col, mix(1.0, u_vibrancy, u_blur_progress));

    // Specular rim along outer glass edge
    float rim = smoothstep(0.78, 1.0, edge_dist) * u_rim_strength * u_blur_progress;
    col += vec3(rim);

    // Surface tint + subtle film grain to prevent banding
    col = mix(col, u_tint.rgb, u_tint.a * u_blur_progress);
    float grain = (hash12(v_uv * u_resolution) - 0.5) * u_noise_amount;
    col = clamp(col + vec3(grain), 0.0, 1.0);

    gl_FragColor = vec4(col, u_opacity);
}
