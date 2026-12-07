#version 300 es
// Everything Safyre Files draws: folder drops, file beads, rings, text and
// app icons. Black, white and grey only; light from the top left, as in
// meniscus. Output is premultiplied.
precision highp float;

in vec2 v_local;
in vec2 v_uv;
in vec2 v_pos;            // logical px, origin top left
out vec4 frag;

uniform int kind;        // 0 drop, 1 bead, 2 ring, 3 text, 4 icon
uniform vec2 shape;      // half-size of the shape (logical px)
uniform float px;        // one physical pixel in logical px
uniform float glow;      // 0..1: how new it is
uniform float pulse;     // 0.8..1.2: the glow breathing
uniform float alpha;
uniform float strength;  // rings: how strong the line is
uniform float grey;      // text colour
uniform sampler2D tex;
uniform vec4 clip;       // centre and radii of an oval to cut off at (rx 0: none)

// Fade over this many px inside the clip oval's edge.
const float CLIP_FADE = 10.0;

// Signed distance (approximate, px) to the ellipse with half-size r.
float ell(vec2 p, vec2 r) {
    vec2 q = p / r;
    float k = max(length(q), 1e-4);
    vec2 g = q / (r * k);
    return (k - 1.0) / max(length(g), 1e-4);
}

// The soft grey halo of something new, outside its edge.
float halo(float d) {
    return glow * pulse * 0.24 * (1.0 - smoothstep(0.0, 18.0, d)) * step(0.0, d);
}

const vec2 FAR = vec2(0.5446, 0.8387); // normalize(0.55, 0.85)

vec4 drop(vec2 p) {
    float d = ell(p, shape);
    float cover = clamp(0.5 - d / px, 0.0, 1.0);
    float ds = ell(p - vec2(0.0, shape.y * 0.08 + 3.0), shape);
    float shadow = 0.16 * (1.0 - smoothstep(-6.0, 12.0, ds));

    vec2 q = p / shape;
    float r = length(q);
    // White water, a little darker toward the rim, darkest on the near
    // (top left) side; the far side catches focused light.
    float shade = 0.995 - 0.08 * smoothstep(0.55, 1.0, r) - 0.22 * smoothstep(0.88, 1.0, r);
    float far = clamp(dot(normalize(q + 1e-5), FAR), 0.0, 1.0);
    shade += 0.14 * far * smoothstep(0.7, 1.0, r);
    float spec = 1.0 - smoothstep(0.0, 0.2, length((q - vec2(-0.40, -0.50)) * vec2(1.0, 1.4)));
    shade = mix(shade, 1.0, spec * 0.95);
    float caustic = 1.0 - smoothstep(0.0, 0.28, length((q - vec2(0.34, 0.56)) * vec2(1.0, 1.8)));
    shade = mix(shade, 1.0, caustic * 0.45);
    float line = 0.32 * (1.0 - smoothstep(0.0, px, -d - 0.5 * px));
    shade *= 1.0 - line;

    vec4 body = vec4(vec3(clamp(shade, 0.0, 1.0)), 1.0) * cover;
    vec4 under = vec4(0.0, 0.0, 0.0, max(shadow, halo(d))) * (1.0 - cover);
    return body + under;
}

vec4 bead(vec2 p) {
    float radius = shape.x;
    float d = length(p) - radius;
    float ds = length(p - vec2(0.0, radius * 0.35)) - radius;
    float shadow = 0.28 * (1.0 - smoothstep(-radius * 0.3, radius * 0.9, ds));

    vec2 q = p / radius;
    float l = length(q);
    float through = clamp(dot(q, FAR), 0.0, 1.0);
    float shade = 0.10 + 0.22 * smoothstep(0.35, 1.0, l);
    shade *= 1.0 - 0.6 * pow(through, 1.5);
    float line = 0.40 * (1.0 - smoothstep(0.0, px, -d - 0.5 * px));
    float a = clamp(shade + line, 0.0, 1.0);
    float spot = 1.0 - smoothstep(0.0, 0.30, length(q - vec2(-0.35, -0.42)));
    vec4 glass = vec4(vec3(0.35 * a), a);
    glass = mix(glass, vec4(1.0), spot * 0.85);

    float cover = clamp(0.5 - d / px, 0.0, 1.0);
    vec4 under = vec4(0.0, 0.0, 0.0, max(shadow, halo(d))) * (1.0 - cover);
    return glass * cover + under;
}

vec4 ring(vec2 p) {
    float d = abs(ell(p, shape));
    float w = 0.75 * strength;
    float a = 0.22 * (1.0 - smoothstep(w, w + px, d));
    return vec4(0.0, 0.0, 0.0, a);
}

void main() {
    vec4 c;
    if (kind == 0) {
        c = drop(v_local);
    } else if (kind == 1) {
        c = bead(v_local);
    } else if (kind == 2) {
        c = ring(v_local);
    } else if (kind == 3) {
        float a = texture(tex, v_uv).a;
        c = vec4(vec3(grey), 1.0) * a;
    } else {
        vec4 t = texture(tex, v_uv);
        float lum = dot(t.rgb, vec3(0.299, 0.587, 0.114));
        c = vec4(vec3(lum), t.a) * 0.9;
    }
    if (clip.z > 0.0) {
        float d = ell(v_pos - clip.xy, clip.zw);
        c *= 1.0 - smoothstep(-CLIP_FADE, 0.0, d);
    }
    frag = c * alpha;
}
