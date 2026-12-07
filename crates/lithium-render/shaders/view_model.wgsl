// view_model.wgsl: the held view (docs/systems/view-model.md,
// view-model-math.md): after the composite pass, each posed model's
// small voxel grid is walked in view space at output resolution (four
// samples a pixel), lit by the sun, the sky and the held torch, exposed
// and tone mapped like the scene, and blended over the frame (no depth
// test: the held view is in front of everything). Presentation only: it
// reads no world structure. Bind group 1: frame.wgsl; group 2 (Rust twin:
// lithium_render::passes::view_model::ViewModelPass::create_layout): the
// uniform, the voxels, the palette, the exposure uniform and state;
// group 3: sky.wgsl.

#include "sky.wgsl"
#include "tonemap.wgsl"

// Rust twin: lithium_render::view_model::ViewModelInstance (176 bytes).
struct ViewModelInstance {
    // View space (metres; x right, y up, z forward) to the grid (voxels
    // from its corner).
    view_to_grid: mat4x4<f32>,
    // World directions of the grid's +x, +y and +z (unit; w unused).
    axis_x: vec4<f32>,
    axis_y: vec4<f32>,
    axis_z: vec4<f32>,
    // The screen rectangle it covers, NDC: min x, min y, max x, max y.
    rect: vec4<f32>,
    // Grid size (xyz) and its first voxel in vm_voxels (w).
    dims: vec4<u32>,
    // x: its first entry in vm_palette.
    extra: vec4<u32>,
    // x: the glow (emission scale: 1 lit, 0 an unlit torch).
    params: vec4<f32>,
}

// Rust twin: lithium_render::view_model::ViewModelUniform (480 bytes).
struct ViewModelUniform {
    draws: array<ViewModelInstance, VIEW_MODEL_MAX_DRAWS>,
    // World directions of view space's x (right), y (up), z (forward).
    view_x: vec4<f32>,
    view_y: vec4<f32>,
    view_z: vec4<f32>,
    // tan of half the field of view across (x) and up (y); output size
    // in pixels (zw).
    lens: vec4<f32>,
    // x: the sun's visibility at the camera, y: how much sky it sees.
    light: vec4<f32>,
    // The held light: view-space position (xyz), glowing area m² (w; 0
    // none).
    torch_pos: vec4<f32>,
    // Its radiance (rgb).
    torch_color: vec4<f32>,
    // x: draws in use.
    counts: vec4<u32>,
}

// Rust twin: lithium_render::view_model::ViewModelColourGpu (32 bytes).
struct ViewModelColour {
    // Linear albedo (rgb), colour variation scale (a).
    albedo: vec4<f32>,
    // Emitted radiance (rgb).
    emission: vec4<f32>,
}

@group(2) @binding(0) var<uniform> u_vm: ViewModelUniform;
// Every model's voxels: 0 empty, else its palette entry + 1, at
// x + y*sx + z*sx*sy from its first voxel.
@group(2) @binding(1) var<storage, read> vm_voxels: array<u32>;
@group(2) @binding(2) var<storage, read> vm_palette: array<ViewModelColour>;
@group(2) @binding(3) var<uniform> u_exposure: ExposureUniform;
// Written by exposure.wgsl `adapt` earlier in the frame.
@group(2) @binding(4) var<storage, read> exposure_state: ExposureState;

// Samples per pixel (a rotated grid: the edges of a moving tool do not
// crawl).
const VM_SAMPLES: u32 = 4u;
// The ground's albedo in the bounce estimate (spray.wgsl's BOUNCE_ALBEDO).
const VM_BOUNCE_ALBEDO: f32 = 0.25;
// Display-referred fill light, so a held tool stays readable in a dark
// place (a fraction of white after the tone curve).
const VM_FILL: f32 = 0.035;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> VsOut {
    let r = u_vm.draws[i].rect;
    // Two triangles over the rectangle: corners (0,0) (1,0) (0,1),
    // (0,1) (1,0) (1,1); bit v of 50 is the x corner, of 44 the y.
    let cx = f32((50u >> v) & 1u);
    let cy = f32((44u >> v) & 1u);
    var out: VsOut;
    out.pos = vec4<f32>(mix(r.x, r.z, cx), mix(r.y, r.w, cy), 0.0, 1.0);
    return out;
}

