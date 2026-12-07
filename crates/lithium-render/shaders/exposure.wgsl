// exposure.wgsl: auto exposure. Entry
// `histogram` meters the lit scene (shade.wgsl's scene_hdr, before
// exposure) at every fourth pixel in x and y into a histogram of log2
// luminance; surfaces count EXPOSURE_SURFACE_WEIGHT times as much as sky,
// and the sky counts as light (without the look's sky_view gain).
// Entry `adapt` (one workgroup) averages the histogram between the
// low and high fractions, turns the mean into a target exposure
// (`strength` of the way from the reference exposure to a full
// correction, within the bounds), moves the persistent
// exposure towards it at the adaptation rate and clears the histogram for
// the next frame. The composite reads the result. Entry `scene_main`,
// in place of `histogram` while the bloom or the TAA runs: every pixel's
// scene_hdr(p, 0.0) (clamped to the half float range) and the peak of its
// emission into the scene colour (t_scene, which they read instead of
// shading the pixel again), and the same metered pixels' histogram from
// the unrounded colour (the same counts). Group 2 (Rust twin:
// lithium_render::passes::exposure): bindings 0..=4 from shade.wgsl, then
// the uniform, the histogram, the state and the scene colour; group 3 is
// the sky.

#include "shade.wgsl"
#include "tonemap.wgsl"

@group(2) @binding(5) var<uniform> u_exposure: ExposureUniform;
@group(2) @binding(6) var<storage, read_write> histogram: array<atomic<u32>, HISTOGRAM_BINS>;
@group(2) @binding(7) var<storage, read_write> state: ExposureState;
@group(2) @binding(8) var scene_out: texture_storage_2d<rgba16float, write>;

// Metered pixels: one per METER_STEP x METER_STEP block
// (passes::exposure::METER_STEP).
const METER_STEP: u32 = 4u;
// Histogram weight of a surface pixel; a sky pixel counts 1, so a view
// with much sky is not exposed for the sky alone.
const EXPOSURE_SURFACE_WEIGHT: u32 = 4u;

var<workgroup> wg_bins: array<atomic<u32>, HISTOGRAM_BINS>;

fn bin_of(l: f32) -> u32 {
    let x = (log2(max(l, 1e-12)) - HISTOGRAM_MIN_LOG2) / (HISTOGRAM_MAX_LOG2 - HISTOGRAM_MIN_LOG2);
    return u32(clamp(x * f32(HISTOGRAM_BINS), 0.0, f32(HISTOGRAM_BINS - 1u)));
}

// log2 luminance at the centre of bin `i`.
fn bin_log2(i: u32) -> f32 {
    return HISTOGRAM_MIN_LOG2 + (f32(i) + 0.5) / f32(HISTOGRAM_BINS) * (HISTOGRAM_MAX_LOG2 - HISTOGRAM_MIN_LOG2);
}

@compute @workgroup_size(16, 16)
fn histogram_main(@builtin(global_invocation_id) gid: vec3<u32>, @builtin(local_invocation_index) li: u32) {
    if (li < HISTOGRAM_BINS) {
        atomicStore(&wg_bins[li], 0u);
    }
    workgroupBarrier();
    let p = gid.xy * METER_STEP + METER_STEP / 2u;
    if (all(p < u_frame.internal_size)) {
        let sky = textureLoad(t_normal_material, p, 0).a == SKY_LEVEL;
        // The sky is metered as light, without the look's gain on the sky
        // as seen (sky_view: with it, a view half of sky would pull the
        // ground towards black).
        let l = luminance(scene_hdr(p, 0.0)) / select(1.0, max(u_frame.look.sky_view, 1.0), sky);
        atomicAdd(&wg_bins[bin_of(l)], select(EXPOSURE_SURFACE_WEIGHT, 1u, sky));
    }
    workgroupBarrier();
    flush_bins(li);
}

