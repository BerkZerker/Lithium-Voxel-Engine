// ocean.wgsl: still water's wind waves as an FFT ocean (Tessendorf 2001;
// water.md "Waves", water-math §14): three cascades of OCEAN_SIZE²
// Fourier modes, each a tile of its own size carrying its own band of
// wavelengths, from a JONSWAP spectrum spread around the wind.
// Each frame: `spectrum` sets every mode's amplitude at the wave clock,
// `fft_rows` and `fft_cols` transform them to heights and horizontal
// displacements (shared-memory radix-2, 4 KB a workgroup: Metal-safe),
// `assemble` writes each cascade's height, displacement and the
// displacement's Jacobian (whitecaps) in level 0 voxels, and `mip` builds
// the mips the wave maps sample far away (wave_map.wgsl). Presentation
// only.
//
// Group 0 (Rust twin: lithium_render::water::Ocean): binding 0 the
// uniform, 1 the input array, 2 the output array.

const OCEAN_SIZE: u32 = 256u;       // Rust: OCEAN_SIZE
const OCEAN_LOG2: u32 = 8u;
const OCEAN_CASCADES: u32 = 3u;     // Rust: OCEAN_CASCADES
const TAU: f32 = 6.2831853;
const GRAVITY: f32 = 9.81;
// The wave clock's period (s, Rust WAVE_TIME_WRAP_S): every mode's
// frequency is a whole multiple of TAU / OCEAN_PERIOD_S, so the sea
// repeats exactly when the clock wraps.
const OCEAN_PERIOD_S: f32 = 3600.0;

// Rust twin: lithium_render::water::OceanUniform (112 bytes).
struct OceanUniform {
    // Per cascade: tile side (m), the band's lowest and highest
    // wavenumber (rad/m), unused.
    cascades: array<vec4<f32>, 3>,
    // Wind direction (x, z, unit), JONSWAP's alpha (scaled so the sea's
    // significant height is the drawn one) and peak angular frequency.
    wind: vec4<f32>,
    // JONSWAP's peak enhancement gamma, the spread exponent s of
    // cos^2s(theta / 2), the choppiness lambda, unused.
    shape: vec4<f32>,
    // The swell (wind.toml [sea] swell): its alpha (0: none),
    // peak angular frequency, spread exponent and gamma.
    swell: vec4<f32>,
    // Wave clock: whole seconds (< 3600) and the fraction; seed.
    time_s: u32,
    time_frac: f32,
    seed: u32,
    _pad: u32,
}

@group(0) @binding(0) var<uniform> u_ocean: OceanUniform;

