# Lighting: the maths

Notation, estimators, filters and formulas behind [lighting.md](lighting.md),
with every constant traced to the code and the tests that pin it down.

## Notation

| Symbol | Meaning | Code |
|---|---|---|
| $x$, $n$ | surface point (metres, render-relative) and unit normal | `Surface.origin`, `Surface.n` |
| $\omega$ | unit direction | |
| $\rho$ | albedo (linear RGB, after variation) | `surface_albedo` |
| $L_e$ | emitted radiance | `GpuMaterial.emission` |
| $\hat s$ | unit direction to the sun centre | `FrameUniform.sun_dir` |
| $\alpha_s$ | sun angular radius used for shadows | `sun_radius_deg` → `sun_tan_radius` $=\tan\alpha_s$ |
| $c_s$, $I_s$ | sun colour (after extinction) and intensity | `sun_color`, `sun_intensity` |
| $V(x,\omega)$ | 1 if the ray from $x$ along $\omega$ escapes, else 0 | `!trace_secondary(..).hit` |
| $D$, $I$ | direct and indirect light per unit albedo | `out_direct`, `out_indirect` |
| $A(n)$ | sky ambient estimate | `sky_ambient` |
| $G(\omega)$ | sky radiance without the sun disc | `sky_without_sun` |
| $Y(c)$ | Rec. 709 luminance $0.2126r + 0.7152g + 0.0722b$ | `luminance`, `common.wgsl` |
| $u=(u_1,u_2)$ | a 2D sample in $[0,1)^2$ | `sample2` |
| $v_\ell$ | voxel edge at level $\ell$: $2^\ell/16$ m | `lod_voxel_size`, `common.wgsl` |
| $N$ | temporal history length (frames) | `moments.x` |
| $k$ | GI interleave, pixels per bounce sample (1, 2, 4) | `gi_interleave` |
| $\alpha_{\min}$ | lower bound of the temporal blend | `temporal_alpha_min` |

## The rendering equation as used

The reflected radiance of a Lambertian surface is

$$
L_o(x,\omega_o) = L_e(x) + \frac{\rho(x)}{\pi}\int_{H^2(n)} L_i(x,\omega)\,(n\cdot\omega)\,d\omega .
$$

Lithium splits incoming light into the sun disc $\Omega_s$ and everything
else (sky and other surfaces), and stores each part **per unit albedo**,
i.e. irradiance divided by $\pi$:

$$
D(x) = \frac1\pi\int_{\Omega_s} L_i\,(n\cdot\omega)\,d\omega,\qquad
I(x) = \frac1\pi\int_{H^2\setminus\Omega_s} L_i\,(n\cdot\omega)\,d\omega,\qquad
L_o = L_e + \rho\,(D + I).
$$

The last equation is exactly what the composite evaluates
(`composite.wgsl`). The sun is modelled as a disc of uniform radiance
$L_s$ and solid angle $\Omega_s$ with $L_s\Omega_s/\pi \equiv c_s I_s$, so
for a fully lit point with a small sun

$$
D \approx c_s I_s\,\max(0, n\cdot\hat s)\;\bar V,\qquad \bar V = \frac{1}{\Omega_s}\int_{\Omega_s} V(x,\omega)\,d\omega .
$$

$\bar V\in[0,1]$ is the visible fraction of the disc: 1 in full sun, 0 in
umbra, fractional in the penumbra.

Indirect light for **one bounce**: a ray from $x$ along $\omega$ either
escapes, seeing $G(\omega)$, or hits a surface $y$ whose outgoing radiance
is replaced by a one-level approximation

$$
\tilde L(y) = \rho(y)\big(D(y) + 0.55\,A(n_y)\big) + L_e(y)
$$

The exact value would be $\rho(y)(D(y)+I(y))+L_e(y)$; this fallback does
not trace the hit's own sky visibility and uses an unoccluded sky
estimate scaled by an openness instead: the hit face's baked openness
$\bar o_y$ once its light page entry has 8 samples, else 0 while the
pixel's own face has an entry not ready yet (`BakedSky::guess`:
a transient a few frames long, chosen as the least biased fallback),
else 0.55 times the camera's sky openness
(`unknown_openness`).