// The nearest filled voxel along a view ray.
struct VmHit {
    // Distance along the unit view ray, metres (1e30: none).
    t: f32,
    // Voxel value (0: no hit).
    value: u32,
    // The draw it belongs to.
    draw: u32,
    // The grid axis of the face entered and its sign.
    axis: u32,
    sgn: f32,
    cell: vec3<i32>,
}

fn vm_miss() -> VmHit {
    var h: VmHit;
    h.t = 1e30;
    h.value = 0u;
    h.draw = 0u;
    h.axis = 0u;
    h.sgn = 1.0;
    h.cell = vec3<i32>(0);
    return h;
}

// Draw `i`'s first filled voxel along `dir` (unit, view space) nearer
// than `best` (Amanatides-Woo through the grid; view-model-math §4).
fn vm_trace(i: u32, dir: vec3<f32>, best: f32) -> VmHit {
    var h = vm_miss();
    let m = u_vm.draws[i].view_to_grid;
    let dims = u_vm.draws[i].dims;
    let o = (m * vec4<f32>(0.0, 0.0, 0.0, 1.0)).xyz;
    let d = (m * vec4<f32>(dir, 0.0)).xyz;
    let size = vec3<f32>(dims.xyz);
    let tiny = abs(d) < vec3<f32>(1e-12);
    let inv = 1.0 / select(d, vec3<f32>(1e-12), tiny);
    let ta = -o * inv;
    let tb = (size - o) * inv;
    let lo = min(ta, tb);
    let hi = max(ta, tb);
    let enter = max(max(lo.x, lo.y), max(lo.z, 0.0));
    let exit = min(min(hi.x, hi.y), hi.z);
    if (exit <= enter || enter >= best) {
        return h;
    }
    // The face the ray enters by (when it starts outside).
    var axis = 2u;
    if (lo.x >= lo.y && lo.x >= lo.z) {
        axis = 0u;
    } else if (lo.y >= lo.z) {
        axis = 1u;
    }
    let isize = vec3<i32>(dims.xyz);
    var cell = clamp(vec3<i32>(floor(o + d * enter)), vec3<i32>(0), isize - 1);
    let stp = vec3<i32>(sign(d));
    let delta = abs(inv);
    var side = (vec3<f32>(cell) + max(vec3<f32>(stp), vec3<f32>(0.0)) - o) * inv;
    side = select(side, vec3<f32>(1e30), stp == vec3<i32>(0));
    var t = enter;
    for (var k = 0u; k < 3u * VIEW_MODEL_MAX_EDGE; k++) {
        let c = vec3<u32>(cell);
        let v = vm_voxels[dims.w + c.x + c.y * dims.x + c.z * dims.x * dims.y];
        if (v != 0u) {
            h.t = t;
            h.value = v;
            h.draw = i;
            h.axis = axis;
            h.sgn = -sign(d[axis]);
            h.cell = cell;
            return h;
        }
        if (side.x < side.y && side.x < side.z) {
            axis = 0u;
        } else if (side.y < side.z) {
            axis = 1u;
        } else {
            axis = 2u;
        }
        t = side[axis];
        if (t >= exit || t >= best) {
            break;
        }
        cell[axis] += stp[axis];
        side[axis] += delta[axis];
        if (any(cell < vec3<i32>(0)) || any(cell >= isize)) {
            break;
        }
    }
    return h;
}

// The exposure multiplier of this frame (composite.wgsl's frame_exposure).
fn vm_exposure() -> f32 {
    var e = u_frame.exposure;
    if ((u_exposure.flags & EXPOSURE_FLAG_AUTO) != 0u && exposure_state.exposure > 0.0) {
        e = exposure_state.exposure;
    }
    return e * u_exposure.compensation;
}

