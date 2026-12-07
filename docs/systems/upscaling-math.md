# Upscaling: the maths

The conventions every upscaler shares and the formulas of the parts the
engine computes itself. The plain-words page is
[upscaling.md](upscaling.md).

## Contents

1. [Conventions](#1-conventions)
2. [Jitter](#2-jitter)
3. [Motion vectors](#3-motion-vectors)
4. [Depth and the camera](#4-depth-and-the-camera)
5. [Masks](#5-masks)
6. [FSR 1](#6-fsr-1)
7. [FSR 3.1](#7-fsr-31)
8. [DLSS and MetalFX parameters](#8-dlss-and-metalfx-parameters)
9. [Quality modes](#9-quality-modes)
10. [Bench metrics](#10-bench-metrics)

## 1. Conventions

- Internal size `I = (Iw, Ih)`, output size `O = (Ow, Oh)`, ratio
  `r = Ow / Iw`.
- Pixel `i` (integer) has its centre at `i + 0.5`. uv = pixel / size.
- Colour is display-referred: `c = tonemap(exposure * (hdr + bloom))`
  in [0, 1], linear (not sRGB encoded). The upscalers get exposure 1.

## 2. Jitter

The jitter `j` (pixels, in [-0.5, 0.5)^2) moves the projection so that
pixel `i` shows the scene at `i + 0.5 - j`. This is FSR's convention.

- TAAU and FSR 1: the engine's `taa_jitter(frame)`, Halton(2, 3) over 8
  samples, unchanged.
- FSR 3.1, DLSS, MetalFX: `halton_jitter(frame mod N)` with
  `h(k) = (H2(k + 1), H3(k + 1)) - 0.5`, `H_b` the radical inverse in
  base `b`, and `N = max(8, floor(8 r^2))` (FSR's
  `ffxFsr3UpscalerGetJitterPhaseCount`): enough samples that every
  output pixel gets about eight internal samples.

DLSS and MetalFX get `s * j` with a sign `s` (`JITTER_SIGN`, env
`LITHIUM_DLSS_JITTER_SIGN` / `LITHIUM_METALFX_JITTER_SIGN`), +1 by
default (the env vars flip it; see [upscaling.md](upscaling.md#8-backend-notes)).

## 3. Motion vectors

The engine's motion texture holds `m = uv_cur(jittered) - uv_prev(jittered)`
for the surface at the pixel. Upscalers want the unjittered offset
from the current pixel to the previous position (current to previous),
in uv:

    mv = -(m - j_uv + j_prev_uv)

with `j_uv = j / I`. FSR 3.1 reads `mv` at render resolution
(`LOW_RESOLUTION_MOTION_VECTORS`); DLSS gets a motion scale of `I`
(pixels); MetalFX gets a motion vector scale of `I` as well.

## 4. Depth and the camera

The engine's projection is reverse-Z and infinite: device depth
`d = n / z`, with `n` the near plane and `z` the view depth along the
forward axis; the sky is `d = 0`. FSR 3.1's inverted infinite
`device_to_view` constants become

    device_to_view = (-eps, n, aspect / cot(fov/2), 1 / cot(fov/2))

and view depth comes back as `z = n / d`. DLSS gets "depth inverted"
set; MetalFX `depthReversed = true`. DLSS RR gets the world-to-view and
view-to-clip matrices, row-major for row vectors (`v * M`, the RR
guide's convention: glam's column-major array of the same matrix). RR
uses them only with a specular hit distance, which the engine does not
pass.

## 5. Masks

Per internal pixel the inputs pass writes

    reactive = max over the surface's kinds of UpscaleMasks[kind]
    composition = UpscaleMasks.translucent if the ray crossed a
                  translucent surface, else 0

with the kinds sky, foliage and grass blades (only while foliage sways),
liquid, flickering emitter or flame, fire and other emitter. Defaults: foliage 0.3,
liquid 0.5, translucent 0.6, flicker 0.8, fire 0.7, emitter 0, sky 0.
Values are clamped to [0, 1].

## 6. FSR 1

EASU works in a gamma-2 space (`sqrt` on the way in, square on the way
out) as AMD's sample does on non-sRGB input. Its constants (AMD's
`FsrEasuCon`) for an `I` to `O` scale:

    con0 = (Iw/Ow, Ih/Oh, 0.5 Iw/Ow - 0.5, 0.5 Ih/Oh - 0.5)
    con1 = (1/Iw, 1/Ih, 1/Iw, -1/Ih)
    con2 = (-1/Iw, 2/Ih, 1/Iw, 2/Ih)
    con3 = (0, 4/Ih, 0, 0)

RCAS's sharpness, from the engine's `s` in [0, 1] (1 sharpest), is
`2^-(2 - 2s)` (AMD's stops: 0 is the maximum).

## 7. FSR 3.1

The WGSL passes follow AMD's passes and formulas; each shader's header
names the HLSL file it comes from, and the functions keep AMD's
structure. Constants follow
`ffxFsr3UpscalerDispatch`: `downscale = I / O`, `jitter_phases = N`,
`accumulation_per_frame` and the velocity factor at the SDK's defaults,
`delta_pre_exposure = 1`, `view_to_meters = 1`. The reconstructed
previous depth is written with `atomicMax` on the bit pattern of the
reverse-Z depth (a larger value is nearer), into a `u32` buffer cleared
every frame. Single-channel targets AMD samples bilinearly are read
with an explicit 4-tap bilinear; 8-bit unorm targets store
`round(255 v) / 255`. The luma pyramid computes only the farthest-depth
mip 1 and the shading-change pyramid mips 0 to 2, the ones read.

## 8. DLSS and MetalFX parameters

DLSS: `InWidth/InHeight = I`, `OutWidth/OutHeight = O`, quality from
the scale `1/r` (at least 0.99: DLAA; 0.65: MaxQuality; 0.55:
Balanced; below: MaxPerf), flags low-resolution motion and inverted
depth, `MV scale = I`, jitter `s j`, reset when the engine resets its
history and when the feature is (re)created, sharpness 0. RR adds the normal-roughness,
specular-albedo and diffuse-albedo guides and the two matrices.

MetalFX: input and output sizes, `inputContentWidth/Height = I`,
jitter `s j`, motion scale `I`, `depthReversed`, auto-exposure off,
reset when the history resets or the scaler is (re)created.

## 9. Quality modes

| Mode | Scale per axis |
|---|---|
| Native | 1 |
| Quality | 1 / 1.5 |
| Balanced | 1 / 1.7 |
| Performance | 1 / 2 |
| Ultra performance | 1 / 3 |

The resolution-scale steps are 0.25, 1/3, 0.5, 1/1.7, 2/3, 0.75 and 1,
so every mode has a step.

## 10. Bench metrics

The reference is the engine's TAA at scale 1 rendered at `ss` times the
output size per axis, box-filtered in linear light. Images are compared
in sRGB-encoded 8-bit, as shown.

- **PSNR** over RGB: `10 log10(1 / MSE)`, colours in [0, 1].
- **SSIM** on the luma of the 8-bit sRGB values (`0.299 R + 0.587 G +
  0.114 B`), Gaussian window sigma 1.5 truncated at radius 5,
  `C1 = (0.01 * 255)^2`, `C2 = (0.03 * 255)^2`, averaged over the
  image.
- **FLIP** (LDR-FLIP, Andersson et al. 2020), implemented from the
  paper: both images to YCxCz, filtered by the paper's contrast
  sensitivity functions for 67 pixels per degree, to a Hunt-adjusted
  L\*a\*b\*, HyAB colour distance compressed with `qc = 0.7` and the
  paper's `pc = 0.4`, `pt = 0.95`; edge and point feature differences
  from Gaussian derivative filters, `qf = 0.5`; per pixel
  `e = ec^(1 - ef)`, averaged. It is the paper's method, not NVIDIA's
  reference code, so its numbers are close to but not identical with
  the reference tool's.