**The baked sky.** Write the indirect light
as the sky's part and the sun's bounce,
$I(x) = I_{\text{sky}}(x) + I_\odot(x)$. Where the pixel's own face has a
ready light page entry, the sky's part is not traced: it is the entry's
baked openness and sky transfer under a white sky times this frame's sky
([Light pages](#light-pages)),

$$
\hat I_{\text{sky}} = \bar o_k\,A(n) + \bar T_k\,A(+\hat y),
$$

and the bounce ray carries only the sun its hit bounces,
$\tilde L(y) = \rho(y)\,D(y) + L_e(y)$ on a hit and 0 on a miss.
Elsewhere (no ready entry) the bounce ray estimates both as above.

## One-sample estimators

**Direct.** With $\omega_j$ drawn from the sun disc (next section) the
shader computes

$$
\hat D = c_s I_s\,\max(0, n\cdot\hat s)\,V(x,\omega_j)\,[\,n\cdot\omega_j > 0\,]
$$

(`sun_light`, `lighting_sun.wgsl`). If $\omega_j$ is uniform over the
disc in solid angle, $\mathbb E[V(x,\omega_j)] = \bar V$, so
$\mathbb E[\hat D] = D$: the estimator is unbiased for the small-sun model.
Two small deviations: the cosine is taken at the disc centre rather than
per sample (error of order $\alpha_s$ in the cosine), and the disc is
sampled uniformly in its tangent plane, not exactly in solid angle (error
of order $\alpha_s^2$, see below). At $\alpha_s = 0.5°$ both are far below
the noise.

**Indirect.** With $\omega$ drawn with density $p(\omega) = (n\cdot\omega)/\pi$,

$$
\hat I = \frac{1}{\pi}\,\frac{L(\omega)\,(n\cdot\omega)}{p(\omega)} = L(\omega),
$$

so the indirect texel is simply the radiance the bounce ray sees
(`light_bounce`, `lighting_bounce.wgsl`), and $\mathbb E[\hat I] = I$ whenever $L(\omega)$
is exact. With $m$ = `gi_rays` rays the shader averages $m$ such samples.
The as-built estimator departs from the exact one-bounce integral in four
known ways, each a bias:

| Source | Effect | Code |
|---|---|---|
| $\bar o_y A(n_y)$, 0 or $0.55\,A(n_y)$ instead of $I(y)$ at the hit (only where the pixel's face has no baked sky) | the hit's own bounces left out; over-lit caves where the hit face has no entry yet | `hit_openness`, `SECONDARY_AMBIENT` |
| the baked sky: one value a voxel face, a face average over its samples instead of the pixel's own point | no contact shading within a face from the sky; the sky's shape fixed to the six-face cube | `baked_sky`, `lpage_sky` |
| luminance clamp $\tilde L \leftarrow \tilde L\cdot\min(1, 24/Y(\tilde L))$ | energy loss near small bright emitters | `MAX_BOUNCE_LUMINANCE`, `lighting.wgsl` |
| bounce rays end at `gi_distance` (48 m), the shadow ray at the hit at 32 m; one that found nothing counts as escaped only if `trace_escapes` finds nothing in 64 m more at the coarsest level | occluders beyond limit + 64 m ignored (a sealed chamber wider than that still sees sky) | `BOUNCE_SHADOW_DISTANCE`, `ESCAPE_DISTANCE`, `secondary.wgsl` |
| coarser levels along the ray (any-rule voxels are fatter) | slightly more occlusion far from $x$ | `trace_secondary_world` |

The sun term at the hit is itself a one-sample estimate $\hat D(y)$ with
an independent sample (dimension $2+2i$), so the product of the two
estimators remains unbiased for the model above.

## Sun disc sampling

`sun_sample` (`lighting.wgsl`) builds an orthonormal basis $(t, b, \hat s)$
with the branchless method of Duff et al. 2017 (`basis`, `common.wgsl`)
and returns

$$
r = \tan\alpha_s\sqrt{u_1},\qquad \phi = 2\pi u_2,\qquad
\omega = \operatorname{normalize}\big(\hat s + r\cos\phi\,t + r\sin\phi\,b\big).
$$

$r = R\sqrt{u_1}$, $\phi=2\pi u_2$ is the standard area-uniform map onto a
disc of radius $R=\tan\alpha_s$ in the plane one unit along $\hat s$. A
point at angle $\gamma$ off the centre subtends $d\omega = \cos^3\gamma\,dA$,
so the solid-angle density is

$$
p_\Omega(\omega) = \frac{1}{\pi\tan^2\alpha_s\,\cos^3\gamma},\qquad \gamma\le\alpha_s ,
$$

which is uniform to first order; its relative variation over the disc is
$1/\cos^3\alpha_s - 1 \approx \tfrac32\alpha_s^2$, about $1.1\times10^{-4}$
at $0.5°$ and $4\times10^{-3}$ at $3°$.

## Leaf transmission

Implemented in `lighting_sun.wgsl` `sun_light` under the `TRANSMISSION`
override. A material with transmission $\tau\in[0,1]$
and linear tint $c$ is a thin diffuse transmitter: of the sun its lit
face receives, $E_\odot\,(n_{\text{far}}\cdot l)$, a share $\tau c$ leaves
the other face. For a face with normal $n$ turned away from the sun
($n\cdot l_\odot<0$) the light per unit albedo is

$$
E_t = \tau\,c\,E_\odot\,(-n\cdot l)\;V(x_e, l)\prod_{k} \tau_k c_k ,
$$

$l$ the jittered sun direction, $x_e$ the point where the ray from the
hit point $x$ along $l$ leaves the face's voxel $[b, b+s]^3$ (the slab
exit $t_e = \min_i \max\big((b_i - x_i)/l_i, (b_i+s-x_i)/l_i\big)$, the
ray then pushed $\epsilon = 0.02$ voxels past it), $V$ the visibility from
there, and the product over at most three transmitting voxels the ray
crosses (each hit voxel $k$ is left through its exit and the walk goes
on from its level): a transmitting surface's front face takes the same
product. With $\tau = 0$ nothing changes, so a palette without such a
material needs no variant. The pack's `look.toml` `[foliage]
tree_transmission` is $\tau$ (tint white unless set) of every opaque
`foliage` and `tree` material without a `transmission` of its own
(applied to the uploaded palette only). Cost: one sun ray for the back
faces (about half of a canopy's pixels) plus up to three restarts inside
the canopy.

## Cosine-weighted hemisphere sampling

`cosine_sample` (`lighting.wgsl`) is Malley's method: sample the unit
disc uniformly and project up onto the hemisphere.

$$
r=\sqrt{u_1},\quad \phi = 2\pi u_2,\quad
\omega_{\text{local}} = \big(r\cos\phi,\; r\sin\phi,\; \sqrt{1-u_1}\big),\quad
\omega = [\,t\;b\;n\,]\,\omega_{\text{local}} .
$$

Derivation: the disc density is $1/\pi$ per unit area; projecting onto the
hemisphere, $dA = \cos\theta\,d\omega$, so
$p(\omega) = \cos\theta/\pi$, the density used above. Because the sample
pair comes from blue noise rotated by R2, the cosine-weighted directions
inherit the stratification in both screen space and time.

## Sample generation: blue noise and R2

`sample2(p, d)` (`lighting.wgsl`) for pixel $p$, dimension $d$ and
frame $f$:

$$
o_d = (29d+7,\; 47d+13),\qquad
b = \big(B[(p+o_d)\bmod 64],\; B[(p+o_d+(32,19))\bmod 64]\big),
$$

$$
i = f + 7919\,d,\qquad
r = \Big(\operatorname{frac}\!\big(i/\varphi\big),\ \operatorname{frac}\!\big(i/\varphi^2\big)\Big),\qquad
u = \operatorname{frac}(b + r),
$$

where $B$ is the blue-noise map and $\varphi \approx 1.3247179572$ is the
plastic number, the real root of $\varphi^3 = \varphi + 1$. The shader
evaluates $r$ in 0.32 fixed point: the multipliers
$3242174889 = \lfloor 2^{32}/\varphi\rfloor$ and
$2447445413 = \lfloor 2^{32}/\varphi^2\rfloor$, wrapped multiplication
(mod $2^{32}$), then the top 24 bits divided by $2^{24}$. Adding a fixed
offset $b$ modulo 1 (a Cranley-Patterson rotation) keeps the
low-discrepancy property of the R2 points over frames, while different
pixels start from blue-noise-distributed offsets.

Dimension use: $d=0$ sun ray at the primary hit; for bounce ray $i$,
$d = 1+2i$ for its direction and $d = 2+2i$ for the shadow ray at its hit.

**Void-and-cluster** (`blue_noise.rs`): an energy field
$E(q) = \sum_{p\in S} \exp\!\big(-\lVert q-p\rVert_{\text{torus}}^2/2\sigma^2\big)$
with $\sigma = 1.5$ pixels. From a 10 % white-noise pattern, repeatedly
move the tightest cluster (set pixel of highest $E$) to the largest void
(unset pixel of lowest $E$) until stable; then rank by removing clusters
(ranks below the initial count) and filling voids (the rest). Values are
$(r + 0.5)/4096$, each rank exactly once. Cost $O(N^2)$ for $N = 4096$,
a few milliseconds at startup.

## LOD stepping of secondary rays

`trace_secondary_world` (`secondary.wgsl`) with start level $\ell$
and segment length $S$ voxels traces

$$
\text{segment } j:\quad t\in\big[(2^j-1)\,s_0,\ (2^{j+1}-1)\,s_0\big)\ \text{at level } \ell+j,\qquad s_0 = S\,v_\ell ,
$$

and the coarsest level runs to $t_{\max}$. Segment $j$ is $2^j s_0 = S\,v_{\ell+j}$
long, i.e. always $S$ voxels of its own level. At distance $t$ the voxel
size is therefore about $(t+s_0)/S$: a cone of half-angle roughly $1/S$
radians. $S = 8$ for sun rays, $S = 4$ for bounce rays and for the shadow
ray at a bounce hit (`secondary.wgsl`, `lighting.wgsl`). The first segment at the
surface's own level means the coarser, fatter any-rule geometry starts
only beyond $s_0$, so a surface never shadows itself through its own
coarse voxel. Objects are traced once at full detail up to the world hit.

Rays that show the world to the camera (reflections and the view through
glass and water, `trace_view`) do not step: they take the primary rays'
schedule from the surface, level $\ell' \ge \ell$ the finest whose window
holds the point and whose `max_trace_distance` reaches $t$, so a
reflected point at distance $t$ from the surface is drawn at least as
finely as the camera would draw it $t$ metres away.

## Sun path

**Path** (`SunPath::sun_dir`, `lithium_core::sky`, read
at the world's hour $H$ every frame), latitude $\lambda$ (35°), declination
$\delta$ (0°, an equinox), hour angle $h = 2\pi\,(H-12)/24$:

$$
\hat e = \big(-\sin h,\ \cos\lambda\cos h,\ \sin\lambda\cos h\big),\qquad
\hat p = (0,\ \sin\lambda,\ -\cos\lambda),\qquad
\hat s = \operatorname{normalize}\big(\cos\delta\,\hat e + \sin\delta\,\hat p\big),
$$

with $\hat p$ the celestial pole (north is $-Z$). At noon on an equinox
$\hat s = (0, \cos\lambda, \sin\lambda)$: elevation $90° - \lambda = 55°$
towards +Z; the noon elevation is $90° - \lambda + \delta$ in general. For
$\delta = 0$ the sun is $\hat e$ normalised, with $\lambda$ as $35\pi/180$
in `f32`.

**Key light** (`sun::SkyLights`). The moon is $\hat m = -\hat s$. With
$c_s$, $c_m$ the sun's and moon's colours after the atmosphere (below) and
$I_s$, $I_m$ their intensities, the key light is the moon when
$Y(c_m) I_m > Y(c_s) I_s$ (Rec. 709 luminance), else the sun; the
`FrameUniform` sun fields carry the key light. The other body lights the
sky tables with $E' = \pi\,I'\,c'_{\text{top}}\,k_{\text{sky}}$ along
$-\hat k$ while its elevation is above $-20°$, else $E' = 0$ and the second
integral is skipped.

**Star sphere** (`SunPath::sky_rotation`). With the meridian point
$\hat q = (0, \cos\lambda, \sin\lambda)$ and $\hat x = (1, 0, 0)$, the rows of
the world-to-sphere rotation are
$\hat a = \cos h\,\hat q - \sin h\,\hat x$, $\hat b = \sin h\,\hat q + \cos h\,\hat x$
and $\hat p$: the sun's own sphere coordinates are constant, so the sky
turns once a day about $\hat p$. A direction $\omega$ maps to sphere
coordinates $c = (\hat a\cdot\omega, \hat b\cdot\omega, \hat p\cdot\omega)$,
then to a cube face and its gnomonic $uv \in [-1, 1]^2$, $N = 256$ cells
per face edge. A cell holds a star with probability $\rho$ (`density`,
0.35) at a hashed point of its inner 70 %; its flux is
$F = \min(F_0\,u^{-2/3}, F_1)$ for a uniform $u$ ($F_0 = 2\cdot10^{-8}$,
$F_1 = 4\cdot10^{-6}$; the count brighter than $F$ falls as $F^{-3/2}$),
drawn as

$$
L_\star(\omega) = \kappa\,F\,\frac{e^{-d^2/2\sigma^2}}{2\pi\sigma^2}\,T(\omega),\qquad
d \approx |g - g_\star|\,\frac{2}{N}\,c_{\max}^2,\qquad \sigma = 0.6\,\theta_{\text{px}},
$$

with $g$ the cell coordinate, $c_{\max}$ the major sphere coordinate (the
gnomonic grid's angle per unit), $\theta_{\text{px}} = 2\tan(\text{fov}_y/2)/H_{\text{px}}$
one pixel's angle and $T$ the atmosphere's transmittance along $\omega$.
The brightness $\kappa$ is `stars.intensity` times
$\operatorname{smoothstep}$ of the sun's depression from 6° to 18°.

**Sun colour** (`sun_color_at`). With the atmosphere's
transmittance $T(r,\mu)$ from height $r$ (from the planet's centre) along
zenith cosine $\mu$ (below), elevation $e$ of $\hat s$, the drawn disc
radius $\alpha$ (at least 0.25°) and the smoothstep $\operatorname S$:

$$
c_s = c_{\text{top}}\odot T\big(R_b + a_0,\ \sin\max(e, 0.002)\big)\cdot \operatorname S(-\alpha, \alpha, e),
$$

evaluated at the world's ground altitude $a_0$ (the GPU sky uses the
camera's; tens of metres change $T$ by under 0.1 %). The primary sky adds
the disc, $20\,c_s I_s$ where $\omega\cdot\hat s > \cos\max(\alpha_s, 0.6°)$.

## Albedo variation

`surface_albedo` (`material.wgsl`) for material albedo $a$ with its
own `variation` $m$, level-$\ell$ voxel $v$, the amount $c$
(`color_variation`) and `look.toml` `[variation]`
$V$ = `value` (0.08), $H$ = `hue` (0.10), $H_c$ = `cluster_hue` (0.04)
and $C$ = `cluster_voxels` (4):

$$
h = \text{hash3i}(v \ll \ell),\quad r_1, r_2 \in [-1,1]\ \text{from the low and high 16 bits},\qquad
r_c \in [-1,1]\ \text{from the low 16 bits of}\ \text{hash3i}\big(((v \ll \ell) \gg \log_2 C) \oplus \text{salt}\big),
$$

$$
a' = a\,(1 + V c\, m\, r_1),\qquad
a'' = a' \odot (1+\varsigma,\ 1,\ 1-\varsigma),\ \ \varsigma = H c\, m\, r_2 + H_c\, c\, r_c\ \text{(foliage and \texttt{hue\_shift} materials only)},
$$

clamped to $[0,1]$. Shifting $v$ left by $\ell$ maps a level-$\ell$ voxel
to the level 0 voxel at its min corner, so the colour is stable across
LOD transitions; the cluster term is shared by the $C^3$
level 0 voxels of a cluster and is not scaled by the material's $m$.

## Temporal accumulation

Entry `temporal` (`denoise.wgsl`).

**Reprojection.** The primary pass writes motion $m = uv - uv_{\text{prev}}$
(`primary.wgsl`), where $uv_{\text{prev}}$ projects the hit offset
$x - c_{\text{prev}}$ with last frame's camera-centred view-projection.
Both $c$ and $c_{\text{prev}}$ are relative to the current render origin
(`camera.rs`), so a render-origin shift $\Delta$ changes $x$,
$c$ and $c_{\text{prev}}$ by the same $-\Delta$ and cancels exactly. The
temporal pass evaluates the expected previous distance and its tolerance

$$
e = \lVert x - c_{\text{prev}}\rVert,\qquad \tau = 2\,v_\ell + 0.01\,e ,
$$

for static geometry. A point on a dynamic object was at
$x_{\text{prev}} = M_{\text{prev}} M^{-1} x$ last frame
(`prev_local_to_world` after `world_to_local`), so there the primary pass
writes $e = \lVert x_{\text{prev}} - c_{\text{prev}}\rVert$ into the
motion texture's $z$ (0 for world pixels) and the temporal pass uses it
instead: with the world rule, an object moving radially at speed $v_r$
would move its stored depth by $v_r\,\Delta t$ per frame and every tap
would fail once $v_r\,\Delta t > \tau$.

The pass samples the bilinear footprint at $q = uv_{\text{prev}}\cdot\text{res} - \tfrac12$:
taps $q_j = \lfloor q\rfloor + o_j$, $o_j\in\{0,1\}^2$, weights
$w_j = \prod_{c\in\{x,y\}} (o_{j,c}\,f_c + (1-o_{j,c})(1-f_c))$, $f = q-\lfloor q\rfloor$.
Tap $j$ is accepted iff $|t_{\text{prev},j} - e|\le\tau$ and
$n_{\text{prev},j}\cdot n \ge 0.9$. History values are the accepted
weighted sums divided by $W = \sum_{\text{accepted}} w_j$.

**3x3 fallback.** If $W \le 10^{-3}$, the same test runs on
the nine pixels $\lfloor uv_{\text{prev}}\cdot\text{res}\rfloor + (d_x, d_y)$,
$d\in\{-1,0,1\}^2$, each accepted one weighing 1. History exists iff
the weight is above $10^{-3}$; then the indirect length is
$N = \min(N_{\text{prev}} + 1, 255)$, else $N = 1$. The direct length
$N_D$ follows the same rule from its own stored value, except that history
found by the fallback restarts it ($N_D = 1$): a neighbour's direct light
carries its shadow edge.

**Blend.** With raw direct $\hat D$ and raw indirect $\hat I$:

$$
\alpha_D = \max(1/N_D,\ \alpha_{\min}),\qquad
\alpha_I = \min\!\big(\max(k/N,\ k\,\alpha_{\min}),\ 1\big)\cdot[\text{sample this frame}],
$$

$$
D_t = \operatorname{lerp}(D_{t-1}, \hat D, \alpha_D),\qquad
I_t = \operatorname{lerp}(I_{t-1}, \hat I, \alpha_I).
$$

with $\alpha_D = 1$ where the direct light is exact (a settled face's
bake alone and the per-face sun): an EMA of time constant $1/\alpha$
frames passes a wave of frequency $f$ at
$1/\sqrt{1 + (2\pi f/(\alpha\,\text{fps}))^2}$: a third of a 1.45 Hz
flicker at $\alpha = 0.05$ and 60 fps (the torches' value-noise
flicker below swings about 0.8 times a second, so more of it passes).

While $1/N > \alpha_{\min}$ this is the exact running mean of the last
$N$ samples. After that it is an exponential moving average. For
independent samples of variance $s^2$ the EMA's steady-state variance is

$$
\operatorname{Var}[D_\infty] = s^2\sum_{j\ge0}\alpha^2(1-\alpha)^{2j} = s^2\,\frac{\alpha}{2-\alpha},
$$

an effective sample count of $(2-\alpha)/\alpha = 39$ at $\alpha = 0.05$,
with a time constant of $1/\alpha = 20$ frames (lag after a lighting
change that does not reset history). Indirect light, sampled once per $k$
frames, gets $k\alpha$ per sample: the same time constant.

**Moments and variance.** With $\ell_I = Y(\hat I)$:

$$
\mu_1 \leftarrow \operatorname{lerp}(\mu_1, \ell_I, \alpha_I),\qquad
\mu_2 \leftarrow \operatorname{lerp}(\mu_2, \ell_I^2, \alpha_I),\qquad
s^2 = \max(\mu_2 - \mu_1^2, 0),
$$

the variance of one sample. With $n_s = N/k$ samples, if $n_s < 4$ the
temporal estimate is replaced by the spatial one of the mip chain below,
$s^2 = \overline{\ell^2}_2 - \bar\ell_2^{\,2}$ (level 2, 16 samples per
texel, depth-weighted), or where no level 2 texel matches the distance by
$s^2 \leftarrow 4\max(s^2, \mu_1^2)$ (a relative standard deviation of at
least 2 per sample).

**Variance of the accumulated light.** The filter compares
neighbours of the *accumulated* $I_t$, whose variance is not $s^2$: a
running mean of $n_s$ independent samples has $s^2/n_s$, and the EMA with
floor $a = k\,\alpha_{\min}$ has $s^2\,a/(2-a)$ (above). The pass stores

$$
\sigma^2 = s^2\,\max\!\Big(\frac{1}{\max(n_s,1)},\ \frac{a}{2-a}\Big),
$$

so the luminance stop $4\sigma$ is four standard deviations of the noise
actually left in $I_t$. Using $s^2$ (the noise of one
sample) would be about $\sqrt{39}$ times too loose once converged: the
filter would blur across real lighting edges, and in grass lift the dark
crevices between blades.

**Mip chain** (`history_mip.wgsl`). Level $k\in\{1,2,3\}$
covers $2^k\times2^k$ pixels; over its pixels $S_k$ that have a sample
this frame and are not sky,

$$
\bar c_k = \frac{1}{|S_k|}\sum_{q\in S_k}\hat I_q,\qquad
\bar t_k = \frac{1}{|S_k|}\sum_{q\in S_k} t_q,\qquad
\overline{\ell^2}_2 = \frac{1}{|S_2|}\sum_{q\in S_2} Y(\hat I_q)^2,
$$

(texel alpha 0 when $S_k$ is empty). A pixel at distance $t$ reads level
$k$ at $(p + \tfrac12)/2^k - \tfrac12$ with bilinear weights times the
depth tent $\max(0, 1 - |\bar t_k - t|/(0.02\,t))$.

**Fill.** For a pixel with no sample and no history, the depth-weighted
level 3 mean, or level 2, then 1, where no coarser texel matches; it then
counts as this frame's sample.

**Feedback.** The history the next frame reads is written by à-trous
iteration 0: its filtered output for foliage pixels with $N < 8$, else
$I_t$ unchanged (below).

## The à-trous filter

Entry `atrous` (`denoise.wgsl`), iteration $i\in\{0,1,2,3\}$ with
step $\Delta_i = 2^i$ pixels (`passes/atrous.rs`).

**Kernel.** Separable binomial $h(-1,0,1) = (\tfrac14, \tfrac12, \tfrac14)$
(`kernel_weight`, `denoise.wgsl`; the 5x5 B3 spline
$(\tfrac1{16},\tfrac14,\tfrac38,\tfrac14,\tfrac1{16})$ is kept behind
`KERNEL_RADIUS = 2`). Tap offsets are $\Delta_i\,(d_x, d_y)$, so four
iterations reach $\sum_i 2^i = 15$ pixels: a 31x31 footprint.

**Edge stopping.** For centre $p$ (distance $t_p$, normal $n_p$, point
$P_p = t_p\,\omega_p$) and tap $q$:

$$
w(p,q) = h(d_x)\,h(d_y)\;
\exp\!\Big(-\frac{|n_p\cdot(P_q - P_p)|}{\tau_{\text{plane}}}\Big)\;
\exp\!\Big(-\frac{|Y_q - Y_p|}{4\sqrt{g(\sigma^2_p)} + 10^{-4}}\Big),
$$

and $w = 0$ when $q$ is sky or its packed normal differs from $p$'s
(exact equality: voxel normals are axis-aligned, so equal normals have
equal bits). The plane tolerance grows with the step:

$$
\tau_{\text{plane}} = \frac{1.5}{16}\ \text{m} + 1\cdot t_p\,\lVert\delta_x\rVert\,\Delta_i ,
$$

where $\delta_x$ is the change of the primary ray direction per pixel, so
$t_p\lVert\delta_x\rVert$ is the pixel footprint in metres. A tap's ray is
rebuilt as $\operatorname{normalize}(\omega_p + o_x\delta_x + o_y\delta_y)$:
primary rays are affine in the pixel before normalisation.

**Variance.** In iteration 0, $g(\sigma^2_p)$ is a 3x3 Gaussian of the
variance with weights $h\otimes h$, renormalised at the image border
(`filtered_variance`, `denoise.wgsl`); later iterations read the
variance the previous one propagated. Colour and variance update as

$$
\hat c_{i+1}(p) = \frac{\sum_q w(p,q)\,\hat c_i(q)}{\sum_q w(p,q)},\qquad
\sigma^2_{i+1}(p) = \frac{\sum_q w(p,q)^2\,\sigma^2_i(q)}{\big(\sum_q w(p,q)\big)^2},
$$

the variance of a weighted mean of independent values. The centre tap has
weight $h(0)^2 = \tfrac14 > 0$, so the denominator never vanishes.

**Foliage rule** (`RenderSettings::foliage_filter`, off by
default). For a foliage centre the geometric factor is instead

$$
w_{\text{geo}}(p,q) = h(d_x)\,h(d_y)\,[q\ \text{foliage}]\,[n_p\cdot n_q > 0]\,\big[|t_q - t_p| \le 0.05\,t_p\big],
$$

with the same luminance factor. Measured against a ground truth it lifts
the mean of a meadow's indirect light by about 3 levels and raises the
error in motion and at rest, so it is an option, off by default.

**Feedback.** Iteration 0 writes $\hat c_1(p)$ as the next frame's
indirect history for foliage pixels with $N < 8$ (SVGF §4.3), and $I_t(p)$
otherwise.

**Direct light.** In iteration 0 only, for pixels with $N_D < 4$:
$D(p) = \sum_q w_{\text{plane}}\,D(q) / \sum_q w_{\text{plane}}$, with
$w_{\text{plane}}$ the kernel and plane factors (no luminance factor; the
plane rule even for foliage, so blade micro shadows stay sharp).

Cost: 9 taps per pixel per iteration.

## One indirect light a face

`face_light.wgsl`. For an object pixel `p` with denoised
indirect light `L(p)` on voxel face `f` (object `o`, voxel `v` in the
object's own voxels, face index `k` in `cache_face` order):

```
key(f)  = max(hash3i(v) ^ pcg(8 o + k + 0x9E3779), 1)
L'(p)   = sum_{q in f} L(q) / |f|
```

over the pixels `q` of `f` on screen this frame. The table has
`FACE_SLOTS` = 2^17 slots of 8 words (key, count, then r, g, b as 64-bit
sums), cleared every frame; a face claims the first free slot from
`pcg(key)` by compare-exchange, looking at most 32 slots on, and its
pixels keep their own light if none is free. The sums are fixed point:
`floor(L * 2^16)` per channel, `L` clamped to 65000 so one add fits 32
bits, with the carry counted into the high word when the low word wraps.
Integer addition commutes, so the mean is the same whatever order the
pixels add in. Two faces whose 32-bit keys collide share
a mean; among n visible object faces that happens with probability about
n^2 / 2^33 (5,000 faces: 0.3 %).

Only the 8x8 tiles (one workgroup each) that some object's screen box
touches do any work: `FaceLightPass::prepare` projects each traced
object's padded world bounds through the camera, pads the rectangle a
pixel for the TAA jitter, and sets the tiles' bits row by row (a box
reaching behind the near plane marks every tile).

## Exposure

`exposure.wgsl`. The meter takes pixels $p = 4q + (2,2)$ and
their luminance $Y_p$ of the lit HDR colour, bins
$b(Y) = \operatorname{clamp}\big(\lfloor 128\,(\log_2 Y + 14)/22\rfloor, 0, 127\big)$
(log2 luminance from $-14$ to $+8$; darker and brighter values land in
the end bins) with weight $w_p = 4$ for surfaces and 1 for sky, a sky
pixel's $Y_p$ divided by the sky-view gain $\max(G, 1)$ (the sky metered
as light). With
$W = \sum w$ and $c_i$ the bin counts in order, bin $i$ contributes the
part of $[\,\text{below}_i, \text{below}_i + c_i]$ inside
$[0.1\,W,\ 0.9\,W]$ at its centre $\ell_i$:

$$
\bar\ell = \frac{\sum_i \big|[\text{below}_i, \text{below}_i + c_i]\cap[0.1W, 0.9W]\big|\ \ell_i}{0.8\,W},
$$

a trimmed geometric mean $2^{\bar\ell}$. With the reference scene's mean
$\ell_{\text{ref}} = \log_2 0.065$ (`look.toml` `[exposure]
reference_luminance`), its exposure, the key, $E_{\text{ref}} = 0.85$
(`key`), and strength $s$:

$$
E^\ast = \operatorname{clamp}\!\Big(2^{\log_2 E_{\text{ref}} - s\,(\bar\ell - \ell_{\text{ref}})},\ E_{\min},\ E_{\max}\Big).
$$

$s = 1$ brings every scene's mean to the reference brightness; $s = 0$ is
a fixed exposure. The meter is floored first,
$\bar\ell \leftarrow \max(\bar\ell,\ \ell_{\text{ref}} + f)$ with the floor
$f$ (`floor_ev`, default $-6$): below it the exposure stays at
$E_{\text{ref}}\,2^{-s f}$ ($\times 8$ at the defaults) and darker scenes are
shown darker. The exposure adapts in stops,

$$
\log_2 E_t = \log_2 E_{t-1} + \big(\log_2 E^\ast - \log_2 E_{t-1}\big)\big(1 - e^{-r\,\Delta t}\big),
$$

which is the exact solution of $\dot{\varepsilon} = r(\varepsilon^\ast - \varepsilon)$
over $\Delta t$ for a constant target, so the result does not depend on
the frame rate. A history reset sets $E_t = E^\ast$. The composite
multiplies the HDR colour by $E_t\cdot 2^{\text{EV}}$ (compensation),
or by the manual exposure times $2^{\text{EV}}$. The bounds are
$[E_{\min}, E_{\max}] = [0.03, 8]$.

## Tone mapping

**AgX** (`agx_graded`, `tonemap.wgsl`), using the polynomial fit by
Benjamin Wrensch (iolite, 2023) of Troy Sobotka's transform. With
the inset matrix $M_i$ and outset matrix $M_o$ (constants in the shader,
column-major as in the source), $E_{\min} = -12.47393$,
$E_{\max} = 4.026069$:

$$
\mathbf e = \frac{\operatorname{clamp}\big(\log_2(M_i\,\mathbf x),\ E_{\min},\ E_{\max}\big) - E_{\min}}{E_{\max} - E_{\min}},
$$

$$
s(e) = 15.5e^6 - 40.14e^5 + 31.96e^4 - 6.868e^3 + 0.4298e^2 + 0.1191e - 0.00232,
$$

$$
\mathbf y = \big(M_o\, s(\mathbf e)\big)^{2.2}.
$$

Middle grey 0.18 maps to $e = 0.606$, $s = 0.494$, display 0.212 (sRGB
0.50).

**The grade** (`tonemap_graded`): contrast $\gamma$,
saturation $\varsigma$ and warmth $w$ (`look.toml` `[tone]`: 1.0, 1.35,
0 by default; `ExposureUniform.grade_*`).
Before the inset, a white balance
$\mathbf x \leftarrow \mathbf x \odot (1 + w,\ 1,\ 1 - w)$; between $s$
and $M_o$, with $\mathbf p = \max(s, 0)^{\gamma}$,

$$
s \leftarrow Y(\mathbf p) + \varsigma\,\big(\mathbf p - Y(\mathbf p)\big).
$$

Blender's **Punchy** look is this grade with $\gamma = 1.35$,
$\varsigma = 1.4$, $w = 0$; plain AgX is $(1, 1, 0)$.

**sRGB encoding** (`linear_to_srgb`, `composite.wgsl`):

$$
\operatorname{OETF}(c) = \begin{cases}12.92\,c & c\le 0.0031308\\ 1.055\,c^{1/2.4} - 0.055 & \text{otherwise}\end{cases}
$$

applied only for UNORM integer targets (8- and 10-bit,
`present::composite_encodes_srgb`; `*Srgb` targets encode in hardware and
float targets are linear), then, for those targets only, a dither of $(\eta - \tfrac12)/255$ with
$\eta\in[0,1]$ from the PCG hash of the output pixel:
$\pm0.5$ of an 8-bit step, which breaks up banding in the sky gradient.

## Light pages

**Static bake.** An entry keeps running means over its $n$
samples of four things:
- the emitters' direct light $E_d$ (per unit albedo, flicker left out);
- its one-bounce light $E_b$;
- the openness $o$, the share of cosine-weighted rays that escape the
  world;
- the sky transfer $T$, the per-unit-albedo light that rays which hit a
  surface bring back from that surface's own openness and transfer under
  a sky of radiance 1 everywhere.

A sample at face point $x$ with cosine-sampled bounce direction
$\omega$ adds $1$ to the openness when the ray escapes, and
$\rho_h\,(o_h + T_h)$ to the transfer when it hits a face $h$ with an
entry of at least 2 samples, or $\rho_h\,o_x$ when it hits one without.
An escaped ray adds nothing to $T$, which keeps the sky from being
counted twice.

The means are plain up to the warm-up $W = 8$ samples (`LPAGE_WARMUP`,
one frame's batch); from then on those $W$ count as one: sample $n + 1$
folds in with weight $1/(n + 2 - W)$ for $n \ge W$, so after $N$ samples
the warm-up weighs $1/(N - W + 1)$ instead of $W/N$ (64 samples: 1.8 %
instead of 12.5 %). The warm-up's rays hit faces just made too (a face
walked into), whose transfer is the guess $\rho_h o_x$; kept at $W/N$ the
guess held newly exposed faces too bright. The cost is
noise: at $N = 16$ the mean's variance is $\sigma^2 (1/W + N - W) / (N -
W + 1)^2 \approx 0.10\,\sigma^2$ against $\sigma^2/16 = 0.06\,\sigma^2$,
close by $N = 64$ (0.0173 against 0.0156).

The face's sky light at a frame with sky cube $S(n)$ (irradiance/$\pi$
per axis, squared-normal weighted) is

$$
L_{sky}(x) = o\,S(n) + T\,S(+Y),
$$

so the time of day and the clouds are never baked.

Faces are those of the world at rest. The sway shows a voxel of
source class $c$ (blade, tree, either leaf phase) from rest place $r$
in brick column $k$ at $r + u_k^c(y)$, $u_k^c$ the column's
displacement at height $y$ plus or minus its leaf flutter. The exposure
pass takes the voxel at rest place $r$ to be the mirror's at
$r + u_k^c$ for the first $c$ whose class it holds there (a still voxel
is the mirror's at $r$); a lookup of a voxel shown at $v$ tries
$r = v - u_j^c$ over the columns $j$ (own first) for which $r$ lies in
column $j$; samples trace from $r + u_k^c$. A rest voxel another source
covered is lost to both maps; its faces are traced live. Each face of the cube
is the mean of `sky_without_sun` over 64 cosine samples about its axis,
recomputed every frame.

The dominant emitter is a reservoir of one. A sample whose strongest
candidate contributes $c_e$, against a running total $C$, replaces it
with probability $c_e/(C + c_e)$. The draw uses a dither fixed by the
entry and its sample count, so it is deterministic.

The live sun of a face is
$V(x_c, \ell)\,|n\cdot\ell|\,E_{sun}\,\tau_{cloud}$, with one ray from
the face centre $x_c$ toward the sun's centre $\ell$. This is the hard
shadow of a point light, constant over the face: the voxel-snapped look.
With `full_res_direct` it is evaluated at the internal resolution and
added after the upsample; the temporal filter never sees it. That needs
no filter, because the value does not depend on random numbers.

**Exposure index.** A voxel $v$ of a brick is *opaque* when it is
occupied by a material that is not translucent. Face $f$ (outward normal
$n_f$) of $v$ is *exposed* when $v$ is opaque and $v + n_f$ is not, or
when $v$ is translucent and $v + n_f$ is empty (two translucent voxels
share no lit face); across
the brick's boundary $v + n_f$ is looked up in the neighbouring brick at
the same level. With $M_f$ the 512-bit mask of $v$ whose face $f$ is
exposed, split into words $M_{f,w}$ of 32 voxels (linear index
$x + 8y + 64z$, word $w = i \gg 5$, bit $b = i \,\&\, 31$), the entry index
of face $(v, f)$ is

$$
e(v,f) = P_{f,w} + \operatorname{popcount}\big(M_{f,w}\ \&\ (2^b - 1)\big),\qquad
P_{f,w} = \sum_{(f',w') < (f,w)} \operatorname{popcount}(M_{f',w'}),
$$

in face-major order. The page stores $M$ (96 words) and $P$ (96 values
under $2^{11}$, two per word), so a lookup reads one mask word and one
prefix. The inverse (a sample needs the voxel and face of entry
$e$) finds the word by a binary search for the last of the 96 prefixes
with $P_{f,w} \le e$ (empty words share their successor's prefix, so the
last one holds $e$) and the bit by selecting the $(e - P_{f,w})$-th set
bit of $M_{f,w}$. `passes/light_pages/index.rs` checks both directions
as a bijection on random bricks.

The most exposed faces a brick can have is 1536: every exposed face pairs
a solid voxel with a non-solid neighbour, the $8^3$ grid has
$3 \cdot 8 \cdot 8 \cdot 7 = 1344$ inner neighbour pairs, all of which a
3D checkerboard cuts, plus its 192 solid voxels on the six boundary
planes. At 64 entries a block that is 24 blocks.

**Entry encoding** (16 bytes). Words 0 and 1 are
the emitters' bounced light $E_b$ and own light $E_d$ as RGB9E5 (a
shared 5-bit exponent with bias 15 and three 9-bit mantissas; largest
value 65408, relative precision $2^{-9}$ of the brightest channel), word
2 the dominant emitter's cell offset and flags with the exact sample
count $n$ (8 bits), word 3 the sky transfer $T$ (7 bits a channel) and
the openness $o$ (7 bits), both coded by their square root, and the SWAY
bit; the AO's 8 bits fill the spare top bits of words 1 to 3. With the
shared exponent $e = \lfloor \log_2 \max_c x_c \rfloor + 1$ (from the
float's exponent bits, so CPU and GPU agree exactly) each mantissa is
$m_c = \min(511, \lfloor x_c\, 2^{9 - e} + \xi_c \rfloor)$. A running
mean moves by $(x_n - \bar x)/(n+1)$, so a quantised store would freeze
any value whose step is under half a quantum: every store rounds with a
deterministic dither $\xi \in [0, 1)$ (a hash of the entry and its
sample count), $q = \lfloor x / \Delta + \xi \rfloor$, whose expectation
is $x / \Delta$. The stored value is unbiased and its rounding noise
($\Delta^2/12$ a store) is below the sample noise.

**Freezing.** An entry stops taking samples at its freeze
count $N$ = `light_samples` (255). A frozen value never changes, so its
temporal variance is zero; what is left is a static per-face error of at
most $\sigma^2/N$ (one bounce sample's variance over 255 for random
samples, $\sigma/16$), much less because sample $k$'s face point and
bounce directions are a stratified sequence (point $k$ of the 4D
Kronecker sequence $\{u_0 + k\,\alpha\}$, $\alpha_i = g^{-i}$, $g$ the
real root of $x^5 = x + 1$, $u_0$ a per-entry shift). A reopened entry
restarts at 8 samples: the old value $\bar x$ weighs as 8 samples, so
after $m$ new samples of mean $\mu$ the value is
$(8\bar x + m\mu)/(8 + m)$ and at the freeze ($8 + m \approx 256$) the
old value's share is about 3 %.

**Several samples a frame.** With $Q$ the sample budget
(`light_refresh`) and $n_q$ entries asking, each takes
$k = \min(k_{\max}, \lfloor Q/n_q \rfloor)$ samples a frame
($k_{\max}$ = `light_batch`, 8; entries not ready yet first:
$k_2 = \min(k_{\max}, \lfloor Q/n_2 \rfloor)$, then the settling
entries $k_s = \min(k_{\max}, \lfloor (Q - n_2 k_2)/n_s \rfloor)$, then
the others share $Q - n_2 k_2 - n_s k_s$), the points $c, c+1, \dots, c+k-1$ of
its sequence ($c$ its count), folded in order, so after $f$ frames it
holds the same $kf$ samples one a frame would give after $kf$ frames. An
entry needing $N$ more samples converges in $\lceil N/k \rceil$ frames
(32 for a fresh light at $k = 8$). What differs is when each sample's
bounce reads its neighbours: the frozen value
$\bar E_b = \frac1N\sum_j L(h_j, t_j)$ depends on the times $t_j$, so the
bytes move within that term's noise. The dither of the $n$-th fold is a
hash of (entry, $n$), not of the frame. A frame's sample rays are at
most $3Q$ (two bounces and one emitter ray each), whatever $k$ is.

**Stepped light.** With exposure $e$ and the light's
luminance $Y$, $v = eY/(1+eY)$, $v_q = (\lfloor N v \rfloor + 1/2)/N$,
and the light is scaled by $v_q/(1-v_q)\,/\,(eY)$: N bands of equal
width in the compressed value, the colour kept.

**Memory.** With $T$ level table entries, $N_d$ chunk directories, $N_p$
pages and $N_b$ blocks (pool capacities),

$$
\text{bytes} \approx 20\,T + 2128\,N_d + 704\,N_p + 1052\,N_b,
$$

the table entries' directory words and owners, the chunk directories
(512 brick words, request bits and owner), headers (176 words), and the
entry blocks with their seven words (three 64-bit request masks: class
1, class 2 the entries not ready yet, and the settling
entries; and the owner; class 3 is chosen by the compaction itself). A flat
directory per table entry would be $2048\,T$.

**Sample order.** Each block $j$ counts its requests per class
$r_{1,j}, r_{2,j}, r_{3,j}$ (class 1: entries a camera ray marked with samples
left to take; class 2: those of them with fewer than 15; settling, $r_{s,j}$:
those with 15 to 63; class 3: the live entries of the 512 blocks from
$512\,t \bmod H_b$, with $H_b$ the blocks up to the highest in use). The
queue takes class 2, then settling, then class 1, in order of groups of 256 blocks starting at group
$o_t = (t \cdot 40503) \bmod \lceil H_b/256 \rceil$ (a rotation with the
frame $t$), then class 3, up to the budget $Q$. Within a class the order
is a fixed function of $t$, so the queue is the same every run and a
block's wait under overload is at most $\lceil N_b r / Q\rceil$ frames.

## Cost model

With $S$ the cost of a full-screen sun ray and $B$ that of a full-screen
bounce ray plus its hit's shadow ray, the live lighting pass costs about
$S + B/k$ at GI interleave $k$ ($k = 1$ the default). $B$ is the larger
term, which is why interleaving, half-resolution lighting and the baked
light pages (which take the sky and emitters off the bounce ray) reduce the
cost most. `--bench` prints the measured per-pass times.

## Constants

| Constant | Value | Where | Meaning |
|---|---|---|---|
| `SPAWN_OFFSET_VOXELS` | 0.02 | `secondary.wgsl` | secondary ray start offset, voxels of the hit level |
| `SECONDARY_AMBIENT` | 0.55 | `lighting.wgsl` | openness assumed at camera bounce hits without a converged page entry, and by page samples while the sampling entry is young; scaled by the camera's sky openness (`unknown_openness`) |
| `MAX_BOUNCE_LUMINANCE` | 24 | `lighting.wgsl` | bounce sample clamp |
| `PAGE_MAX_EMIT_BOUNCE` | 1 | `lighting_cache.wgsl` | clamp of the emitters' light in a light page bounce sample (frozen once baked) |
| `CACHE_MIN_SAMPLES`, `CACHE_CONVERGED` | 2, 8 | `cache.wgsl` | light page entries read by bounce samples from 2 samples; queued every frame seen below 8 |
| `CACHE_BOUNCE_DISTANCE` | 32 m | `lighting.wgsl` | bounce ray of a light page sample |
| `SUN_SEGMENT_VOXELS` | 160 | `secondary.wgsl` | $S$ for sun rays (covers ~8 sealed canopies) |
| `BOUNCE_SEGMENT_VOXELS` | 160 | `secondary.wgsl` | $S$ for bounce rays and the page bake |
| `BOUNCE_SHADOW_SEGMENT_VOXELS`, `BOUNCE_SHADOW_DISTANCE` | 160, 32 m | `lighting.wgsl` | shadow ray at bounce hits |
| `NOISE_SIZE` | 64 | `lighting.wgsl`, `blue_noise.rs` | blue-noise map edge |
| `SIGMA`, `INITIAL_DENSITY` | 1.5, 0.1 | `blue_noise.rs` | void-and-cluster |
| `MAX_HISTORY` | 255 | `denoise.wgsl` | history cap (exact in f16) |
| `DEPTH_TOLERANCE_VOXELS`, `_RELATIVE` | 2, 0.01 | `denoise.wgsl` | reprojection depth test |
| `NORMAL_THRESHOLD` | 0.9 | `denoise.wgsl` | reprojection normal test |
| `SHORT_HISTORY` | 4 | `denoise.wgsl` | spatial variance, direct filtering |
| `MIP_DEPTH_RELATIVE` | 0.02 | `denoise.wgsl` | mip chain depth tent |
| `FOLIAGE_DEPTH_RELATIVE` | 0.05 | `denoise.wgsl` | foliage rule depth test |
| `FEEDBACK_HISTORY` | 8 | `denoise.wgsl` | foliage history feedback |
| `KERNEL_RADIUS` | 1 | `denoise.wgsl` | 3x3 kernel |
| `SIGMA_LUMINANCE` | 4 | `denoise.wgsl` | luminance edge stop |
| `PLANE_TOLERANCE_VOXELS`, `_FOOTPRINTS` | 1.5, 1 | `denoise.wgsl` | plane edge stop |
| `MAX_ATROUS_ITERATIONS` | 4 | `settings.rs` | steps 1, 2, 4, 8 |
| `[variation]` `value`, `hue`, `cluster_hue`, `cluster_voxels` | 0.08, 0.10, 0.04, 4 | `look.toml`, `LookUniform.variation_*` | albedo variation |
| `[sun] latitude_deg` | 35° | `sky.toml` | sun path |
| `Atmosphere::earth()` | see Hillaire sky | `sun.rs` | the default atmosphere |
| `AERIAL_MAX_KM`, slices | 64 km, 32 | `passes/sky.rs` | aerial perspective depth |
| `MIN_DISC_RADIUS_DEG` | 0.6° | `settings/uniform.rs` | drawn sun disc |
| `AGX_MIN_EV`, `AGX_MAX_EV` | -12.47393, 4.026069 | `tonemap.wgsl` | AgX log2 range |
| `HISTOGRAM_BINS`, range | 128, log2 -14 to 8 | `tonemap.wgsl`, `passes/exposure.rs` | exposure histogram |
| `METER_STEP`, surface weight | 4, 4 | `exposure.wgsl` | metered pixels |
| `METER_LOW_FRACTION`, `_HIGH_` | 0.1, 0.1 | `passes/exposure.rs` | histogram trim |
| `[exposure]` `reference_luminance`, `key`, `range` | 0.065, 0.85, [0.03, 8] | `look.toml`, `ExposureUniform` | reference scene luminance, key and exposure clamp bounds |
| `[tone]` `contrast`, `saturation`, `warmth`, `shadow_tint` | 1, 1.35, 0, 1 | `look.toml` | graded AgX parameters and shadow tint |
| `AO_SEGMENT_VOXELS`, `AO_SAME_DEPTH` | 16, 0.05 | `lighting_ao.wgsl`, `ao.wgsl` | AO rays stay at the surface's level; AO plane and history depth test |
| `[ao]` `radius_voxels`, `rays`, `strength`, `history_frames` | 4, 1, 1, 16 | `look.toml` | short-range AO |
| `BLOOM_LEVELS` | 6 | `gbuffer.rs` | bloom chain from a quarter of the internal resolution |
| `[bloom]` `threshold`, `knee`, `intensity`, `spread` | 1, 0.5, 0.1, 1.5 | `look.toml` | bloom |
| `HORIZON_LIFT`, `HORIZON_FALLOFF`, `HORIZON_WARM_FALLOFF` | 0.01, 16, 8 | `sky.wgsl` | horizon colour direction, ground fade, warm band |
| `[haze]` `sun_tint`, `horizon_blend`, `sky_view`, `ground_albedo` | 0, 0.85, 1, (0.12, 0.16, 0.08) | `look.toml` | haze tint, horizon blend, sky-view gain, the planet's ground |
| `SPARK_LIFE_S` | 1.6 s | `flames.rs` | spark life |
| `SPARK_RISE`, `SPARK_TURNS` | 3, 2 | `flame_column.wgsl` | spark rise per flame voxel, tumble turns over its life |
| smoke `DIMS`, `BRICK`, `FAR_SCALE` | 128 x 64 x 128, 8, 4 | `smoke.rs`, `smoke_frame.wgsl` | cells per window edge, cells per brick edge, level 1's cell per level 0's (fire's smoke, [Smoke](#smoke)) |
| smoke `STEP_HZ`, `MAX_STEP_S`, `MAX_ENTRIES` | 30, 0.1 s, 16,384 | `smoke.rs` | steps a second, longest step, emission entries a step |
| `SMOKE_FLOOR`, `SMOKE_MAX`, `SMOKE_SWIRL` | 0.001, 64, 0.35 | `smoke_step.wgsl` | density cleared under; densest cell; swirl speed per m/s of rise |
| `SV_PHASE_G`, `SV_OPAQUE` | 0.2, 0.01 | `smoke_view.wgsl` | smoke's Henyey-Greenstein g; transmittance the walk stops at |
| `[smoke]` `cell_m`, `density`, `emit`, `rise_m_s`, `lifetime_s`, `spread`, `wind`, `cutoff`, `albedo` | 0.5, 1.2, 2, 1.5, 8, 0.3, 1, 0.03, 0.3 | `look.toml` | fire's smoke volume |
| `FLAME_SMALL_PIXELS`, `BIG_CAP` | 64, 65,535 | `flame_column.wgsl`, `passes/spray/flames.rs` (`FLAME_BIG_CAP`) | largest flame unit one thread draws; units listed for a workgroup each |
| `SPARK_HALF`, `[fire] spark_share` | 0.5, 0.1 | `flame_column.wgsl`, `look.toml` | half a spark's edge in its level's cells (one voxel at level 0); the share of burning voxels whose spark flies in a life, drawn again each life |
| `FLAME_LEVELS` | 5 | `flames.rs`, `flame_column.wgsl` | flame light levels: cells of 1 to 16 voxels merged |
| `[fire] pixels_per_unit`, budget range | 4, 65,536 to 2^20 | `look.toml`, `passes/spray/flames.rs` | internal pixels per flame unit the frame expects to draw (518,400 at 1080p; the slots hold a quarter more) |
| `FLAME_BIASES`, `FLAME_LOD_PIXELS` | 8, 1 | `flame_column.wgsl` | budget steps (0: all level 0; step b: cubes of at least 2^((b-1)/2) pixels) |
| `FLAME_TILE`, `FLAME_HIDE_TILES`, `HIDE_UNITS` | 16, 64, 65,536 | `flame_column.wgsl`, `passes/spray/flames.rs` (`TILE`) | depth tile edge (pixels); most tiles a light is tested over; flame units from which lights are culled behind the depth |
| `FLAME_SLOT_BASE`, `FLAME_SLOTS` | 4,096, 256 | `passes/spray.rs`, `flame_column.wgsl` | the flame ramp's colour slots (codes 0-254 and the sparks') |
| `INDEX_BITS`, `SHARE_BITS` | 16, 8 | `passes/spray.rs`, `common.wgsl` `SPRAY_INDEX_BITS`, `SPRAY_SHARE_BITS` | the spray index word: colour slot + 1, then the sun and sky shares in 255ths |
| `ROW_GROUPS` | 32,768 | `passes/spray.rs` | workgroups per dispatch row (points, flame lights) |
| `BOX_MAX_PIXELS` | 128 | `spray.wgsl` | largest particle box on screen, pixels |
| defaults | see [lighting.md](lighting.md#configuration-and-extension-points) | `settings.rs` | |

## Tests

| Test | Checks | Where |
|---|---|---|
| `ranks_are_a_permutation_with_blue_spectrum` | every rank once; neighbour difference above white noise's 1/3; the lowest 1/16 of ranks hits over 3/4 of 4x4 tiles | `blue_noise.rs` |
| `sun_path` | noon elevation, sunrise at +X, sunset at -X, night below | `sun.rs` |
| `sun_warms_and_fades_towards_the_horizon` | configured colour at 60°, red > green > blue near the horizon, zero below | `sun.rs` |
| `names_roundtrip_and_sun_angles`, `frame_uniform_flags` | debug view names, sun angles, flag bits, clamps | `settings.rs` |
| `look_round_trips_and_refuses_bad_values` | `look.toml` round trip, out-of-range and unknown values refused; tone curve names | `lithium-core` `look.rs` |
| `the_chain_weight_sums_the_levels` | the bloom normalisation $W(s)$ | `passes/bloom.rs` |
| `flames_rise_above_open_burning_voxels_only`, `the_lights_are_listed_only_when_they_change` | flames only above `fire` lights with an open top, dying ones half as tall, none at height 0; the lights listed again only on a new light list, height or tables | `flames.rs` |
| `each_level_merges_its_cells_once` | every cell of every flame level listed once over its highest light with its tallest column, in the radix and the wide-fire sort | `flames.rs` |
| `the_ramp_runs_core_to_tip_and_sparks_glow_mid`, `the_shaders_constants_match` | the flame ramp's colour slots; the WGSL twins | `passes/spray/flames.rs` |
| `pcg_matches_the_shader_constants`, `dirty_set_dedups_and_stops_at_half_load`, `fill_adds_neighbours_while_there_is_room` | the cache's changed-brick set and work buffer layout | `passes/cache/changed.rs`, `passes/cache.rs` |
| `marks_test_and_list_their_chunks`, `the_own_list_removes_what_every_recent_list_removes` | the changed bricks' bitmap and its chunks; the light store's removal by chunk range equals a brick's 27 lookups | `passes/cache/bricks.rs`, `passes/cache/park.rs` |
| `changed_bricks_are_recorded_only_when_asked`, `content_changes_are_listed_by_brick_coordinate` | the coordinate-keyed changed-brick list | `lithium-core` `dirty.rs`, `world/tests.rs` |
| GPU-vs-CPU trace test (ignored, needs a GPU) | the tracer secondary rays rely on | `cargo test --release -p lithium-render -- --ignored` |
| naga validation of every embedded shader | the lighting shaders compile | see [traversal-math.md](traversal-math.md) |

There are no unit tests of the denoiser maths; it is checked by screenshot
checksums, the `history` and `variance` debug views, and `--bench`.

## Translucent optics: Fresnel, Snell, Beer-Lambert

Implemented in `translucent.wgsl` for the translucent material class. The
water simulation side is in [water-math.md](water-math.md).

**Fresnel** (Schlick 1994):

$$
R(\theta) = R_0 + (1-R_0)(1-\cos\theta)^5,\qquad
R_0 = \Big(\frac{n_1-n_2}{n_1+n_2}\Big)^2 \approx 0.02\ \ (\text{air to water}, n = 1.33).
$$

**Snell:** $n_1\sin\theta_1 = n_2\sin\theta_2$; total internal reflection
when $\sin\theta_2 > 1$ (looking up from under water).

**Beer-Lambert** over in-water distance $d$, per channel absorption
$\sigma_a$ (red ≫ green > blue for clear water; the coefficients are material data), single scattering in a constant medium:

$$
T(d) = e^{-\sigma_a d},\qquad
L_{\text{seen}} = T(d)\,L_{\text{floor}} + \big(1 - T(d)\big)\,L_{\text{inscatter}} .
$$

**Composite:** $L = R\,L_{\text{refl}} + (1-R)\,L_{\text{refr}}$.

**As built, per material $m$** (`tint` $\tau_m$, `absorption` $\sigma_{a,m}$,
`scattering` $\sigma_{s,m}$, `body` $\mathbf c_m$, `ior` $n_m$,
`reflectance` $R_{0,m}$): a ray crossing translucent voxels
accumulates the optical depth
$\boldsymbol\Lambda = \sum_c \boldsymbol\sigma_{m(c)}\,\ell_c$ with
$\boldsymbol\sigma_m = \boldsymbol\sigma_{a,m} + \boldsymbol\sigma_{s,m} + 16\ln(1/\boldsymbol\tau_m)$
per metre ([traversal-math.md §5a](traversal-math.md#5a-crossing-translucent-voxels)),
and the light it carries is multiplied by
$\mathbf T = e^{-\boldsymbol\Lambda}$. A translucent pixel with view direction
$\hat v$, shading normal $\hat n$ and $\cos\theta = -\hat v\cdot\hat n$:

$$
L = F\,L_{\text{refl}} + (1 - F)\big(\mathbf T\,L_{\text{trans}} + (1 - \mathbf T_s)\,\mathbf c_m\,E_{\text{amb}}\big),
\qquad \mathbf T_s = e^{-\boldsymbol\sigma_{s,m} d},
\qquad F = R_{0,m} + (1 - R_{0,m})(1-\cos\theta)^5 ,
$$

$L_{\text{refl}}$ from one ray along $\operatorname{reflect}(\hat v, \hat n)$,
$L_{\text{trans}}$ from one ray along $\operatorname{refract}(\hat v, \hat n, 1/n_m)$
for liquids ($F = 1$ on total internal reflection) or along $\hat v$ for
solids (a slab with parallel faces leaves the direction unchanged),
$d$ the transmitted ray's path inside translucent voxels, $\mathbf c_m$
the material's body colour (water's milky blue-teal; clear glass has
$\boldsymbol\sigma_s = 0$ and adds nothing), and
$E_{\text{amb}} = E_{\text{sky}}(\hat y) + E_{\text{sun}} \max(\hat s_y, 0)$.
Light arriving at an opaque point through translucent voxels (shadow and
bounce rays) is $\mathbf T$ times what it would be unoccluded; the
Fresnel loss where the sun enters water ($1 - F(\theta_{\text{sun}})$,
2-6 % for a high sun) is not applied. On a flowing liquid, foam level
$\phi$ (water-math §15a) blends $L' = (1-\phi)L + \phi\,\mathbf c_{\text{foam}} E_{\text{amb}}$.

GGX visible-normal sampling (Heitz 2018) is described in
[GGX specular](#ggx-specular) below.

## ReSTIR weights

**RIS.** Draw $M$ candidates $x_i\sim p$, weight $w(x)=\hat p(x)/p(x)$ for
a target $\hat p$, pick $z$ with probability $w(x_z)/\sum_i w(x_i)$:

$$
\langle L\rangle_{\text{ris}} = \frac{f(y)}{\hat p(y)}\cdot\frac1M\sum_{j=1}^M w(x_j).
$$

**Reservoir** $(y, w_{\text{sum}}, M, W)$: per candidate $w_{\text{sum}}\mathrel{+}=w_i$,
keep $x_i$ with probability $w_i/w_{\text{sum}}$, and

$$
W = \frac{1}{\hat p(y)}\,\frac{w_{\text{sum}}}{M}.
$$

Merging reservoirs is the same update with $w = \hat p(y_r)\,W_r\,M_r$;
unbiased merging replaces $1/M$ by $1/Z$, $Z$ counting only reservoirs
whose $\hat p$ is non-zero at the chosen sample.

**ReSTIR DI for emitters** (`emissive.wgsl`): the same
reservoir in area measure. A light $i$ (an emissive voxel with $n_i$ open
faces) has power $P_i = \operatorname{lum}(L_{e,i})\,n_i$; a candidate
draws $i$ with probability $P_i/P$ ($P=\sum_i P_i$, through the
presampled subsets), one of its open faces uniformly and a point on it
uniformly (face area $A = (1/16\text{ m})^2$), so its source density is

$$
p(y) = \frac{P_i}{P}\cdot\frac{1}{n_i}\cdot\frac1A = \frac{\operatorname{lum}(L_e)}{P\,A}.
$$

With $G(x,y) = \max(n_x\cdot\omega,0)\,\max(-n_y\cdot\omega,0)/\max(d^2, v^2)$
($v$ one voxel, against the near-field firefly), the target is
$\hat p(y) = \operatorname{lum}(L_e G)$, the resampling weight
$w = \hat p/p = \operatorname{lum}(L_e G)\,P A/\operatorname{lum}(L_e)$, and
the light per unit albedo

$$
E/\pi = \frac1\pi L_e(y)\,G(x,y)\,V(x,y)\,W,\qquad W=\frac{w_{\text{sum}}}{M\,\hat p(y)}.
$$

Eight candidates per pixel, the previous reservoir merged with
$w = \hat p_{\text{now}}(y_{\text{prev}})\,W_{\text{prev}}\min(M_{\text{prev}},20)$,
biased $1/\sum M$ normalisation, and $W=0$ stored for an occluded
sample.

**Face mode** (pixels of dynamic objects): the estimator is the same with the pixel's shading
point $x$ replaced by its voxel face's centre $c_f$ (pushed $\epsilon$
off the face); each pixel keeps its own random stream, subset and
reservoir. Pass `face_emitters` then writes every object pixel the mean
over the face's pixels $P_f$ on screen,
$$
\hat E_f = \frac{1}{|P_f|}\sum_{p\in P_f}\hat E_p(c_f),
$$
an average of $|P_f|$ estimates of the same quantity, so its variance
is a single pixel's over $|P_f|$ (less where neighbouring pixels share
a tile's subset or a reused sample) where sharing one set of samples
across the face would leave only a single estimate.

**Cluster shares, flicker and mover shadows on the bake.** A cluster
$k$ (a torch's head, or the emitters of an 8-voxel cube) with power
$P_k = \tfrac14 A \sum_{v \in k} \operatorname{lum}(L_{e,v})\,n_v$ ($A$ the
voxel face's area, $n_v$ a voxel's open faces: the flame's quarter of
the surface in every direction), centre $e_k$ (power-weighted) and
clamp radius $r_k$ lights a face of centre $c_f$, normal $n$ with
$$
C_k = \frac{P_k}{\pi}\,\frac{\max(n\cdot\hat d_k, 0)}{\max(|d_k|^2, \max(1, r_k^2)\,\Delta^2)}\,W(|d_k|),\qquad d_k = e_k - c_f,
$$
contribution() summed over its open faces as if they sat at $e_k$, over
$\pi$ like the bake's weight (`cache_emissive`), so in the units of the
face's baked own light $L_b$ ($W$ the range window, $\Delta$
the voxel size). Its share is $s_k = C_k/\operatorname{lum}(L_b)$. With
$S = \sum_{k\,\text{torch}} s_k$ and $g_k$ torch $k$'s flicker this frame,
the face's flicker is
$$
g = \begin{cases} 1 - S + \sum_k s_k g_k & S \le 1\\ \sum_k s_k g_k / S & S > 1\end{cases}
$$
blended towards its dominant emitter's flicker by
$\operatorname{smoothstep}(1.25, 2, S)$ ($S$ well past 1 means $C_k$
counts a torch the face cannot see). It shows
$L_b\,g\,\max(1 - \sum_{k \in B} \min(s_k/0.9, 1), 0)$ plus its baked
bounce times $g$, where $B$ holds the clusters with $s_k \ge 0.1$
paired with a dynamic object whose padded box the segment $c_f e_k$
crosses and that a `trace_objects` ray along it hits, less those the
static world blocks short of $e_k$'s extent (`trace_to_point_world`,
traced only where $S > 1.25$ or $s_k > 1$: elsewhere every torch $C_k$
counts sees the face): their light reached the face in the bake and the
object stops it now. The $0.9$
covers the bake's error (a few percent at 128 samples), which would
otherwise leave a speckle of faces in the shadow of a lone light.


**The held torch:** a cube of edge $s_h$ with the flame's
$L_e$ counts as a light of $n_h = 6$ faces of area $s_h^2$, so in the
list's face units its power is
$P_h = \operatorname{lum}(L_e)\,6\,s_h^2/A$. With $P' = P + P_h$, the
presample draws it with probability $q = P_h/P'$ (a uniform $u < q$) and
the list by its cumulative draw on $(u - q)/(1 - q)$ (exactly $u$ when
$q = 0$), so a held-light point has density
$q \cdot \tfrac16 \cdot \tfrac{1}{s_h^2} = \operatorname{lum}(L_e)/(P' A)$, the
same form a list light's has when the list is drawn by power alone, with
$P'$ for $P$: the held light's weight keeps it, $P'$ uploaded as the total
power. Its samples farther than
`held_range_m` $R_h$ (16 m) contribute 0 ($L_e A_h/R_h^2 \approx 0.007$
for the default flame against a sun of about 3), and with no list lights
a pixel farther than $R_h$ from it skips the pass.

Within $R_h$, a pixel's $M$ candidates mix two draws: a share
$m$ of them (every other one, $m = \tfrac12$; $m = 1$ with $M = 2$ where
the bake gives the list's light in full, $s = 1$ below) is the held
light's own point, density $1/(6 s_h^2)$, the rest the subsets as above.
By the balance heuristic every candidate's weight uses the mixture's
density, $\hat f(x)/q_m(x)$ with $q_m = m\,q_{\text{held}} + (1-m)\,q$:
a held point's $\operatorname{lum}(L_e)/(P'A)$ grows by
$(m + (1-m)q)/q$ and a list point's density shrinks by $1 - m$. With
$m = 0$ (out of reach, no held light) both factors are exactly 1.

**The draw** (`lights/near.rs`): list light $i$ (power
$P_i = \operatorname{lum}(L_e)\,n_i$) has the weight
$$
w_i = P_i\Big(\frac{1/2}{P} + \frac{1/2}{\hat N}\,\frac{1}{\max(d_i^2, r_0^2)}\Big),\qquad
\hat N = \sum_c \frac{P_c}{\max(d_c^2, r_0^2)},
$$
and is drawn with probability $p_i = w_i / W$, $W = \sum_j w_j$. Here
$d_i$ is its distance from the camera when the build began (again after
2 m of movement), $r_0$ = 2 m, and $\hat N$ estimates the near half's
total from each chunk's summed power $P_c$ at its centre, because the
staged build weighs each light as it copies it. The shaders
divide by the exact $W$ the build ends with, so the estimate only
shifts the share between the halves (about half each) and never the
draw's correctness. A point on it has density
$(1-q)\,p_i/(n_i A)$, and the candidate weights divide by that
(`light_inv_pdf`; the presample writes $p_i$ beside each subset entry's
index, and the bake's draw reads it after the cumulative draw);
with $p_i = P_i/P$ it is $\operatorname{lum}(L_e)/(P'A)$. The
power half keeps $p_i$ near or above $P_i/(2P)$, so a light far from
the camera needs at most about twice the samples it would if drawn by
power alone. Live samples of list lights aim at the light's centre
(`light_centred`, as the light store's do), so a single torch gives a
pixel the same answer every frame. On a face still baking with share
$s$ (above) the target is
$\hat p = \hat p_{\text{held}} + (1-s)\,\hat p_{\text{list}}$, so DI
estimates exactly the light the bake does not give, held light in full.

**Range:** a list light's contribution at distance $d$ is
multiplied by $w(d) = \big(1 - (d/R)^4\big)^2$ for $d < R$ and 0 beyond,
$R$ = `look.toml` `[emitters] range` (16 m; 0 turns it off). The window
is 1 with zero slope at the light, so the light nearby is unchanged, and
falls smoothly to 0 with zero slope at $R$: no edge. Candidates past $R$
weigh nothing in the resampling, so no shadow ray goes to them.

**Flames:** a `flame` light is a glowing volume,
not a Lambertian face. Its point is uniform in a cube of edge
$1 + 2g$ voxels around the voxel's centre ($g$ = `flame_glow`, 1.5: the
flame's tongues reach past its voxels; the depth coordinate takes 8
slots, packed where a face's index goes), and it shines
$L_e/4$ in every direction: the mean projected area of a convex body is a
quarter of its surface, so a voxel with $n_i$ open faces radiates the
intensity $I = L_e n_i A/4$ and the flux $4\pi I = \pi L_e n_i A$ of its
$n_i$ Lambertian faces. With the light drawn with probability $P_i/P$
and the point uniform in its cube, the estimate is
$I\cos\theta_x/d^2 \cdot P/P_i = \big(L_e \cos\theta_x/(4d^2)\big)\,P A/\operatorname{lum}(L_e)$:
$G$ above with $\max(-n_y\cdot\omega,0)$ replaced by $1/4$, and the same
weights. The glow is a body of radius $r = \tfrac12 + g$ voxels, so the
distance is clamped at $d \ge r$ (a point source would give a wall
beside the head several times the $\pi L_e$ a surface touching a glowing
volume can receive). The shadow ray passes flame voxels (the flame's own
volume): a hit on one counts as reaching the light. The held light with
a flame material takes points uniform in its cube the same way.

**The light pages' emitter samples:** every queued cache sample (point $x$ on its face, normal $n$) draws one light of the
list (by the draw, never the held light) and one point on it, and adds
$\frac1\pi L_e G V\cdot n_i A/p_i$ (by power alone
$P_{\text{list}} A/\operatorname{lum}(L_e)$) to the sample's direct light; the cache
update's bounce ray drops the emission of emitters in the light reach
(the list holds them; `in_light_reach`, the level 0 window clipped to
`LIGHT_REACH_CHUNKS` = 32 x 32 x 32 chunks around its centre chunk), as camera bounces do.

**Emitters on screen** (`shade.wgsl`
`emission_seen`): with exposure $X$ and $m = X\max_c L_{e,c}$, above the
knee $m_0 = 0.6$ the brightest channel rolls off towards $m_1 = 1.6$,
$r = m_0 + (m_1-m_0)(1 - e^{-(m-m_0)/(m_1-m_0)})$, and the chromaticity
$h = L_e/\max_c L_{e,c}$ deepens to $h^{2}$ as it does:
$L_{\text{seen}} = \operatorname{mix}(h, h^2, (r-m_0)/(m_1-m_0))\,r/X$.
AgX clips every channel above $+4$ EV over middle grey (a $L_e = 36$
flame at a dark night exposure of 4.7 is $+8$ EV) and desaturates on the
way, so without this every emitter would show white. Metering uses $L_e$
unchanged.

**Flicker** of a `flicker` light with seed $h$ at flicker clock
$\tau = \sigma t$ ($t$ presentation seconds, $\sigma$ = `flicker_speed`,
0.8; the clock is kept continuous when $\sigma$ changes):
$L_e \leftarrow L_e\,\big(1 + 1.4\,a\,(0.65\,N_h(2\tau) + 0.35\,N_{h'}(5.2\tau))\big)$,
$a$ = `flicker` (0.4), where $N_h(x) = \operatorname{lerp}(k_h(\lfloor x\rfloor), k_h(\lfloor x\rfloor + 1), w)$,
$w = f^2(3 - 2f)$, $f = x - \lfloor x\rfloor$, is value noise of uniform
knots $k_h(i) \in [-1, 1)$ hashed from $(h, i)$ and $h' = h \oplus$
`0x9E3779B9`. An octave of knots at rate $r$ crosses its mean about
$r/2$ times per clock unit, so the main octave swings about $\sigma$
times a second. Smoothstep value noise has variance $0.743/3 = 0.248$
per octave (uniform knots: $1/3$, times $\mathrm{E}[(1-w)^2 + w^2] = 0.743$),
so the mix has a standard deviation of $0.367$ and the gain $1.4$
gives $0.51\,a$; the swing stays within $\pm 1.4a$. It applies in the contribution (target and shading alike)
and on the head's own glow after its roll-off. The seed is the hash of
the head's anchor (the walk to its lowest x, then y, then z through
`flicker` voxels), looked up per 4-voxel cell in the CPU's table, so two
torches are independent: their gains' correlation over a minute is near
0 (`two_torches_flicker_out_of_step`).

## GGX specular

Implemented in `ggx.wgsl`, `reflect.wgsl` (`specular`) and `specular.wgsl`.

$\alpha = \max(r^2, 0.02)$ for perceptual roughness $r$;
$D(h) = \alpha^2 / \big(\pi((n\cdot h)^2(\alpha^2-1)+1)^2\big)$;
$G_1(x) = 2(n\cdot x)/\big(n\cdot x + \sqrt{\alpha^2 + (1-\alpha^2)(n\cdot x)^2}\big)$;
$G_2 \approx G_1(v)G_1(l)$.

**Reflection ray.** $h$ from the visible normals $D_v(h) =
G_1(v)\max(v\cdot h,0)D(h)/(n\cdot v)$, $l = \operatorname{reflect}(-v,h)$.
For this pdf, $f\cos/p = F\,G_2/G_1(v) \approx F\,G_1(l)$, so the raw
sample is $E_s = L_i(l)\,G_1(l)$, Fresnel left out.

**Sun.** Analytic: $E_\odot = D(h_\odot)G_1(v)G_1(l_\odot)\,\pi E_{\text{sun}}/(4\,n\cdot v)\cdot V$,
$V$ = luminance of this frame's raw sun light over $\operatorname{lum}(E_{\text{sun}})\,n\cdot l_\odot$,
clamped at luminance 64.

**Fresnel and the diffuse share.** With $\operatorname{env}(F_0) = F_0A+B$
(Karis's fit of the split-sum table), the composite writes

$$
L = \rho\,(1-m)\,(1-\operatorname{env}(F_0))\,(E_d+E_i) + \bar E_s\,\frac{\operatorname{env}(F_0)}{\operatorname{env}(1)} + L_e,
\qquad F_0 = \operatorname{lerp}(0.04, \rho, m),
$$

$\bar E_s$ the resolved specular light; $\operatorname{env}(F_0)/\operatorname{env}(1)$
is the lobe's mean Fresnel, since $E_s$'s expectation carries the lobe's
reflectance without $F$.

**Roughness cutoff and lobe core sampling.** Glossy means $r < r_{\max}$ (`[specular]
max_roughness`, 0.5). The visible normal is drawn from the lobe's core:
the sampler's radial uniform $u_1$ is replaced by $0.5\,u_1$, so the
projected-disc radius stays below $\sqrt{0.5}$ (the inner half of the
visible normals by area); the estimator keeps the weight $G_1(l)$, which
is close to 1 there, so the sample is biased towards the mirror direction
(a narrower, brighter lobe without its tail) in exchange for no
fireflies from bright emitters in the tail. The resolve averages
the plane's samples over a square of radius $\min(2, \lfloor 10r +
10^{-3}\rfloor)$ pixels, and its history floor is
$\operatorname{lerp}(0.3, 0.08, r / r_{\max})$. Per-voxel reflections
replace, for every pixel of a voxel face, the origin by the face centre
$c$ (pushed $\epsilon$ off), $v$ by $\operatorname{normalize}(x_{\text{cam}} - c)$
and the uniforms by $\big(h(f)\gg 8,\ h(h(f))\gg 8\big)/2^{24}$, $h$ the PCG hash
and $f$ a hash of the face's voxel, its face index and the frame: the
face's pixels all hold one sample, which the temporal blend averages over
frames.

## TAA

Implemented in `taa.wgsl` (Karis 2014).

**Jitter.** $j_k = (h_2(k), h_3(k)) - \tfrac12$ pixels, $h_b$ the radical
inverse in base $b$, $k = (\text{frame} \bmod 8) + 1$. In uv, $\delta =
j/\text{res}$; the projection becomes $T(2\delta_x, -2\delta_y)\,P V$, so the
ray through a pixel centre $c$ is the un-jittered ray through $c-\delta$.

**Motion.** The G-buffer motion is $m = c - \pi_{t-1}(x)$ with the
previous projection jittered by $\delta_{t-1}$: the lighting reprojects
to $c - m$, the texel that saw $x$. TAA's un-jittered motion is
$m - \delta_t + \delta_{t-1}$.

**Resolve** (YCoCg, current $c$, 3x3 mean $\mu$, deviation $\sigma$):

$$
\tilde h = \operatorname{clamp}\big(h,\ \max(\min_{3\times3}, \mu-\gamma\sigma),\ \min(\max_{3\times3}, \mu+\gamma\sigma)\big),\quad \gamma = 1.25,
$$

$$
C = \frac{w_c c + w_h \tilde h}{w_c + w_h},\qquad w_c = \frac{\alpha}{1+Y_c},\ w_h = \frac{1-\alpha}{1+Y_{\tilde h}},\ \alpha = 0.1.
$$

### TAA upscaling

With output size $O$, internal size $I$ and this frame's jitter $j$ (uv),
internal pixel $i$ shows the un-jittered point at
$u_i = (i + \tfrac12)/I - j$. Output pixel $o$ (centre
$u_o = (o + \tfrac12)/O$) takes the 3x3 internal pixels around
$\lfloor (u_o + j) I \rfloor$, with offsets in output pixels
$d_i = (u_i - u_o) O$ and weights $w_i = e^{-2.29\,|d_i|^2}$ (the
Gaussian fit of a Blackman-Harris window of radius 1). This frame's
colour is $c = \sum w_i x_i / \sum w_i$ (YCoCg); the history $h$
(output size, reprojected by the nearest surface's un-jittered motion,
bilinear) is clipped to the samples' box as in TAA and blended with
$\alpha = 0.1 \max_i w_i$ under Karis's luminance weights. The composite
shows $y = \mathrm{clamp}(c + k (c - \bar n), \min, \max)$ with $\bar n$
the mean of the four neighbours, $k$ = `taau_sharpen`, min and max over
the five.

## Half-resolution lighting

Lighting pixel $\ell$ (lighting size $L = \lceil I/2 \rceil$) traces the
ray of internal pixel $p = \min(2\ell, I - 1)$. In uv,
$u_I = u_L\, s - \tfrac{1}{2I}$ with $s = 2L/I$ per axis (1 for even
sizes), which is affine in NDC: $x_I = s_x x_L + (s_x - 1 - 1/I_x)$,
$y_I = s_y y_L + (1 - s_y + 1/I_y)$. With $M$ that map as a 4x4 matrix
on clip space, the lighting camera has $V_L = M^{-1} V$,
$V_L^{-1} = V^{-1} M$, $V'_L = M^{-1} V'$ (previous frame), jitter
$j/s$, resolution $L$; motion vectors are divided by $s$ when the
primary pass writes them to the lighting G-buffer.
The test `lighting_pixels_trace_the_top_left_pixel_of_their_block`
checks rays and projections on a 1281x721 image.

Upsample at internal pixel $p$ (depth $t$, normal $n$, point
$P = t\,\mathbf{d}(p)$): for each lighting pixel $k$ of the 3x3 around
$\lfloor p/2 \rfloor$ with point $P_k$, normal $n_k$, material $m_k$ and
source pixel $q_k = 2k$,

$$w_k = e^{-(n \cdot (P_k - P)/\tau)^2}\,\max(n \cdot n_k, 0)^{16}\,
\mu_k\, \prod_{a \in \{x,y\}} \max\!\left(1 - \tfrac{|q_{k,a} - p_a|}{2.5}, 0.05\right)$$

with $\tau = 1.5\,v + 2\,t\,|\mathbf{d}(p + \hat x) - \mathbf{d}(p)|$
($v$ the voxel size of the hit's level, the second term two internal
pixels' footprint), $\mu_k = 1$ for the same material and 0.25
otherwise, and $w_k = 0$ for sky or a translucent/opaque mismatch. The
finals are $\sum w_k L_k / \sum w_k$; below $\sum w_k = 10^{-4}$ the
$k$ with the largest geometric factor alone.

### Image filters

The edge upsample, the edge checker fill, the Catmull-Rom history and
the sharpen at every scale are the only paths; the formulas below are
what they add to the plain filters.

**Edge upsample** (`upsample`): with $L(k)$ the luminance of
lighting pixel $k$'s direct plus indirect light and $k_0 = \lfloor p/2
\rfloor$ the pixel's own lighting pixel, accepted as the reference when it
has this pixel's material and opacity, $|n \cdot (P_{k_0} - P)| < \tau$
and $n \cdot n_{k_0} > 0.9$, each weight is multiplied by

$$e^{-r^2},\qquad r = \frac{L(k) - L(k_0)}{0.3\,L(k_0) + 0.02}.$$

**Edge checker fill** (`upsample_checker`): with $L_w, L_e,
L_n, L_s$ the four traced neighbours' luminances,
$r_h = |L_w - L_e| / (L_w + L_e + 10^{-4})$ and $r_v$ likewise, the
horizontal pair's weights are multiplied by $(r_v + \epsilon)/(r_h + r_v +
2\epsilon)$ and the vertical pair's by $(r_h + \epsilon)/(r_h + r_v +
2\epsilon)$, $\epsilon = 0.02$ (inside the image only).

**Catmull-Rom history** (`taa.wgsl` `history_at`): at texel position $x$
(texel units, centres at $c_1 = \lfloor x - \tfrac12 \rfloor + \tfrac12$,
$f = x - c_1$) the weights per axis are $w_0 = f(-\tfrac12 + f(1 -
\tfrac12 f))$, $w_1 = 1 + f^2(-\tfrac52 + \tfrac32 f)$, $w_2 = f(\tfrac12 +
f(2 - \tfrac32 f))$, $w_3 = f^2(-\tfrac12 + \tfrac12 f)$; $w_1$ and $w_2$
share one bilinear tap at $c_1 + w_2/(w_1 + w_2)$, and the four corner
taps are dropped (five taps, renormalised by their weight sum).

## Froxel fog

Implemented in `fog.wgsl` (Wronski 2014, Hillaire 2015).

**Slices.** Slice coordinate $s\in[0,64]$ maps to ray distance
$z(s) = z_n (z_f/z_n)^{s/64}$, $z_n = 0.25$ m, $z_f = 96$ m; its inverse
gives the lookup coordinate of a pixel at distance $t$.

**Medium.** Extinction $\sigma_t(y) = \rho\,e^{-\max(y-y_0,0)/h}$
(absolute height $y$), scattering $\sigma_s = a\,\sigma_t$ with albedo $a$.
(Fire's smoke uses its own voxel volume, [Smoke](#smoke), whose light
field multiplies $V$ below.)

**Light per froxel** (point $p$ at $z(s + \tfrac12 + \xi)$, $\xi$ a
per-frame golden-ratio jitter):

$$
S(p) = \sigma_s(p)\Big(\pi E_{\text{sun}}\,V(p)\,T_{\text{tint}}\,
p_{HG}(\omega_{\text{sun}}\cdot\omega_v) + \bar L_{\text{sky}}\Big),\qquad
p_{HG}(\mu) = \frac{1-g^2}{4\pi(1+g^2-2g\mu)^{3/2}},
$$

with $E_{\text{sun}}$ the uniform's `sun_color * sun_intensity` (the
sun's irradiance over $\pi$), $V$ one shadow ray, and $\bar L_{\text{sky}}$
the mean of the up and down ambient (isotropic, the phase integrates to
1), passed through the haze tint $\mathcal H$ of
[Tone mapping, exposure and look grading](#tone-mapping-exposure-and-look-grading). Temporal: $S_t = \operatorname{lerp}(S_{t-1}(\text{reprojected}),
S, 0.1)$, the same for $\sigma_t$.

**Integration** (per column, front to back, slice thickness $d$):

$$
L \mathrel{+}= T\,\frac{S\,(1-e^{-\sigma_t d})}{\sigma_t},\qquad T \mathrel{*}= e^{-\sigma_t d},
$$

stored at each slice's far boundary; a pixel at distance $t$ becomes
$c\,T(t) + L(t)$ after the aerial perspective.

### Emitters in the fog

Implemented in `fog_emissive.wgsl` (`[fog] emitters`, off in the engine
defaults). The emitters' share of a froxel's
in-scatter is a sum over the emissive light list's points $x_l$ (open
faces and flame volumes, emissive.wgsl's measure), estimated with one
resampled sample:

$$
S_e(p) = \sigma_s(p)\int L_e(x_l)\,\frac{c_l}{|x_l-p|^2}\,p_{HG}(\omega_l\cdot\omega_v)\,
V(p,x_l)\,T_{\text{tint}}\,dA_l,
$$

with $c_l$ the face's cosine towards $p$ (a flame: $\tfrac14$, a convex
glowing volume's mean projected area), $\omega_l$ the unit direction from
$p$ to the light, $|x_l-p|$ clamped below at one level 0 voxel (a flame's
glow radius) and no light past `emitter_range` (16 m). Candidates come
from this frame's presampled subsets (the list's draw, the held torch by
its share $q_h$), so the source pdf of a point is
$q(x) = (1-q_h)\,p_i/(n_i A)$ ($A$ a voxel face's area; the held torch's
$\operatorname{lum}(L_e)/(P'A)$), as in
[ReSTIR DI](#restir-weights). With $M = 4$ candidates and
target $\hat f = \operatorname{lum}$ of the unshadowed integrand,

$$
w_k = \frac{\hat f(x_k)}{q(x_k)},\qquad
W = \frac{\sum_k w_k}{M\,\hat f(x_\star)},\qquad
S_e \approx \sigma_s\,f(x_\star)\,V\,T_{\text{tint}}\,W,
$$

$x_\star$ chosen with probability $w_k/\sum w$ (weighted reservoir
sampling), $V$ one shadow ray (`trace_to_point`). Within the held
light's reach $R_h$ of $p$, every other candidate is the held
light's own point instead ($m = \tfrac12$, density $1/(6 s_h^2)$), and
every $q$ above becomes the mixture $q_m = m\,q_{\text{held}} + (1-m)\,q$
(the balance heuristic, as for [ReSTIR DI](#restir-weights)
above): a held point's $1/q$ is multiplied by $q_h/(m + (1-m)q_h)$
and a list point's density by $1-m$. Out of reach, without a held light
or without list lights, $m = 0$ and both factors are exactly 1. The froxel's temporal
blend (10 % new) averages the one sample per froxel over about ten
frames; the point is the slice group's middle,
$z(k\,n + \tfrac n2 + \xi)$ for slice group $k$ of $n$ =
`emitter_slices`, and `fog_light` adds $S_e$ of group $\lfloor s/n\rfloor$
to slice $s$ before the blend.

**Sky occlusion** (`[fog] sky_occlusion`): the sky term becomes
$\bar L_{\text{sky}}\,V_{\text{sky}}(p)$ with $V_{\text{sky}}$ one ray per
froxel and frame along $\omega = (\sqrt{u_1}\cos 2\pi u_2,\
\sqrt{1-u_1},\ \sqrt{u_1}\sin 2\pi u_2)$ (cosine about up; 32 m from two
levels coarser than the froxel's; a miss counts as sky only if
`trace_escapes` finds nothing in 64 m more at the coarsest level:
counted at 32 m, a cave wider than that would light its air in patches). Its temporal average estimates the cosine-weighted
open fraction of the upper hemisphere, the same weight the ambient cube's
up term has; the lower hemisphere's ground bounce is scaled alike (an
approximation: indoors both vanish together).

**Sky grid draw:** an unknown cell in slot $s$ (of $2^{20}$)
bids $b(s, f) = 2^{31} + 2^6\,(h(s \oplus h(f \oplus
\text{0x9E3779B9})) \bmod 2^{25}) + \lfloor s / 2^{14} \rfloor$ in frame
$f$ into bucket $s \bmod 2^{14}$ with `atomicMax`; the next frame traces
the cell $s = 2^{14}(b \bmod 64) + \text{bucket}$ of every non-zero
bucket. The maximum of a set is independent of the order of its
`atomicMax`es, so the traced cells are a function of the frame alone.

## Hillaire sky LUTs

Implemented in `atmosphere.wgsl`, `sky_luts.wgsl`, `sky.wgsl` and
`passes/sky.rs`, after Hillaire (2020).
Units are kilometres; the planet frame has its centre at the origin and
y up, and world directions are used unchanged (the planet is flat over a
view).

**Medium** at height $h$ above the surface $R_b$, with Rayleigh and Mie
scale heights $H_r = 8$, $H_m = 1.2$ and an ozone tent of half width
$w = 15$ around $h_o = 25$:

$$
\sigma_s = \beta_r e^{-h/H_r} + \beta_m e^{-h/H_m},\qquad
\sigma_t = \sigma_s + \alpha_m e^{-h/H_m} + \alpha_o\max\!\Big(0, 1 - \frac{|h - h_o|}{w}\Big),
$$

with Earth's $\beta_r = (5.802, 13.558, 33.1)\cdot10^{-3}$,
$\beta_m = 3.996\cdot10^{-3}$, $\alpha_m = 4.40\cdot10^{-3}$,
$\alpha_o = (0.650, 1.881, 0.085)\cdot10^{-3}$ per km, $R_b = 6360$,
$R_t = 6460$.

**Phases**: Rayleigh $p_r(\theta) = \frac{3(1+\cos^2\theta)}{16\pi}$;
Mie by Henyey-Greenstein,
$p_m(\theta) = \frac{1-g^2}{4\pi(1+g^2-2g\cos\theta)^{3/2}}$, $g = 0.8$ (the
Cornette-Shanks form differs by under 1 % at this $g$).

**Transmittance table** (256x64, Bruneton's parametrisation). With
$H = \sqrt{R_t^2-R_b^2}$, $\rho = \sqrt{r^2-R_b^2}$, $d$ the distance to
the top along $\mu$, $d_{\min} = R_t - r$, $d_{\max} = \rho + H$:

$$
u = \frac{d - d_{\min}}{d_{\max} - d_{\min}},\qquad v = \frac{\rho}{H},\qquad
T(r,\mu) = \exp\!\Big(-\sum_{i=0}^{39}\sigma_t\big(h(t_i)\big)\,(\tau_{i+1}-\tau_i)\Big),
$$

$\tau_i = d\,(i/40)^2$, $t_i = (\tau_i+\tau_{i+1})/2$. The CPU evaluates
the same sum for the sun's colour (`sun_transmittance`); the test
`zenith_transmittance_matches_the_optical_depth` checks it against the
closed-form zenith optical depth $\sum \beta H (1 - e^{-(R_t-R_b)/H}) + \alpha_o w$
within 1 %.

**Scattered light along a ray** (the reference's
`IntegrateScatteredLuminance`), from $x$ along $\omega$ to the ground, the
top or $t_{\max}$, $N$ segments, sun illuminance $E$:

$$
S(p) = E\Big[V_\oplus(p)\,T(p,\hat s)\big(\sigma_{s,m}\,p_m + \sigma_{s,r}\,p_r\big) + \Psi_{ms}(p)\,\sigma_s\Big],
$$

$$
L \mathrel{+}= T_{\text{acc}}\,\frac{S - S\,e^{-\sigma_t\Delta t}}{\sigma_t},\qquad
T_{\text{acc}} \mathrel{*}= e^{-\sigma_t\Delta t},
$$

the energy-conserving segment integral (Hillaire 2015), with
$V_\oplus$ the planet's shadow. Rays that end on the planet add the lit
ground, $E\,T(p,\hat s)\,T_{\text{acc}}\max(0,\mu_s)\,\rho_g/\pi$.

**Multiple scattering table** (32x32 over $\mu_s\in[-1,1]$ and height).
Per texel, 64 directions $\omega_k$ uniform over the sphere, unit
illuminance and an isotropic phase give

$$
L_2 = \frac{1}{4\pi}\sum_k L(\omega_k)\,\frac{4\pi}{64},\qquad
f_{ms} = \frac{1}{4\pi}\sum_k \Big(\sum_{\text{segments}} T_{\text{acc}}\frac{\sigma_s - \sigma_s e^{-\sigma_t\Delta t}}{\sigma_t}\Big)\frac{4\pi}{64},\qquad
\Psi_{ms} = \frac{L_2}{1 - f_{ms}},
$$

the geometric series of every further order (paper eq. 5-10).

**Sky view table** (192x108, from the camera height $r_c$). $u$ is the
azimuth from the sun's, $\cos\phi = 1 - 2u^2$ (dense towards the sun); $v$
splits at the horizon angle $\theta_h = \pi - \arccos(\sqrt{r_c^2 - R_b^2}/r_c)$:
above it $\theta = \theta_h(1 - (1-2v)^2)$, below it
$\theta = \theta_h + \beta(2v-1)^2$ with $\beta = \pi - \theta_h$ (dense at the
horizon). Each texel stores $L + L_{\text{night}}$ with $E = \pi\,I_s\,c_{\text{top}}\,k_{\text{sky}}$
(Lithium's light terms are radiance per unit albedo, so the sun's
irradiance is $\pi I_s$), 4 to 30 samples spaced quadratically.

**Ambient cube.** For the six axis normals $n_j$, over $N = 64\times32$
directions uniform in solid angle,

$$
A_j = \frac{1}{\pi}\int L(\omega)\max(0, n_j\cdot\omega)\,d\omega \approx \frac{4}{N}\sum_k L(\omega_k)\max(0, n_j\cdot\omega_k),
$$

and `sky_ambient(n)` $= \sum_{c\in\{x,y,z\}} n_c^2\,A_{\operatorname{sign}(n_c)c}$,
exact for axis-aligned normals.

**Aerial perspective volume** (32x32x32). Froxel $(i, j, k)$ looks along
the camera ray through its screen centre; slice $k$ ends at
$d_k = ((k+\tfrac12)/32)^2\,D$ km of atmosphere, $D = 64$ km; a froxel below
the planet's surface is moved onto it. It stores the in-scattered $L$ and
$1 - \bar T$ (mean over channels) with $2(k+1)$ samples. A surface at $t$
metres uses $w = \sqrt{\min(t\,s_a/1000, D)/D}$ with the distance scale
$s_a$ (default 16):

$$
c' = c\,(1 - a) + L_{\text{ap}}.
$$

| Table | Size | Format | Rebuilt |
|---|---|---|---|
| transmittance | 256x64 | rgba16f | atmosphere or ground albedo changed |
| multiple scattering | 32x32 | rgba16f | same |
| sky view | 192x108 | rgba16f | every frame |
| ambient cube | 6 texels' worth (96 B buffer) | f32 | every frame |
| aerial perspective | 32x32x32 | rgba16f | every frame |

## Tone mapping, exposure and look grading

The display-side terms and passes of the look pipeline
([lighting.md](lighting.md#tone-mapping-exposure-and-look-grading)), as
the shaders compute them. The exposure, the AgX grade, the colour
variation, the baked openness and the smoke are in their own sections
above. Let $k$ be the
key light's colour (`FrameUniform.sun_color`, the sun or the moon) and
$\hat k = k / \max(Y(k), 10^{-6})$ its hue at unit luminance.

**Shadow tint and AO** (`shown_indirect`, `shade.wgsl`). With the
denoised indirect light $I$, the tint $\tau$ (`[tone] shadow_tint`), the
AO strength $\kappa$ (`[ao] strength`, 0 when off) and the resolved AO
$A$:

$$
I_\tau = \max\!\big(\operatorname{lerp}(Y(I)\,\hat k,\ I,\ \tau),\ 0\big),\qquad
I_{\text{shown}} = I_\tau\,(1 - \kappa + \kappa A).
$$

$Y(I_\tau) = Y(I)$: the tint moves the colour, not the brightness. The
pixel is then $\rho\,(D + I_{\text{shown}}) + L_e$ as before; nothing
else reads $I_{\text{shown}}$.

**AO estimator** (`lighting_ao.wgsl` `ao`). At a surface of level $\ell$
with radius $R = r\,v_\ell$ ($r$ = `radius_voxels`), $N$ = `rays`
directions $\omega_i$ drawn cosine-weighted from `sample2(pixel, 9 + i)`,
each traced to $R$ at level $\ell$ only:

$$
a = \frac1N \sum_{i=1}^{N} o_i,\qquad
o_i = \begin{cases}\operatorname{clamp}(t_i / R,\ 0,\ 1) & \text{opaque hit at } t_i\\ 1 & \text{miss or translucent hit}\end{cases}
$$

a cosine-weighted, distance-ramped occlusion (contact counts fully,
an occluder at the end of the reach not at all); sky, translucent pixels
and invalid surfaces store 1.

**Baked AO.** A light page sample's
$B$ (`LPAGE_BOUNCE_RAYS`, 2) bounce rays from its jittered point on the
face give $o_i$ by the same rule, with $R$ the radius at the face's
level and the rays traced through the static world only. Their mean
travels on 63 levels and folds into the entry's running mean like the
other terms,

$$
a_{n+1} = \operatorname{lerp}\!\Big(a_n,\ \tfrac1B\textstyle\sum_i o_i,\ \tfrac1{n+1}\Big),
$$

stored on 255 levels with a dither drawn from the entry and its count
(`lpage_apply`). A settled face's $a$ replaces the pixel's traced value
and skips the resolve's plane mean and history.

**AO resolve** (`ao.wgsl` `ao_resolve`). The plane mean over the 3x3
neighbours $q$ with the pixel's packed normal and
$|t_q - t| \le 0.05\,t$, $\bar a = \sum a_q / \max(n, 1)$; then, unless
the history was reset, the history texel at
$\lfloor (\text{uv} - m)\,\text{res}\rfloor$ ($m$ the motion vector) holding
$(A', t', n')$ is kept when $n' > 0$ and $|t' - d| \le 0.05\,d$, $d$ the
previous camera's distance to the pixel's point:

$$
n = \min(n' + 1,\ H),\qquad A = \operatorname{lerp}\!\Big(A',\ \bar a,\ \frac1n\Big),
$$

else $A = \bar a$, $n = 1$; $H$ = `history_frames`. It stores $(A, t, n)$
for the next frame.

**Bloom prefilter** (`bloom.wgsl`). Texel $j$ of level 0 (a quarter of
the internal resolution) averages its 4x4 pixels' exposed colours $c_i$
($E\cdot$`scene_hdr`, or $E$ times the spray or flame point's colour
where one won the pixel) with Karis's weights, then keeps the share above
the threshold $t$ through a soft knee of half width $h = t\kappa_b$
($\kappa_b$ = `knee`):

$$
\bar c = \frac{\sum_i w_i c_i}{\sum_i w_i},\ \ w_i = \frac{1}{1 + Y(c_i)};\qquad
b = \max(\bar c_r, \bar c_g, \bar c_b),\ \ \beta = \operatorname{clamp}(b - t + h,\ 0,\ 2h),
$$

$$
P_j = \bar c\ \frac{\max\big(\beta^2 / 4h,\ b - t\big)}{\max(b, 10^{-4})}.
$$

Below $t - h$ nothing blooms, above $t + h$ the part over $t$ does, and
between the two the quadratic joins them with matching slope ($h \ge
10^{-4}$). The chain starts from the running average
$\tilde P_j = \operatorname{mix}(\tilde P^{\,\text{prev}}(\pi(j)),\ P_j,\ 0.33)$,
$\pi(j)$ the previous frame's uv of texel $j$'s centre pixel's surface
($\tilde P = P$ after a history reset or off screen): a stationary
glow keeps its value, a flickering one is low-passed with a time
constant of about three frames.

**Bloom chain** (`bloom_blur.wgsl`; Jimenez 2014). $D_0 = P$; each
$D_{j+1}$ (half the size, $j < 5$) takes 13 bilinear taps of $D_j$ at
source-texel offsets: the centre $\tfrac18$, the four at $(\pm1, \pm1)$
$\tfrac18$ each, the four at $(\pm2, 0), (0, \pm2)$ $\tfrac1{16}$ each and
the four at $(\pm2, \pm2)$ $\tfrac1{32}$ each (the inner 4x4 box at
weight $\tfrac12$ plus four overlapping corner boxes at $\tfrac18$; the
weights sum to 1). Upsampling from the coarsest, with the 3x3 tent $T$
$= \tfrac1{16}\begin{psmallmatrix}1&2&1\\2&4&2\\1&2&1\end{psmallmatrix}$
of bilinear taps of the coarser sum and the spread $s$:

$$
U_5 = D_5,\qquad U_j = D_j + s\,(T * U_{j+1}),\qquad
U_0 \approx \sum_{j=0}^{5} s^j\, \tilde D_j,
$$

$\tilde D_j$ level $j$ blurred up to level 0. The glow added to the
exposed colour before the tone map (TAA's `current`, or the composite)
is $U_0$ sampled bilinearly at the pixel, times
$\iota / W(s)$, with the intensity $\iota$ and $W(s) = \max\big(1,\
\sum_{j=0}^{5} s^j\big)$ (`chain_weight`; $W(1.5) = 20.78$), so a
uniform bright field's glow is $\iota$ times its bright-pass.

**Haze tint** (`haze_tint`, `sky.wgsl`) with $\eta$ = `[haze] sun_tint`:

$$
\mathcal H(c) = \operatorname{lerp}\big(c,\ Y(c)\,\hat k,\ \eta\big).
$$

It applies to the aerial perspective's in-scatter, $c' = c\,(1 - o\,a) +
\mathcal H(o\,L_{\text{ap}})$ (with $o = \min(1, n_{\text{open}} / (0.3 \cdot 16))$
the camera's openness from 16 upward probes), to the fog's sky light $\bar L_{\text{sky}}$,
and to the horizon band of the clear sky towards $\omega$ ($y = \omega_y$):

$$
\operatorname{warm}(c, y) = \operatorname{lerp}\big(c,\ \mathcal H(c),\ e^{-8\max(y, 0)}\big).
$$

**Horizon blend** (`sky_clear`). Above the horizon the clear sky is
$\operatorname{warm}(L_{sv}(\omega), \omega_y)$, $L_{sv}$ the sky-view
table. Below it, with $\beta$ = `horizon_blend` $> 0$ and $L_h$ the table
towards $\operatorname{normalize}(\omega_x, 0.01, \omega_z)$ (just above
the horizon, `HORIZON_LIFT`):

$$
L(\omega) = \operatorname{lerp}\big(L_{sv}(\omega),\ \operatorname{warm}(L_h, 0),\ \beta\,e^{16\,\omega_y}\big),
$$

a third of the ground left about 4 degrees down (`HORIZON_FALLOFF`
16). The ground itself is the sky view's lit planet with albedo
`ground_albedo`.

**Sky as seen** (`sky_radiance`). With $G$ = `sky_view` and the sun's
elevation $e$ (radians), the gain is

$$
g = 1 + (G - 1)\,\operatorname{S}\!\big(-6°,\ 6°,\ e\big)
$$

($\operatorname S$ the smoothstep; computed on the CPU in
`FrameUniform::new` into `LookUniform.sky_view`), and the primary sky
is $g\,L(\omega)$ plus the disc and the stars. The sky light on clouds
from above takes the same $g$ ([sky-math.md §5](sky-math.md#5-lighting-a-cell));
`sky_without_sun` (bounce rays), the ambient cube and the fog do not.

**Flames** (`flame_column.wgsl` on the GPU, from `flames.rs`' lights and
clock; presentation time $\tau$ in seconds). With the
flicker step $n = \lfloor \tau f \rfloor$ ($f$ = `flicker_hz`) and the
tallest flame $T$ (`height_voxels`, $\lceil T/2 \rceil$ for a fire
material with under half the brightest one's summed emission), a
burning voxel $v$ with an open top in 2x2 cell $c = (\lfloor v_x/2
\rfloor, v_y, \lfloor v_z/2 \rfloor)$ gets

$$
u = \frac{\text{hash}(c, n) \bmod 2^{16}}{65535},\qquad
\text{top} = \operatorname{clamp}\big(\operatorname{round}(u^2 (T - 1)) + j,\ 1,\ T\big),\ \ j = \text{hash}(v, n) \bmod 3,
$$

axis-aligned one-voxel cubes at heights $k = 1, \dots, \text{top}$ above it, whose ramp position is $\phi_k = (k - 1)/(\max(T, 2) - 1)$; cube
$k > 1$ is left out when a hashed byte is below $140\,\phi_k$ (a hole
with probability about $0.55\,\phi_k$), and from $k = 3$ on, with
probability $\tfrac14$, the column steps by $-1$, 0 or 1 voxel in $x$
and $z$. The colour is

$$
L_e(\phi) = \begin{cases}\operatorname{lerp}(\text{core}, \text{mid}, 2\phi) & \phi < \tfrac12\\ \operatorname{lerp}(\text{mid}, \text{tip}, 2\phi - 1) & \text{otherwise}\end{cases}
$$

($\phi$ quantised to a byte), and a spark glows $1.5\,\text{mid}$, rising
$3T\psi$ voxels with a drift of up to $\pm 2\psi$ voxels sideways over
its life phase $\psi \in [0, 1)$ of 1.6 s, a cube of edge one terrain
voxel (`SPARK_HALF` 0.5 of its level's cells) turned $2\pi(2\psi + s)$ about a hashed axis ($s$ a hashed
start; $\psi$ from the CPU's $\operatorname{fract}(\tau/1.6)$ plus the
spark's hashed offset, in f32). Light $l$'s unit $j < T_{\max}$ is cube
$k = j + 1$, unit $j \ge T_{\max}$ spark $j - T_{\max}$; a unit costs
its column's prefix ($k$ hashes) and a ray-box per pixel. Smoke:
[Smoke](#smoke).

## Smoke

Implemented in `lithium_render::smoke`, `passes::smoke`, `smoke_step.wgsl`
and `smoke_view.wgsl`, configured by `look.toml` `[smoke]`; overview in
[lighting.md "Smoke"](lighting.md#tone-mapping-exposure-and-look-grading).

**Grid.** Level $k$ has cubic cells of edge $h_k$ ($h_0$ = `cell_m`,
$h_1 = 4h_0$) in a window of $128\times64\times128$ cells whose lowest
corner, absolute cell $o_k$, is the camera's cell minus half the window,
rounded down to a multiple of 8. Cell $c$ lives in slot
$c \bmod (128, 64, 128)$. A cell holds density $\rho$ (an f16, two cells
along x a word), two copies, read and written in turn.

**Step** of $\Delta t$ seconds (the time since the last, at least
$1/30$, at most 0.1). For each cell centre $x$ of a listed brick:

$$
u = \big(w_x,\ r,\ w_z\big),\qquad s = 0.35\,r\,\big(\sin(0.9 y + 0.37 z + 1.3\tau),\ 0,\ \cos(0.8 y + 0.41 x - 1.1\tau)\big),
$$

with $w$ the prevailing wind times `wind`, $r$ = `rise_m_s`, cell
coordinates modulo 64 and $\tau$ the presentation time. The drift $u$
moves the cells by whole cells, because trilinear advection would smear
the plume by about $|u| h/2$ m²/s. On the CPU, level 0's drift in its cells
$D_0 \mathrel{+}= u\,\Delta t / h_0$ is split into whole moves
$S_0 = \lfloor D_0 \rfloor$ and the fraction $f_0 = D_0 - S_0$. Level 1
drifts a quarter as far: $S_1 = \lfloor S_0 / 4 \rfloor$, the level 0
cells $n = S_0 \bmod 4$ and $f_1 = (n + f_0)/4$. A step reads each cell
$\Delta S_k$ (this step's whole moves) behind, and every reader places
the cells $f_k h_k$ along (the window's corner), as does the emission.
Then

$$
\rho' = \Big(\operatorname{tri}(x - \Delta S_k - s\,\Delta t / h_k) + \alpha\big(\bar n(x) - \rho(x)\big)\Big)\,e^{-\Delta t/L},
$$

where:

- tri is trilinear in the read copy (0 outside the window), $x$ in cells;
- $\bar n$ is the mean of the six neighbours;
- $\alpha = \min(\text{spread}\,\Delta t\,(0.5\,\text{m}/h_k)^2, 1)$, the
  same diffusion per metre ($\text{spread} \cdot 0.5^2/6$ m²/s) on either
  level and at any `cell_m`;
- $L$ = `lifetime_s`.

Values under $10^{-3}$ become 0 and they are capped at 64.

A brick is listed when it or one of its 26 neighbours holds density, or
when it did two steps ago (its cells in the copy written now are then
set to 0). So every brick not listed is 0 in both copies.

**Emission.** A source is a 16-voxel flame cell with burning share $b$
(its open-topped burning voxels over 256, at most 1). Its 1 m square
footprint over the flames' tips ($y$ + 1 + `height_voxels` voxels)
adds to each cell $c$ it overlaps by area $A_c$:

$$
\Delta\rho = \frac{e\,b\,A_c\cdot 1\,\text{m}\cdot\Delta t}{h_k^3},
$$

with $e$ = `emit`: the same mass on either level. Level 1 cells inside
level 0's window take none.

**Nesting.** After the emission, each level 1 cell $C$ whose 64 level
0 cells $4C + n + [0, 4)^3$ all lie inside level 0's window takes their
mean (the copy just written):

$$
\rho_1(C) = \frac{1}{64}\sum_{c \subset C} \rho_0(c),
$$

0 under $10^{-3}$. Level 1's drift being level 0's, cell $C$ (at
$(C + f_1) h_1$) covers exactly those cells (at $(4C + n + f_0) h_0$).
Level 1 advects that smoke on where it leaves the window, so the two
levels meet at the same density and the mass level 0 loses at its edge
is kept.

**Light field.** For the centre $x$ of each block of 2x2x2 cells in a
brick that holds smoke over the cutoff $\kappa$, or lies under one
towards the sun (every cell of the block takes its value):

$$
T(x) = \exp\Big(-\sigma \sum_j \rho_j\,[\rho_j \ge \kappa]\,\ell_j\Big)\cdot T_1(x_{\text{exit}}),
$$

where:

- the sum runs over the cells the ray towards the sun crosses for
  lengths $\ell_j$ (bricks under the cutoff skipped);
- $\sigma$ = `density`;
- $T_1$ is level 1's field where a level 0 ray leaves its window
  (level 0 only; 1 outside).

Other cells hold 1.

**View.** Per pixel ray $o + d t$, $t < t_{\text{depth}}$, level 0
inside its window, then level 1, each across its occupied box of
bricks. A crossed cell with $\rho \ge \kappa$ over $[t_a, t_b]$:

$$
\tau_c = e^{-\sigma\rho(t_b - t_a)},\qquad
L \mathrel{+}= T(1 - \tau_c)\Big(a\big(\pi E_{\text{sun}}\,T(x)\,p_{HG}(\omega_{\text{sun}}\cdot d; 0.2) + \bar L_{\text{sky}}\big)\Big),\qquad
T \mathrel{*}= \tau_c,
$$

where:

- $a$ = `albedo`;
- $\bar L_{\text{sky}}$ is the mean of the up and down ambient.

The walk stops at $T < 0.01$. With fog, $L \leftarrow L\,T_f + (1 - T)\,L_f$
at the first cell's froxel. One ray is walked per 2x2 internal pixels,
through the one of least depth, clipped there; its $(L, T)$ and depth
$z_h$ are kept at half resolution.

**Resolve.** Internal pixel $p$ of depth $z$ (both capped at $10^5$ m)
takes the four half-resolution samples $h$ round it, with bilinear
weights $b_h$:

$$
w_h = b_h\, e^{-(r_h/0.05)^2},\qquad r_h = \frac{|z_h - z|}{\max(\min(z_h, z), 0.1)},\qquad
(L, T) = \frac{\sum_h w_h (L_h, T_h)}{\sum_h w_h},
$$

or the sample of least $r_h$ alone when $\sum_h w_h < 10^{-6}$. The
pixel's clouds $(L_c, T_c)$ become $(L + T L_c,\ T T_c)$; when every
sample is empty ($L_h = 0$, $T_h = 1$) they are kept as they are.

**Shadow.** `sun_light` and the fog's sun multiply in $T(x)$ of the
finest level whose window holds the point (its block).

**Smooth light** (`smooth_light`). The view's sun term (at the middle
of each cell's segment) and the shadow read $T$ trilinearly between
block centres instead: with $g = q/2 - \tfrac12$ for the window-local
cell-space point $q$, $b_0 = \lfloor g \rfloor$ and $a = g - b_0$,

$$
T(q) = \sum_{c \in \{0,1\}^3} T_{b_0 + c} \prod_{i} \big(c_i\,a_i + (1 - c_i)(1 - a_i)\big),
$$

with each block clamped into the window.

## Clouds

The voxel clouds have their own page:
[sky-math.md](sky-math.md) (the integer field, the walk, the shadow map,
the face lighting, compositing).

## Read next

- [lighting.md](lighting.md): what these formulas are for.
- [traversal-math.md](traversal-math.md): the DDA that `trace()` runs.
- [objects-physics-math.md](objects-physics-math.md): object transforms and motion vectors.
- [water-math.md](water-math.md): the water simulation the optics render.
- [README.md](README.md): all systems.
