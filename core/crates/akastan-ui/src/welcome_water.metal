// Eau nocturne de l'écran de bienvenue (macOS, Metal) : plan d'eau vu en légère plongée, goutte d'ouverture et
// ondes, caustiques qui dérivent, micro-ondulations (bruit simplex), particules en suspension, parallaxe de la
// lumière et fines ondulations au passage de la souris. Un triangle plein écran, tout se joue au fragment.

#include <metal_stdlib>
using namespace metal;

// Même disposition que `Uniforms` côté Rust (repr(C)).
struct Uniforms {
    float2 res;      // taille du rendu (pixels)
    float time;      // secondes depuis l'ouverture
    float drop;      // secondes depuis le lancement de la goutte (< 0 : pas de goutte)
    float2 mouse;    // souris, 0..1 (haut gauche)
    float mouse_on;  // 1 si la souris est sur la fenêtre
    float still;     // 1 : image fixe (« Réduire les animations »)
    float4 trail[8]; // passages de la souris : x, y (0..1), âge (s), force
};

struct VOut { float4 pos [[position]]; };

vertex VOut water_vertex(uint vid [[vertex_id]]) {
    // triangle qui couvre l'écran
    float2 p = float2((vid << 1) & 2, vid & 2);
    VOut o;
    o.pos = float4(p * 2.0 - 1.0, 0.0, 1.0);
    return o;
}

// ------------------------------------------------------------------ bruit simplex 2D (Ashima / Gustavson)

static float3 permute(float3 x) { return fmod(((x * 34.0) + 1.0) * x, 289.0); }

static float snoise(float2 v) {
    const float4 C = float4(0.211324865405187, 0.366025403784439, -0.577350269189626, 0.024390243902439);
    float2 i = floor(v + dot(v, C.yy));
    float2 x0 = v - i + dot(i, C.xx);
    float2 i1 = (x0.x > x0.y) ? float2(1.0, 0.0) : float2(0.0, 1.0);
    float4 x12 = x0.xyxy + C.xxzz;
    x12.xy -= i1;
    i = fmod(i, 289.0);
    float3 p = permute(permute(i.y + float3(0.0, i1.y, 1.0)) + i.x + float3(0.0, i1.x, 1.0));
    float3 m = max(0.5 - float3(dot(x0, x0), dot(x12.xy, x12.xy), dot(x12.zw, x12.zw)), 0.0);
    m = m * m;
    m = m * m;
    float3 x = 2.0 * fract(p * C.www) - 1.0;
    float3 h = abs(x) - 0.5;
    float3 ox = floor(x + 0.5);
    float3 a0 = x - ox;
    m *= 1.79284291400159 - 0.85373472095314 * (a0 * a0 + h * h);
    float3 g;
    g.x = a0.x * x0.x + h.x * x0.y;
    g.yz = a0.yz * x12.xz + h.yz * x12.yw;
    return 130.0 * dot(m, g);
}

static float hash21(float2 p) {
    p = fract(p * float2(123.34, 456.21));
    p += dot(p, p + 45.32);
    return fract(p.x * p.y);
}

// ------------------------------------------------------------------ surface

constant float IMPACT = 0.55;   // fin de la chute de la goutte (s)
constant float SPEED = 0.42;    // vitesse des ondes (unités d'écran par seconde)

// Hauteur de l'eau au point `q` du plan (coordonnées d'écran redressées, centre = point de chute).
static float height(float2 q, constant Uniforms &u, float t) {
    // micro-ondulations organiques : trois octaves qui dérivent lentement
    float h = 0.0;
    float amp = 0.010, freq = 3.2;
    float2 drift = float2(t * 0.020, t * 0.013);
    for (int o = 0; o < 3; o++) {
        h += amp * snoise(q * freq + drift * (1.0 + o));
        amp *= 0.5;
        freq *= 2.1;
    }
    // ondes de la goutte : paquet amorti qui part du centre
    float dt = u.drop - IMPACT;
    if (dt > 0.0) {
        float r = length(q);
        float front = SPEED * dt;
        float behind = front - r;
        float env = exp(-1.2 * dt) * smoothstep(-0.02, 0.06, behind) * exp(-2.5 * max(behind, 0.0));
        h += 0.030 * env * sin(behind * 42.0);
    }
    // fines ondulations au passage de la souris
    for (int k = 0; k < 8; k++) {
        float4 tr = u.trail[k];
        if (tr.w <= 0.0) continue;
        float2 c = (tr.xy - 0.5) * float2(u.res.x / u.res.y, 1.0);
        float r = length(q - c);
        float behind = SPEED * 0.6 * tr.z - r;
        float env = tr.w * exp(-2.2 * tr.z) * smoothstep(-0.01, 0.03, behind) * exp(-6.0 * max(behind, 0.0));
        h += 0.006 * env * sin(behind * 70.0);
    }
    return h;
}