fn ocean_hash(v: u32) -> u32 {
    let state = v * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

// Two standard normal numbers for mode (n, m) of cascade c (Box-Muller
// on a hash of the integers: the same sea on every machine and run).
fn ocean_gauss(c: u32, n: i32, m: i32) -> vec2<f32> {
    let h1 = ocean_hash(u_ocean.seed ^ ocean_hash(c ^ ocean_hash(bitcast<u32>(n) ^ ocean_hash(bitcast<u32>(m)))));
    let h2 = ocean_hash(h1 ^ 0x9E3779B9u);
    let u1 = (f32(h1 >> 8u) + 1.0) / 16777217.0;
    let u2 = f32(h2 >> 8u) / 16777216.0;
    let r = sqrt(-2.0 * log(u1));
    return r * vec2<f32>(cos(TAU * u2), sin(TAU * u2));
}

// JONSWAP's frequency spectrum (alpha 1) at angular frequency `w` for
// peak `wp` and peak enhancement `gamma`.
fn jonswap(w: f32, wp: f32, gamma: f32) -> f32 {
    let sigma = select(0.09, 0.07, w <= wp);
    let r = exp(-(w - wp) * (w - wp) / (2.0 * sigma * sigma * wp * wp));
    let x = wp / w;
    return GRAVITY * GRAVITY / pow(w, 5.0) * exp(-1.25 * x * x * x * x) * pow(gamma, r);
}

// The directional wavenumber spectrum (m^4 per (rad/m)^2) at wave vector
// `k` (rad/m): JONSWAP in angular frequency, deep-water dispersion,
// spread cos^2s(theta / 2) around the wind (Longuet-Higgins); the wind
// sea's plus the swell's, a narrower band spread less.
fn ocean_spectrum(k: vec2<f32>) -> f32 {
    let kl = length(k);
    if (kl < 1e-6) {
        return 0.0;
    }
    let w = sqrt(GRAVITY * kl);
    let c = max(0.5 + 0.5 * dot(k / kl, u_ocean.wind.xy), 0.0);
    // cos^2s(theta / 2) = ((1 + cos theta) / 2)^s; the Rust side folds
    // its normalisation over the circle into alpha.
    var s_w = u_ocean.wind.z * jonswap(w, u_ocean.wind.w, u_ocean.shape.x) * pow(c, u_ocean.shape.y);
    let sw = u_ocean.swell;
    if (sw.x > 0.0) {
        s_w += sw.x * jonswap(w, sw.y, sw.w) * pow(c, sw.z);
    }
    // S(k) = S(w) D(theta) dw/dk / k, dw/dk = g / (2 w).
    return s_w * GRAVITY / (2.0 * w * kl);
}

// Mode (n, m)'s h0: a complex Gaussian (E|g|^2 = 2) times the square
// root of a quarter of the variance its cell of the k plane holds (h(k)
// and conj h(-k) both carry it), 0 outside cascade c's band.
fn ocean_h0(c: u32, n: i32, m: i32) -> vec2<f32> {
    let cc = u_ocean.cascades[c];
    let dk = TAU / cc.x;
    let k = vec2<f32>(f32(n), f32(m)) * dk;
    let kl = length(k);
    if (kl < cc.y || kl >= cc.z) {
        return vec2<f32>(0.0);
    }
    return ocean_gauss(c, n, m) * sqrt(0.25 * ocean_spectrum(k) * dk * dk);
}

fn cmul(a: vec2<f32>, b: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(a.x * b.x - a.y * b.y, a.x * b.y + a.y * b.x);
}

@group(0) @binding(1) var ocean_in: texture_2d_array<f32>;
@group(0) @binding(2) var ocean_out: texture_storage_2d_array<rgba32float, write>;

// The signed mode index of FFT bin i.
fn mode(i: u32) -> i32 {
    return select(i32(i), i32(i) - i32(OCEAN_SIZE), i >= OCEAN_SIZE / 2u);
}

// Every mode at the wave clock: h(k, t) = h0(k) e^(-i w t) + conj(h0(-k))
// e^(i w t) (the transforms sum e^(+i k x), so h0(k), the wave along k
// and so with the wind, turns backwards in time: the sea runs downwind,
// as lithium_core::sea's does, tests/gpu_ocean.rs), and from it the
// displacement and its derivatives, two
// complex fields to a texel (each pair packed as a + i b of two real
// fields, so one inverse transform yields both): layer 2c (h + i Dx,
// Dz + i dDx/dx), layer 2c + 1 (dDz/dz + i dDx/dz, 0).
@compute @workgroup_size(8, 8)
fn spectrum(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= OCEAN_SIZE || gid.y >= OCEAN_SIZE) {
        return;
    }
    let c = gid.z;
    let n = mode(gid.x);
    let m = mode(gid.y);
    let cc = u_ocean.cascades[c];
    let k = vec2<f32>(f32(n), f32(m)) * (TAU / cc.x);
    let kl = length(k);
    var a = vec4<f32>(0.0);
    var b = vec4<f32>(0.0);
    if (kl >= cc.y && kl < cc.z) {
        // Frequency quantised to whole cycles per clock period; the
        // phase from the integer seconds first (exact) and the fraction.
        let w0 = TAU / OCEAN_PERIOD_S;
        let q = floor(sqrt(GRAVITY * kl) / w0);
        let qi = u32(q);
        let whole = (qi * u_ocean.time_s) % 3600u;
        let cycles = fract((f32(whole) + q * u_ocean.time_frac) / OCEAN_PERIOD_S);
        let ph = TAU * cycles;
        let e = vec2<f32>(cos(ph), -sin(ph));
        let p = ocean_h0(c, n, m);
        let r = ocean_h0(c, -n, -m);
        let h = cmul(p, e) + cmul(vec2<f32>(r.x, -r.y), vec2<f32>(e.x, -e.y));
        let kh = k / kl;
        // D = i k^ h; dD_a/db = i k_b D_a = -k_a k_b / |k| h.
        let ih = vec2<f32>(-h.y, h.x);
        let dx = kh.x * ih;
        let dz = kh.y * ih;
        let dxx = -k.x * kh.x * h;
        let dzz = -k.y * kh.y * h;
        let dxz = -k.x * kh.y * h;
        // a + i b for real fields a, b.
        let hx = h + vec2<f32>(-dx.y, dx.x);
        let zxx = dz + vec2<f32>(-dxx.y, dxx.x);
        let zxz = dzz + vec2<f32>(-dxz.y, dxz.x);
        a = vec4<f32>(hx, zxx);
        b = vec4<f32>(zxz, 0.0, 0.0);
    }
    textureStore(ocean_out, vec2<u32>(gid.xy), 2u * c, a);
    textureStore(ocean_out, vec2<u32>(gid.xy), 2u * c + 1u, b);
}