// Add the workgroup's histogram to the frame's.
fn flush_bins(li: u32) {
    if (li < HISTOGRAM_BINS) {
        let n = atomicLoad(&wg_bins[li]);
        if (n > 0u) {
            atomicAdd(&histogram[li], n);
        }
    }
}

@compute @workgroup_size(16, 16)
fn scene_main(@builtin(global_invocation_id) gid: vec3<u32>, @builtin(local_invocation_index) li: u32) {
    if (li < HISTOGRAM_BINS) {
        atomicStore(&wg_bins[li], 0u);
    }
    workgroupBarrier();
    let p = gid.xy;
    if (all(p < u_frame.internal_size)) {
        let c = scene_hdr(p, 0.0);
        let nm = textureLoad(t_normal_material, p, 0);
        let sky = nm.a == SKY_LEVEL;
        var peak = 0.0;
        if (!sky) {
            let e = materials[nm.b].emission;
            peak = max(e.r, max(e.g, e.b));
        }
        textureStore(scene_out, p, vec4<f32>(min(c, vec3<f32>(65504.0)), peak));
        if ((u_exposure.flags & EXPOSURE_FLAG_AUTO) != 0u && all(p % METER_STEP == vec2<u32>(METER_STEP / 2u))) {
            let l = luminance(c) / select(1.0, max(u_frame.look.sky_view, 1.0), sky);
            atomicAdd(&wg_bins[bin_of(l)], select(EXPOSURE_SURFACE_WEIGHT, 1u, sky));
        }
    }
    workgroupBarrier();
    flush_bins(li);
}

var<workgroup> wg_counts: array<u32, HISTOGRAM_BINS>;

@compute @workgroup_size(128)
fn adapt(@builtin(local_invocation_index) li: u32) {
    // Take this frame's histogram and leave it cleared for the next one.
    wg_counts[li] = atomicExchange(&histogram[li], 0u);
    workgroupBarrier();
    if (li != 0u) {
        return;
    }
    var total = 0.0;
    for (var i = 0u; i < HISTOGRAM_BINS; i++) {
        total += f32(wg_counts[i]);
    }
    if (total <= 0.0) {
        return;
    }
    // Mean log2 luminance of the weighted samples between the two
    // fractions (a bin straddling a bound counts in part).
    let lo = total * u_exposure.low_fraction;
    let hi = total * (1.0 - u_exposure.high_fraction);
    var below = 0.0;
    var sum = 0.0;
    var weight = 0.0;
    for (var i = 0u; i < HISTOGRAM_BINS; i++) {
        let n = f32(wg_counts[i]);
        let take = max(min(below + n, hi) - max(below, lo), 0.0);
        sum += take * bin_log2(i);
        weight += take;
        below += n;
    }
    var mean_log2 = state.mean_log2;
    if (weight > 0.0) {
        mean_log2 = sum / weight;
    }
    // The floor: below it the exposure stops rising.
    let metered = max(mean_log2, u_exposure.floor_log2);
    // The exposure follows `strength` of the metered difference from the
    // reference scene, in EV: a dark forest is brightened, a sunlit
    // desert darkened, but not all the way to the same grey.
    let ev_goal = log2(u_exposure.key) - u_exposure.strength * (metered - u_exposure.reference_log2);
    let goal = clamp(exp2(ev_goal), u_exposure.min_exposure, u_exposure.max_exposure);
    var exposure = goal;
    let snap = (u_exposure.flags & EXPOSURE_FLAG_SNAP) != 0u || state.exposure <= 0.0;
    if (!snap) {
        // Adapt in EV, frame-rate independent.
        let ev = log2(state.exposure);
        let k = 1.0 - exp(-u_exposure.dt * u_exposure.speed);
        exposure = exp2(ev + (log2(goal) - ev) * k);
    }
    state.exposure = exposure;
    state.mean_log2 = mean_log2;
    state.target_exposure = goal;
}