fn vm_linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let lo = c * 12.92;
    let hi = 1.055 * pow(c, vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(hi, lo, c <= vec3<f32>(0.0031308));
}

// The display colour (linear) of hit `h` along `dir` at exposure `e`.
fn vm_shade(h: VmHit, dir: vec3<f32>, e: f32) -> vec3<f32> {
    let i = h.draw;
    let c = vm_palette[u_vm.draws[i].extra.x + h.value - 1u];
    var axis = u_vm.draws[i].axis_z.xyz;
    if (h.axis == 0u) {
        axis = u_vm.draws[i].axis_x.xyz;
    } else if (h.axis == 1u) {
        axis = u_vm.draws[i].axis_y.xyz;
    }
    let n = axis * h.sgn;
    // The world's per-voxel variation: +-8 % times the material's scale.
    let r = f32(hash3i(h.cell + vec3<i32>(i32(i) * 101)) & 0xFFFFu) / 65535.0;
    let albedo = c.albedo.rgb * max(1.0 + (r - 0.5) * 0.16 * c.albedo.a, 0.0);
    let sun = u_frame.sun_dir;
    let sun_rgb = u_frame.sun_color * u_frame.sun_intensity;
    let open = u_vm.light.y;
    var light = sun_rgb * (u_vm.light.x * max(dot(n, sun), 0.0));
    light += sky_ambient(n) * open;
    light += sun_rgb * (max(sun.y, 0.0) * VM_BOUNCE_ALBEDO * open);
    if (u_vm.torch_pos.w > 0.0) {
        // The held light as a small glowing surface: its solid angle by
        // the cosine (view-model-math §5).
        let to = u_vm.torch_pos.xyz - dir * h.t;
        let d2 = max(dot(to, to), 1e-4);
        let lv = to * inverseSqrt(d2);
        let l = u_vm.view_x.xyz * lv.x + u_vm.view_y.xyz * lv.y + u_vm.view_z.xyz * lv.z;
        let omega = min(u_vm.torch_pos.w / d2, 2.0 * PI);
        light += u_vm.torch_color.rgb * (omega / PI * max(dot(n, l), 0.0));
    }
    let hdr = albedo * light + c.emission.rgb * u_vm.draws[i].params.x;
    let shown = tonemap_graded(hdr * e, exposure_grade(u_exposure));
    return min(shown + albedo * VM_FILL, vec3<f32>(1.0));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let size = u_vm.lens.zw;
    let e = vm_exposure();
    let count = min(u_vm.counts.x, VIEW_MODEL_MAX_DRAWS);
    var sum = vec3<f32>(0.0);
    var hits = 0u;
    for (var s = 0u; s < VM_SAMPLES; s++) {
        // A rotated grid: x offsets -1/8, -3/8, 3/8, 1/8; y -3/8 .. 3/8.
        let off = vec2<f32>(f32((s * 3u + 1u) % 4u), f32(s)) * 0.25 - 0.375;
        let px = in.pos.xy + off;
        let ndc = vec2<f32>(px.x / size.x * 2.0 - 1.0, 1.0 - px.y / size.y * 2.0);
        let dir = normalize(vec3<f32>(ndc.x * u_vm.lens.x, ndc.y * u_vm.lens.y, 1.0));
        var h = vm_miss();
        for (var i = 0u; i < count; i++) {
            let c = vm_trace(i, dir, h.t);
            if (c.value != 0u) {
                h = c;
            }
        }
        if (h.value != 0u) {
            var shown = vm_shade(h, dir, e);
            if ((u_frame.flags & FRAME_FLAG_ENCODE_SRGB) != 0u) {
                shown = vm_linear_to_srgb(shown);
            }
            sum += shown;
            hits += 1u;
        }
    }
    if (hits == 0u) {
        discard;
    }
    // Premultiplied: the samples that hit over the ones that did not.
    let n = f32(VM_SAMPLES);
    return vec4<f32>(sum / n, f32(hits) / n);
}