var<workgroup> fft_buf: array<vec4<f32>, 256>;

fn reverse8(i: u32) -> u32 {
    return reverseBits(i) >> 24u;
}

// One inverse transform of 256 points held in fft_buf (two complex lanes
// to a vec4), by 128 threads: radix-2, in place, input bit-reversed.
fn fft_256(t: u32) {
    for (var s = 0u; s < OCEAN_LOG2; s++) {
        let half = 1u << s;
        let pos = t & (half - 1u);
        let i0 = ((t >> s) << (s + 1u)) + pos;
        let i1 = i0 + half;
        let ang = TAU * f32(pos) / f32(2u * half);
        let w = vec2<f32>(cos(ang), sin(ang));
        let a = fft_buf[i0];
        let b = fft_buf[i1];
        let bw = vec4<f32>(cmul(b.xy, w), cmul(b.zw, w));
        fft_buf[i0] = a + bw;
        fft_buf[i1] = a - bw;
        workgroupBarrier();
    }
}

// Rows: workgroup (row y, layer z) transforms along x.
@compute @workgroup_size(128)
fn fft_rows(@builtin(local_invocation_id) lid: vec3<u32>, @builtin(workgroup_id) wid: vec3<u32>) {
    let t = lid.x;
    let y = wid.y;
    let layer = wid.z;
    fft_buf[reverse8(t)] = textureLoad(ocean_in, vec2<u32>(t, y), layer, 0);
    fft_buf[reverse8(t + 128u)] = textureLoad(ocean_in, vec2<u32>(t + 128u, y), layer, 0);
    workgroupBarrier();
    fft_256(t);
    textureStore(ocean_out, vec2<u32>(t, y), layer, fft_buf[t]);
    textureStore(ocean_out, vec2<u32>(t + 128u, y), layer, fft_buf[t + 128u]);
}

// Columns: workgroup (column x, layer z) transforms along y.
@compute @workgroup_size(128)
fn fft_cols(@builtin(local_invocation_id) lid: vec3<u32>, @builtin(workgroup_id) wid: vec3<u32>) {
    let t = lid.x;
    let x = wid.y;
    let layer = wid.z;
    fft_buf[reverse8(t)] = textureLoad(ocean_in, vec2<u32>(x, t), layer, 0);
    fft_buf[reverse8(t + 128u)] = textureLoad(ocean_in, vec2<u32>(x, t + 128u), layer, 0);
    workgroupBarrier();
    fft_256(t);
    textureStore(ocean_out, vec2<u32>(x, t), layer, fft_buf[t]);
    textureStore(ocean_out, vec2<u32>(x, t + 128u), layer, fft_buf[t + 128u]);
}

@group(0) @binding(3) var field_out: texture_storage_2d_array<rgba16float, write>;
@group(0) @binding(4) var field_in: texture_2d_array<f32>;

// Each cascade's field, level 0 voxels: height, displacement x and z
// (times the choppiness) and the Jacobian of the displaced surface less
// one (under about -0.7 where a crest folds: whitecaps; less one, so the
// cascades' departures add up).
@compute @workgroup_size(8, 8)
fn assemble(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= OCEAN_SIZE || gid.y >= OCEAN_SIZE) {
        return;
    }
    let c = gid.z;
    let a = textureLoad(ocean_in, vec2<u32>(gid.xy), 2u * c, 0);
    let b = textureLoad(ocean_in, vec2<u32>(gid.xy), 2u * c + 1u, 0);
    let l = u_ocean.shape.z;
    let jac = (1.0 + l * a.w) * (1.0 + l * b.x) - l * l * b.y * b.y;
    let v = VOXELS_PER_M_OCEAN;
    textureStore(field_out, vec2<u32>(gid.xy), c, vec4<f32>(a.x * v, l * a.y * v, l * a.z * v, jac - 1.0));
}

// Level 0 voxels per metre (Rust: VOXELS_PER_METER).
const VOXELS_PER_M_OCEAN: f32 = 16.0;

// A mip of the fields from the mip under it (the box average:
// shorter waves average out far away).
@compute @workgroup_size(8, 8)
fn mip(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = textureDimensions(field_out);
    if (gid.x >= size.x || gid.y >= size.y) {
        return;
    }
    let c = vec2<u32>(gid.xy) * 2u;
    let z = gid.z;
    let s = textureLoad(field_in, c, z, 0) + textureLoad(field_in, c + vec2<u32>(1u, 0u), z, 0)
        + textureLoad(field_in, c + vec2<u32>(0u, 1u), z, 0) + textureLoad(field_in, c + vec2<u32>(1u, 1u), z, 0);
    textureStore(field_out, vec2<u32>(gid.xy), z, 0.25 * s);
}
