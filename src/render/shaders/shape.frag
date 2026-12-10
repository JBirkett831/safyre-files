#version 300 es
// Everything Safyre Files draws: folder drops, file beads, rings, text and
// app icons. Black, white and grey only (a peeked picture keeps its own
// colours); light from the top left, as in meniscus. Output is
// premultiplied.
precision highp float;

in vec2 v_local;
in vec2 v_uv;
in vec2 v_pos;            // logical px, origin top left
out vec4 frag;

uniform int kind;        // 0 drop, 1 bead, 2 ring, 3 text, 4 icon, 5 pill, 6 put-in spot, 7 picture
uniform vec2 shape;      // half-size of the shape (logical px)
uniform float px;        // one physical pixel in logical px
uniform float glow;      // 0..1: how new it is
uniform float pulse;     // 0.8..1.2: the glow breathing
uniform float alpha;
uniform float strength;  // rings: how strong the line is
uniform float grey;      // text colour
uniform float selected;  // drops and beads: 1 when carried (a dark ring)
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

// The halo of something new, outside its edge: a soft golden light,
// not a darker shadow (a grey one couldn't be told from the shadow).
const vec3 GLOW_RGB = vec3(0.98, 0.72, 0.18);
float halo(float d) {
    // Only a strong glow (a day old or less) breathes.
    float breath = glow >= 0.67 ? pulse : 1.0;
    return glow * breath * 0.75 * (1.0 - smoothstep(0.0, 24.0, d)) * step(0.0, d);
}


// The dark ring around something carried, just outside its edge.
float picked(float d) {
    return selected * 0.72 * (1.0 - smoothstep(0.85, 0.85 + px, abs(d - 3.0)));
}

// The shadow (and carried ring) with the glow laid over it, outside the
// edge (premultiplied).
vec4 outside(float d, float shadow, float cover) {
    vec4 dark = vec4(0.0, 0.0, 0.0, max(shadow, picked(d)));
    vec4 light = vec4(GLOW_RGB, 1.0) * halo(d);
    return (light + dark * (1.0 - light.a)) * (1.0 - cover);
}

const vec2 FAR = vec2(0.5446, 0.8387); // normalize(0.55, 0.85)

vec4 drop(vec2 p) {
    float d = ell(p, shape);
    float cover = clamp(0.5 - d / px, 0.0, 1.0);
    // Tiny drops (what a folder holds, drawn inside it) get their shadow
    // and rim scaled down with them, and a wider, deeper rim so they read
    // as water and not flat ovals.
    float k = clamp(shape.y / 50.0, 0.25, 1.0);
    float small = 1.0 - k;
    float ds = ell(p - vec2(0.0, shape.y * 0.08 + 3.0 * k), shape);
    float shadow = (0.16 + 0.10 * small) * (1.0 - smoothstep(-6.0 * k, 12.0 * k, ds));

    vec2 q = p / shape;
    float r = length(q);
    // White water, a little darker toward the rim, darkest on the near
    // (top left) side; the far side catches focused light.
    float shade = 0.995 - (0.08 + 0.10 * small) * smoothstep(0.55 - 0.35 * small, 1.0, r)
        - 0.22 * smoothstep(0.88 - 0.3 * small, 1.0, r);
    float far = clamp(dot(normalize(q + 1e-5), FAR), 0.0, 1.0);
    shade += 0.14 * far * smoothstep(0.7 - 0.2 * small, 1.0, r);
    float spec = 1.0 - smoothstep(0.0, 0.2, length((q - vec2(-0.40, -0.50)) * vec2(1.0, 1.4)));
    shade = mix(shade, 1.0, spec * 0.95);
    float caustic = 1.0 - smoothstep(0.0, 0.28, length((q - vec2(0.34, 0.56)) * vec2(1.0, 1.8)));
    shade = mix(shade, 1.0, caustic * 0.45);
    float line = 0.32 * (1.0 - smoothstep(0.0, px, -d - 0.5 * px));
    shade *= 1.0 - line;

    vec4 body = vec4(vec3(clamp(shade, 0.0, 1.0)), 1.0) * cover;
    vec4 under = outside(d, shadow, cover);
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
    vec4 under = outside(d, shadow, cover);
    return glass * cover + under;
}

// Signed distance to a box of half-size b with corners rounded by r.
float rbox(vec2 p, vec2 b, float r) {
    vec2 q = abs(p) - b + r;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

// A white backing for bubbles, questions and the cluster.
vec4 pill(vec2 p) {
    float r = min(shape.y, 14.0);
    float d = rbox(p, shape, r);
    float cover = clamp(0.5 - d / px, 0.0, 1.0);
    float ds = rbox(p - vec2(0.0, 3.0), shape, r);
    float shadow = 0.13 * (1.0 - smoothstep(-4.0, 11.0, ds));
    float edge = 0.20 * (1.0 - smoothstep(0.0, px, -d - 0.5 * px));
    vec4 body = vec4(vec3(0.995 * (1.0 - edge)), 1.0) * cover;
    return body + vec4(0.0, 0.0, 0.0, shadow) * (1.0 - cover);
}

// The "put in" spot: a small white disc, dark rim, a plus.
vec4 spot(vec2 p) {
    float r = shape.x;
    float d = length(p) - r;
    float cover = clamp(0.5 - d / px, 0.0, 1.0);
    float rim = 1.0 - smoothstep(0.65, 0.65 + px, abs(d + 0.9));
    vec2 a = abs(p);
    float plus = (1.0 - smoothstep(0.6, 0.6 + px, min(a.x, a.y)))
        * (1.0 - smoothstep(r * 0.5, r * 0.5 + px, max(a.x, a.y)));
    float dark = max(rim, plus);
    float ds = length(p - vec2(0.0, 1.5)) - r;
    float shadow = 0.18 * (1.0 - smoothstep(-1.0, 4.0, ds));
    return vec4(vec3(1.0 - 0.72 * dark), 1.0) * cover
        + vec4(0.0, 0.0, 0.0, shadow) * (1.0 - cover);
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
    } else if (kind == 5) {
        c = pill(v_local);
    } else if (kind == 6) {
        c = spot(v_local);
    } else if (kind == 7) {
        // A peeked picture: the user's own, in its own colours
        // (premultiplied already).
        c = texture(tex, v_uv);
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