// Caustiques (motif de lumière qui danse au fond), d'après l'itération classique « water turbulence ».
static float caustic(float2 p, float t) {
    float2 i = p;
    float c = 1.0;
    float inten = 0.005;
    for (int n = 0; n < 4; n++) {
        float tt = t * (1.0 - (3.5 / float(n + 1)));
        i = p + float2(cos(tt - i.x) + sin(tt + i.y), sin(tt - i.y) + cos(tt + i.x));
        c += 1.0 / length(float2(p.x / (sin(i.x + tt) / inten), p.y / (cos(i.y + tt) / inten)));
    }
    c /= 4.0;
    c = 1.17 - pow(c, 1.4);
    return pow(abs(c), 8.0);
}

fragment float4 water_fragment(VOut in [[stage_in]], constant Uniforms &u [[buffer(0)]]) {
    float t = u.still > 0.5 ? 6.0 : u.time;
    float2 uv = in.pos.xy / u.res;                       // 0..1, haut gauche
    float aspect = u.res.x / u.res.y;
    float2 p = (uv - 0.5) * float2(aspect, 1.0);         // centre = 0

    // légère plongée : le haut de l'écran est plus loin, le plan s'y resserre
    float depth = mix(1.55, 0.85, uv.y);
    float2 q = float2(p.x * depth, p.y * depth * 1.25);

    // normale de la surface (différences finies)
    float e = 0.0025;
    float h0 = height(q, u, t);
    float hx = height(q + float2(e, 0.0), u, t);
    float hy = height(q + float2(0.0, e), u, t);
    float3 n = normalize(float3(-(hx - h0) / e, -(hy - h0) / e, 1.0));

    // eau profonde : indigo vers bleu nuit, plus claire vers le lointain
    float3 deep = mix(float3(0.010, 0.016, 0.050), float3(0.035, 0.050, 0.140), smoothstep(1.0, 0.0, uv.y));
    float3 col = deep;

    // lumière : légère parallaxe selon la souris
    float2 m = u.mouse_on > 0.5 ? (u.mouse - 0.5) : float2(0.0);
    float3 L = normalize(float3(-0.25 + m.x * 0.35, -0.55 + m.y * 0.30, 0.80));
    float3 V = float3(0.0, 0.0, 1.0);
    float3 R = reflect(-V, n);
    float spec = pow(max(dot(R, L), 0.0), 90.0);
    float sheen = pow(max(dot(R, L), 0.0), 12.0);
    float fres = pow(1.0 - max(n.z, 0.0), 3.0);
    col += float3(0.55, 0.80, 1.00) * spec * 0.9;       // reflets cyan
    col += float3(0.70, 0.74, 0.86) * sheen * 0.06;      // voile argenté
    col += float3(0.20, 0.35, 0.70) * fres * 1.6;

    // caustiques qui dérivent sous la surface
    float ca = caustic(q * 5.0 + n.xy * 0.6 + float2(t * 0.05, t * 0.03), t * 0.35);
    col += float3(0.25, 0.55, 0.85) * clamp(ca, 0.0, 1.0) * 0.10 * smoothstep(0.0, 0.8, uv.y + 0.3);

    // particules lumineuses en suspension (une par case, qui scintille et dérive)
    float2 g = q * 14.0 + float2(0.0, t * 0.08);
    float2 cell = floor(g);
    float rnd = hash21(cell);
    if (rnd > 0.82) {
        float2 c = float2(hash21(cell + 3.1), hash21(cell + 7.7));
        float d = length(fract(g) - c);
        float tw = 0.5 + 0.5 * sin(t * (0.8 + rnd * 1.5) + rnd * 40.0);
        col += float3(0.70, 0.88, 1.0) * smoothstep(0.06, 0.0, d) * tw * 0.35;
    }

    // goutte qui tombe vers le centre, puis l'éclat de l'impact
    if (u.drop >= 0.0 && u.still < 0.5) {
        if (u.drop < IMPACT) {
            float k = u.drop / IMPACT;
            float2 dp = float2(0.0, mix(-0.62, 0.0, k * k));
            float d = length((p - dp) * float2(1.0, 0.55));
            col += float3(0.80, 0.92, 1.0) * (smoothstep(0.012, 0.0, d) * 1.2 + exp(-d * 38.0) * 0.5);
        } else {
            float dt = u.drop - IMPACT;
            col += float3(0.55, 0.78, 1.0) * exp(-length(q) * 9.0) * exp(-dt * 3.0) * 1.1;
        }
    }

    // vignettage doux vers les bords
    float vig = smoothstep(1.25, 0.25, length(p * float2(0.85, 1.05)));
    col *= mix(0.35, 1.0, vig);
    return float4(col, 1.0);
}
