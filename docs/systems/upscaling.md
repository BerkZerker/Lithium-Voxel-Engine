# Upscaling

How the engine turns a smaller rendered image into the full-size frame,
in plain words. The formulas and conventions are on
[upscaling-math.md](upscaling-math.md); `--upscale-bench` measures and
compares the upscalers.

## Contents

1. [The short version](#1-the-short-version)
2. [Where the stage sits](#2-where-the-stage-sits)
3. [The upscalers](#3-the-upscalers)
4. [Inputs](#4-inputs)
5. [Masks](#5-masks)
6. [Choosing one: settings, A/B panel, CLI](#6-choosing-one-settings-ab-panel-cli)
7. [Risks on voxel content](#7-risks-on-voxel-content)
8. [Backend notes](#8-backend-notes)
9. [Licensing](#9-licensing)
10. [Configuring and extending](#10-configuring-and-extending)
11. [Where the code is](#11-where-the-code-is)
12. [Tests](#12-tests)

## 1. The short version

Below a resolution scale of 1 the engine traces fewer pixels than the
window has and an **upscaler** fills in the rest from this frame and the
frames before it. The engine's own upscaling TAA ("TAAU") is the default.
The other upscalers sit behind one trait, `UpscaleBackend`, chosen per
frame by `RenderSettings::upscaler`:

| Upscaler | `--upscaler` | Kind | Where it runs |
|---|---|---|---|
| TAAU (default) | `taau` | temporal, the engine's | everywhere |
| AMD FSR 1 | `fsr1` | spatial (EASU + RCAS) after the engine's TAA | everywhere |
| AMD FSR 3.1 | `fsr3` | temporal, a WGSL port of AMD's MIT-licensed code | everywhere |
| NVIDIA DLSS SR | `dlss` | temporal, ML | NVIDIA RTX on Vulkan, cargo feature `dlss` |
| NVIDIA DLSS RR | `dlss-rr` | temporal, ML, replaces the denoiser | NVIDIA RTX on Vulkan, feature `dlss` |
| Apple MetalFX | `metalfx` | temporal | Apple GPUs on Metal, feature `metalfx` |

An upscaler that cannot run (not compiled in, wrong vendor or backend,
NGX refused) is greyed out in the settings menu and the A/B panel with
the reason (one text for both and the log: `upscale::NEEDS_NVIDIA_VULKAN`,
`NEEDS_MACOS`, `NOT_BUILT_DLSS`, `NOT_BUILT_METALFX`), and if it is
asked for anyway the frame falls back to TAAU with one warning; a saved
machine setting that cannot run goes back to TAA ([settings.md](settings.md)).

## 2. Where the stage sits

The order of a frame's passes up to the exposure and the bloom does not
depend on the upscaler: the primary trace, lighting, denoising, fog,
exposure, bloom. Then:

- **TAAU** runs `taa.wgsl`.
- **FSR 1** runs the engine's TAA at the internal size into an
  internal-size history of its own (so it gets the TAA's anti-aliasing
  and stability), then EASU scales that up and RCAS sharpens it.
- **FSR 3.1, DLSS, MetalFX** first run the **inputs pass**
  (`upscale_inputs.wgsl`), which writes the four textures every
  temporal upscaler reads (section 4); then the backend writes the
  output-size image into the same history texture TAAU writes, so the
  composite (sRGB encode, particles, crosshair, debug views) reads it
  the same way whichever upscaler ran.

Only TAAU applies the composite's own sharpening; the other upscalers
sharpen themselves (RCAS) or need none.

## 3. The upscalers

**TAAU.** The engine's reprojecting TAA with neighbourhood clamping and
a Catmull-Rom history fetch, upscaling when the scale is below 1
([lighting.md](lighting.md) "TAA"). It knows the engine's
surfaces and is the cheapest.

**FSR 1.** AMD's spatial upscaler: EASU, an edge-adaptive 12-tap
Lanczos-like filter, then RCAS, a contrast-adaptive sharpener. Spatial
only, so it adds no ghosting but recovers no detail; it is the fallback
for when a temporal upscaler misbehaves.

**FSR 3.1.** A WGSL port of AMD's FSR 3.1 upscaler (FidelityFX SDK
2.3.0, the MIT-licensed files), pass for pass: prepare inputs, luma
pyramid, shading-change pyramid and detection, reactivity, luma
instability, accumulation, RCAS. It follows AMD's published source. The
differences from AMD's HLSL are for WebGPU and Apple Silicon (Metal) and
are listed in `fsr3_common.wgsl`: buffer atomics in place of texture
atomics, a 4-tap bilinear read in place of filtered float32 sampling,
8-bit targets emulated by rounding, and one dispatch per mip in place of
the single-pass downsampler. Its jitter sequence is FSR's own, longer at
lower scales (section 4).

**DLSS SR and RR.** NVIDIA's ML upscaler through NGX's C API on wgpu's
Vulkan backend. The device is created with the Vulkan extensions NGX
asks for. wgpu forbids its own encoding and raw (`as_hal_mut`)
recording on one encoder, so the backend transitions its inputs to
sampled-read and the output to storage-write on the frame's encoder,
then `UpscaleContext::record_raw` finishes that encoder, NGX records
into a command buffer of its own, and the frame continues in a fresh
encoder; the renderer submits the three in order in one submit (wgpu's
barriers at the start of the third order NGX's writes before the
composite reads them). MetalFX records the same way. Quality mode
follows the resolution scale (100 % is DLAA). Ray Reconstruction also
denoises: while it runs the engine's à-trous filter is switched off and
the inputs pass also writes the guide buffers RR needs (normal and
roughness, specular albedo, diffuse albedo).

**MetalFX.** Apple's temporal scaler on wgpu's Metal backend. MetalFX
writes a texture of its own, which a copy pass moves into the engine's
output.

## 4. Inputs

The inputs pass gives every temporal upscaler, at the internal size:

- **colour**: this frame's colour after the exposure, bloom and tone
  map, before the sRGB encode: display-referred, in [0, 1]. The engine's
  TAA works on this signal and the backends are configured for LDR
  input; no HDR range or exposure texture is passed.
- **depth**: reverse-Z device depth of the engine's infinite
  projection; 0 is the sky.
- **motion**: per pixel, the uv offset to where the surface was last
  frame, without jitter.
- **masks**: the reactive and the transparency-and-composition masks
  (section 5).
- **jitter** and the previous frame's jitter, the frame's camera and,
  for DLSS RR, the matrices and guide buffers.

Particles (spray, sparks) and the crosshair are drawn by the composite,
after the upscaler, so they never enter any history and cannot ghost.

## 5. Masks

The **reactive mask** tells a temporal upscaler how much to trust this
frame over its history. The engine knows which surfaces move or change
by themselves, so it writes the mask from the G-buffer instead of
guessing from colour: swaying foliage and grass, liquids, flickering
emitters (torches), fire, other emitters and the sky each get a value
from `UpscaleMasks` (`RenderSettings::upscale_masks`). The
**transparency-and-composition mask** marks translucent surfaces, whose
colour mixes what lies behind them. Both go to FSR 3.1 and DLSS;
MetalFX's temporal scaler has no mask input.

## 6. Choosing one: settings, A/B panel, CLI

- `RenderSettings::upscaler` and `RenderSettings::resolution_scale`
  (seven steps from 0.25 to 1).
- The settings menu's Video tab, "upscaler" (machine settings, saved):
  every built-in upscaler and "off" (`taa = false`); ones that cannot
  run here greyed with the reason; a switch is live.
- The A/B panel's "upscaler" choice (Quality group) lists every
  built-in upscaler; ones that cannot run here are greyed with the
  reason.
- `--upscaler taau|fsr1|fsr3|dlss|dlss-rr|metalfx` and
  `--resolution-scale S` (alias `--render-scale`).
- `--upscale-bench PATH` measures all available upscalers.

Any upscaler and any scale can follow any other at runtime. A switch
frees what the previous upscaler holds (its backend's resources, the
inputs pass's textures when TAAU follows) and resets the new one's
history, also when it was selected before. A change of internal size
first rebinds every pass to a 1x1 G-buffer and waits for the GPU, so the
old size's textures are freed before the new size's are made
(`renderer/sizes.rs`): a switch needs the memory of one size, not of
both. A resize that still runs out of GPU memory (another program holds
it) is logged once, its frames are skipped
(`RendererStats::out_of_memory`) and it is retried each frame until it
fits; the stage frees and remakes a backend's lazily made resources the
same way.

## 7. Risks on voxel content

Micro-voxel worlds are hard for upscalers built on smooth-surface
assumptions:

- **Sharp voxel edges and thin grass blades** are sub-pixel at the
  internal size; a temporal upscaler rebuilds them over the jitter
  sequence, a spatial one cannot, and an ML one may smooth them into
  something that looks like a mesh. Compare `grass_close` and
  `grass_far` in the bench.
- **Swaying foliage** moves without its motion vectors saying so
  exactly (the motion is the surface's, not the blade's sway); the
  foliage reactive value trades ghosting against shimmer.
- **Path-traced noise** (one bounce per pixel, before the denoiser) is
  what DLSS RR was trained on; the other upscalers see the engine's
  denoised image. RR without the engine's à-trous filter is a different
  look, not only a different upscaler.
- **Water and translucent surfaces** have motion that is the surface's
  but colour from behind it; the composition mask covers them.
- **The sky** has depth 0 and motion from the camera's rotation only.

## 8. Backend notes

- **DLSS** (Vulkan): the engine's jitter is handed to DLSS with sign +1;
  `LITHIUM_DLSS_JITTER_SIGN=-1` flips it and gives a visibly softer
  image. RR's matrices do not change its output (it reads them only with
  a specular hit distance, which the engine does not pass); they follow
  the RR guide's layout. The engine has run DLSS on Linux with DLSS SDK
  310.9.16; the Windows link path in `build.rs` has not been built. If
  the device fails to start with NGX's extensions, set `LITHIUM_DLSS=0`:
  the engine then never asks for them.
- **MetalFX**: the jitter sign is +1; `LITHIUM_METALFX_JITTER_SIGN=-1`
  flips it. MetalFX gets the engine's r32float depth texture as its depth
  input.
- **FSR 3.1 and FSR 1** run on any backend wgpu supports, including
  software Vulkan (lavapipe).

## 9. Licensing

Only code compatible with the engine's open-source licence is included.
No leaked, decompiled or reverse-engineered code is used anywhere.

- **FSR 1 and FSR 3.1**: ported from the FidelityFX SDK files that
  AMD lists under the MIT licence; the licence text and AMD's copyright
  notice are kept in the shader files (`fsr1.wgsl`, `fsr3_common.wgsl`).
  The rest of the FidelityFX SDK is under a more restrictive licence and
  nothing of it is used.
- **DLSS**: NVIDIA's DLSS SDK licence allows shipping DLSS in a product
  in object form, with NVIDIA's notices, but not putting the SDK under
  an open-source licence. So the SDK is not in this repository: the
  `dlss` feature links it from a checkout you fetch yourself
  (`DLSS_SDK`), and the NGX declarations in `dlss/ngx.rs` are written
  by hand from the public headers' names and layouts. A binary built
  with `dlss` carries NVIDIA's terms.
- **MetalFX**: a system framework on macOS; nothing to ship.
- **FSR 4** is not supported: AMD ships it only as closed, signed
  DirectX 12 libraries, which wgpu's Vulkan and Metal backends cannot
  load, and its source is not public.
- **XeSS** is not supported: Intel ships closed binaries whose licence
  forbids modification, and the other upscalers cover its hardware.

### DLSS

To build with DLSS (an NVIDIA RTX GPU under Vulkan):

1. Clone NVIDIA's SDK from <https://github.com/NVIDIA/DLSS> with Git LFS
   (the libraries are LFS objects: run `git lfs pull` in the checkout if
   `lib/` holds pointer files).
2. Set `DLSS_SDK` to the checkout and build with the feature:
   `DLSS_SDK=/path/to/DLSS cargo build --release -p lithium-app --features dlss`.
   `build.rs` links `lib/Linux_x86_64/libnvsdk_ngx.a` (on Windows,
   `lib/Windows_x86_64/x64/nvsdk_ngx_d.lib`) and fails with a message
   naming the missing file otherwise.
3. Run with `--upscaler dlss` or `--upscaler dlss-rr`. If `DLSS_SDK` is
   still set at run time the DLSS runtime libraries are loaded from the
   SDK's `lib/<platform>/rel` folder, otherwise from beside the
   executable.

## 10. Configuring and extending

A game registers its own upscaler with `Renderer::register_upscaler`
(an `UpscaleBackend`) and selects the returned `Upscaler::Custom`; it
tunes the reactive mask with `RenderSettings::upscale_masks`. See
[extending.md](extending.md) "Upscalers".

## 11. Where the code is

Under `crates/lithium-render/`:

- `src/upscale/mod.rs`: `Upscaler`, `UpscaleQuality`, availability,
  jitter, the `UpscaleBackend` trait.
- `src/upscale/stage.rs`: the stage the frame runs (lazy backends,
  fallback, timing).
- `src/upscale/inputs.rs` + `shaders/upscale_inputs.wgsl`: the inputs
  pass and masks.
- `src/upscale/fsr1.rs` + `shaders/fsr1.wgsl`, `fsr_rcas.wgsl`.
- `src/upscale/fsr3/` + `shaders/fsr3_*.wgsl`.
- `src/upscale/dlss/` (feature `dlss`; `build.rs` links the SDK).
- `src/upscale/metalfx.rs` + `shaders/upscale_copy.wgsl` (feature
  `metalfx`, macOS).

`crates/lithium-app/src/upscale_bench/` is `--upscale-bench`.

## 12. Tests

`cargo test -p lithium-render`: the upscaler names round-trip, TAAU's
jitter is the engine's, FSR's phase count and jitter, the quality
scales, FSR 1's EASU constants against AMD's, FSR 3.1's constants, the
mask uniform, the NGX struct layouts against the headers (with
`dlss`), the shaders parse (naga). `cargo test -p lithium-app`: the
A/B field lists every built-in upscaler, the bench options and scenes
parse, the reference downsample averages in linear light, and the
metrics (PSNR, SSIM, FLIP) on known images.
`crates/lithium-render/tests/gpu_upscale_switch.rs` (ignored, needs a GPU;
`--features dlss` for DLSS): every upscaler here and off (TAA off) at
every menu scale, switched in both directions, raises no wgpu error;
with `LITHIUM_GPU_FILL=1` (it fills the GPU's memory for a moment) a
resize starved of memory skips its frames without errors and renders
cleanly once the memory is back.
