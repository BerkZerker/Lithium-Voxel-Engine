# Audio: maths

The equations, constants and tests behind [audio.md](audio.md). Code:
`crates/lithium-audio/src/`.

## Contents

1. [Notation](#1-notation)
2. [Aggregation weights](#2-aggregation-weights)
3. [Layer levels](#3-layer-levels)
4. [The room estimate](#4-the-room-estimate)
5. [Reverb: slots and sends](#5-reverb-slots-and-sends)
6. [Occlusion, transmission and diffraction](#6-occlusion-transmission-and-diffraction)
7. [Events](#7-events)
8. [Samples: picks, variation, loops](#8-samples-picks-variation-loops)
9. [Tests](#9-tests)
10. [Music](#10-music)
11. [Constants](#11-constants)

## 1. Notation

| Symbol | Meaning |
|---|---|
| $L$ | listener position (the camera), metres |
| $k$ | a chunk of the sound map; $n_k$ its count for a category (voxels, flux or foam units), $p_k$ its centroid |
| $d_k = \lvert p_k - L\rvert$ | distance |
| $q \in \{\mathrm{ne},\mathrm{nw},\mathrm{sw},\mathrm{se}\}$ | quadrant; axis azimuth $\theta_q = 45°, 135°, 225°, 315°$ from $+x$ towards $-z$ |
| $\phi_k$ | azimuth of $p_k - L$ in the same convention |
| $E_q$ | energy of quadrant emitter $q$ |
| $t_i, n_i, m_i$ | hit distance, face normal and material of listener ray $i$ |
| $\omega_i$ | direction of listener ray $i$; $N = 64$ rays |
| $\alpha(m), \tau(m)$ | mid-band absorption and transmission per metre of material $m$ (`sounds.toml`) |
| $c = 343$ m/s | speed of sound |

## 2. Aggregation weights

Incoherent sources add in energy, and a point source's energy falls as
$1/d^2$; near the listener a chunk is not a point, so the attenuation is
softened (`aggregate::attenuation`):

$$g(d) = \frac{1}{1 + (d/D_0)^2}, \qquad D_0 = 4\ \mathrm{m}.$$

A chunk's weight $w_k$ is its count, or what its layer makes of it
(`AmbienceLayer::chunk_weight`: birds keep canopy chunks only). Its share
of quadrant $q$ is

$$s_q(\phi) = \begin{cases}\cos^2(\phi - \theta_q) & \lvert\phi-\theta_q\rvert < 90°\\ 0 & \text{otherwise}\end{cases}, \qquad \sum_q s_q(\phi) = 1,$$

since for two axes $90°$ apart $\cos^2 a + \cos^2(90° - a) = 1$ and the
other two shares are zero. A chunk within 0.5 m (horizontally) of the
listener splits evenly. Then

$$E_q = \sum_k s_q(\phi_k)\, w_k\, g(d_k), \qquad C_q = \sum_k s_q(\phi_k)\, w_k, \qquad P_q = \frac{\sum_k s_q(\phi_k)\, w_k\, g(d_k)\, p_k}{E_q}.$$

$P_q$ is the emitter's target position, followed with a first-order lag
of time constant $\tau_P = 0.25$ s: $P \leftarrow P + (P_q - P)(1 - e^{-\Delta t/\tau_P})$
(an emitter that was silent appears at its target). The hero of a
category is the chunk with the largest $w_k g(d_k)$ within 24 m; the
current hero is kept while the best is at most 1.5 times stronger; its
share is subtracted from the quadrants.

Chunks beyond the category's radius (plus half a chunk) are skipped. One
pass over the map in key order: the sums are reproducible.

## 3. Layer levels

The amplitude of $n$ incoherent sources grows as $\sqrt n$; levels
saturate smoothly (`layers::energy_level`):

$$\ell(E) = \tanh\sqrt{E / E_{ref}}.$$

| Layer | Level | Parameters |
|---|---|---|
| `open_air` | $o\,(u/5)^{1.5}$, capped at 3 | $u$, gust $\in[0,1]$ |
| `glide_rush` | $(v_a/20)^{1.5}$, capped at 4 ($v_a$ the glider's airspeed, 0 with the wings closed; no openness) | $v_a$, gust |
| `wind_rustle` | $\ell(E; 20000)\,(u_c/5)^{1.5}$ | $u_c$, gust, brightness $0.35 + u_c/15$ |
| `gust_rustle` | $\ell(E; 8000)\,(0.25 + 0.75 g_c^2)\,(u_c/5)^{1.5}$ | $u_c$, $g_c$, brightness $0.5 + 0.5 g_c$ |
| `fire` | $\ell(E; 300)$ | roar $\ln(1+C)/9$, crackles/s $0.15\,C^{0.7}$ in $[0.5, 60]$ |
| `flow` | $\ln(1+E)/8$, capped at 1.5 | flow $\ln(1+C)/10$ |
| `white_water` | $\ell(E; 20000)$ | foam |
| `shore` | $\ell(E; 3000)\,(0.5 + 0.5\min(u_c/5, 2))$ | $u_c$, lapping $0.2 + 0.06\min(u_c,5)$ Hz |
| `birds` | $\ell(E; 30000)\sqrt{a(h)(1-s)}$ | calls/min $30\,a(h)(1-s)\,\ell$, activity |
| `insects` | $\ell(E; 20000)\,(1 - D(h + 0.5))$ | night |
| `cave` | $S(0.75, 0.95, e)\,(1 - S(0.03, 0.12, o))$ | drips/s $0.4\times$level |
| `count` | $\ell(E; 1000)$ | level |

$u_c$ is the horizontal speed of `WindField::sample` at the emitter,
$g_c = (1 + N_g)/2$ the gust octave there (the same field the shader's gust
waves read at the same presentation time), $o$ the sky openness, $e$ the
enclosure, $s$ the startle (1 for 20-60 s after an explosion within 60 m
or while a fire burns within 15 m, then fading over 5 s), $S(a,b,x)$ the
smoothstep, $D(h)$ daylight (smoothsteps 4:30-6:00 up and 19:30-21:00
down), and the bird activity

$$a(h) = D(h)\left(0.35 + 0.65\min\left(1,\ e^{-((h-6.2)/1.3)^2} + e^{-((h-18.6)/1.1)^2}\right)\right).$$

The emitter's heard level is the layer's level times the category's
$10^{\mathrm{gain\_db}/20}$ times the occlusion gain (§6).

## 4. The room estimate

Each of the $N = 64$ listener rays stands for a solid angle $4\pi/N$.
Directions are a golden-angle sphere,
$y_i = 1 - 2(i + \tfrac12)/N$, $\varphi_i = i\,\pi(3 - \sqrt5)$, rotated each
update by a rotation hashed from the update index. Integrating $r^2\,dr\,d\omega$
to the hit:

$$V = \frac{4\pi}{3N}\sum_i t_i^3, \qquad S = \frac{4\pi}{N}\sum_i \frac{t_i^2}{\max(\lvert\omega_i\cdot n_i\rvert, 0.2)},$$

with an escaping ray ($t_i = R = 64$ m) counted as an open window of area
$R^2\,4\pi/N$ and absorption 1 (Sabine's open-window unit). Then

$$A = \frac{4\pi}{N}\Big(\sum_{\text{hits}} \frac{t_i^2\,\alpha(m_i)}{\max(\lvert\omega_i\cdot n_i\rvert,0.2)} + \sum_{\text{escapes}} R^2\Big), \qquad \bar\alpha = A/S, \qquad \ell = 4V/S$$

(Young 1959). Between reflections sound travels $\ell$ and keeps
$1-\bar\alpha$ of its energy; 60 dB is $6\ln 10$ nepers, so (Eyring)

$$T_{60} = \frac{6\ln 10}{c}\,\frac{\ell}{-\ln(1-\bar\alpha)} \approx \frac{0.0403\,\ell}{-\ln(1-\bar\alpha)} = \frac{0.161\,V}{-S\ln(1-\bar\alpha)},$$

clamped to $[0.1, 6]$ s (the report prints the unclamped value too). For a
closed cube of side $L$ seen from its centre, $V = L^3$, $S = 6L^2$ and
$\ell = 2L/3$ exactly; bare stone ($\bar\alpha \approx 0.03$) gives
$T_{60} \approx 0.89 L$ s, so an 8 m room clamps at 6 s.

The pre-delay is $2\,t_{(10\%)}/c$ (10th percentile of the hit
distances, at most 0.1 s). Sky openness is the cosine-weighted fraction of
upward rays that escape,
$o = \sum_{\omega_y > 0,\ \text{escape}} \omega_y / \sum_{\omega_y > 0}\omega_y$;
enclosure $e$ is the fraction of all rays that hit. Drip points: the first
two upward rays ($\omega_y > 0.3$) that hit a downward-facing face
($n = -\hat y$) of a hard material ($\alpha < 0.08$) within 12 m.

The estimate is smoothed with $1 - e^{-0.1/0.5}$ per update (half a
second).

## 5. Reverb: slots and sends

Four feedback delay networks run at fixed decay times
$T_s \in \{0.3, 0.8, 1.8, 4\}$ s. Each has eight delay lines of
$M_j \in \{1433, 1601, 1867, 2053, 2251, 2399, 2617, 2797\}$ samples (at 48
kHz, scaled with the rate), a Householder feedback matrix
$I - \tfrac{2}{8}\mathbf{1}\mathbf{1}^\top$, a one-pole damping filter in
each loop, and line gains (J. O. Smith, *Physical Audio Signal
Processing*)

$$g_j = 10^{-3 M_j / (T_s f_s)},$$

normalised by $\sqrt{1 - \overline{g^2}}$ so every slot's tail carries
about the same energy. The estimate's $T_{60}$ falls between two slots
$T_a \le T \le T_b$ and weights them on a log scale:

$$x = \frac{\ln(T/T_a)}{\ln(T_b/T_a)}, \qquad w_a = 1 - x,\quad w_b = x,$$

ramped linearly over each audio block. The critical distance uses the
room constant $R = A/(1 - \bar\alpha)$ (Hopkins-Stryker; it drives
$d_c$ to infinity outdoors, where $\bar\alpha \to 1$):

$$d_c = \sqrt{\frac{R}{16\pi}}.$$

An emitter at distance $d$ sends to the reverb with amplitude

$$\sigma = \min\!\left(\frac{d}{d_c},\ 2\right)\, e\, w,$$

$w = 0.5$ the wetness. The reverberant-to-direct energy ratio of a diffuse
field is $(d/d_c)^2$; the factor $e$ (enclosure) accounts for the share of
directions that keep no energy in a partly open space (an engineering
choice, not a diffuse-field result; outdoors the send is 20-30 dB down,
in a closed room it is capped at +6 dB). Listener-centred emitters use
$d = 4$ m.

The music is not an emitter; its arithmetic is §10.

## 6. Occlusion, transmission and diffraction

Per emitter at $P$ with jitter radius $r = 2$ m, four points
$P_k = P + (u_1, u_2/2, u_3)\,r$ with $u$ hashed in $[-1, 1)$ from the
emitter and the update. A ray from $L$ to $P_k$ that hits before
$\lvert P_k - L\rvert - 1$ m is blocked (the last metre belongs to the
source: a canopy's own leaves). The open fraction is $f$. For a blocked
ray with first hit $t_f$ and a ray from $P_k$ back to $L$ first hitting
at $t_b$, the wall is $\Delta = \lvert P_k - L\rvert - t_f - t_b$ thick
(clamped to $[1/16, 8]$ m) and passes

$$\tau_k = \tau(m)^{\Delta}.$$

$\bar\tau$ is the mean over the blocked rays and the direct gain

$$G = f + (1 - f)\,\bar\tau.$$

When $f = 0$, detour points around the first blocking hit $H$ are probed
(1, 2, 4 and 8 m above, 2 m to either side); the first visible from both
$L$ and $P$ is refined by 4 bisection steps towards $H$. With the detour
$\delta = \lvert L - Q\rvert + \lvert Q - P\rvert - \lvert L - P\rvert$, the Fresnel
number $N_F = 2\delta/\lambda$ at 500 Hz ($\lambda = 0.686$ m) and Maekawa's
barrier loss as commonly quoted

$$\Delta L = 10\log_{10}(3 + 20 N_F)\ \mathrm{dB}, \qquad g_d = 10^{-\Delta L/20},$$

the gain is $G = \max(\bar\tau, g_d)$ from the mid band. The low-pass
cutoff is log-interpolated by the amplitude that reaches the listener in
the treble: with the open fraction $f$ and the blocked rays' high-band
transmission $\bar\tau_h$ (the same thickness rule on the high value of
the material), $G_h = f + (1 - f)\bar\tau_h$ and

$$f_c = 600\,\Big(\frac{20000}{600}\Big)^{\sqrt{G_h}}\ \mathrm{Hz},$$

so a wall that holds back the treble sounds duller at the same
loudness; the low band is carried in the data but nothing reads it. At least $2000\sqrt{g_d}$ Hz when diffracted. A third of the emitters
(round robin) are traced per update.

## 7. Events

An event at distance $d$ plays at amplitude $a\,\gamma\,\sqrt{g(d)}$
($a$ the event's own gain, $\gamma$ the sound reference's `gain`); one ray
to it, if blocked, multiplies by $\max(\tau_{mid}(m), 0.08)$ and sets the cutoff
of §6 for $f = 0$ and $\tau_{high}(m)$. Footsteps: see §7a. Impacts: gain $\mathrm{clamp}((v-0.5)/6,
0.05, 1.5)$ for approach speed $v$ (reported above 1 m/s), at most one
per object per 0.15 s. Digs and places: $0.4 + 0.3\min(\ln V / 10, 1)$ for
$V$ voxels of the edit's bounds. Breaks: size $\mathrm{clamp}(\ln n / 8,
0.2, 2)$ for $n$ broken voxels. Tool sounds: gain 1 at the destroy's origin,
once per destroy (a drill's repeats each play one).

### 7a. Footsteps

`footsteps.rs`, constants `[footsteps]` in `sounds.toml`. The body's own
horizontal speed $v$ (from the player's velocity, so a wall, a push or a
stair makes no step) is smoothed, $\bar v \leftarrow \bar v + (v - \bar v)(1
- e^{-\Delta t/\tau})$, $\tau = 0.12$ s. Walking (above 0.4 m/s) advances a
phase $\phi \mathrel{+}= \Delta t\,f(\bar v)$ with the cadence
$f = \min(1.5 + 0.3\bar v,\ 3.5)$ steps per second; a foot lands each time
$\phi$ passes 1, alternating feet, and a walk starts at $\phi = 0.5$ so the
first foot lands within half an interval. The stride is $\bar v / f$:
0.7 m at a stroll, 1.6 m at the walker's 4.5 m/s, 2.6 m sprinting. Standing for
0.2 s ends the walk; a shorter pause keeps the beat. Leaving the ground
accumulates air time and the fastest fall speed $w$; touching down after
at least 0.18 s in the air with $w \ge 3$ m/s is a landing (a footfall
that restarts the phase), otherwise nothing (stairs, kerbs).

Level, with $u = \mathrm{smoothstep}((\bar v - 0.4)/(8 - 0.4))$: walking
$g_{dB} = -13 + 12u$, a landing $-6 + 9\,\mathrm{clamp}((w-3)/9)$, each
$\pm 0.6$ dB by foot, converted to linear. Tone: a 2-pole low-pass at
$3200 + 4300\,u$ Hz (7.5 kHz for a landing), then a 4 ms smoothstep
fade-in, and a cap of 0.45 s with a raised-cosine fade over the last
0.12 s (the voice's `TONE`, `ATTACK` and `TAIL` parameters; the set's own
`lowpass_hz` applies too, the lower of the two wins). The sound is the
material's `footstep` of the voxel majority under five probes (centre
counting twice, 0.18 m around it, each the first non-foliage voxel within
4 voxels down; foliage-only ground, a leaf canopy, sounds as that
foliage).

The event synth (`voices/event.rs`) for hardness $h$: a noise burst
through a band-pass at $400 + 2600h$ Hz (steps), a thump at $70 + 50h$ Hz
weighted by $1-h$, grains of 2-6 ms for grit; crumbles spread
$6 + 30\min(s,1.5)$ grains over $0.25 + 0.5\min(s,2)$ s; explosions a
40 Hz boom, a low-pass roar whose cutoff falls as $2500e^{-3t} + 90$ Hz,
and 48 debris grains.

## 8. Samples: picks, variation, loops

A sample event's level is the event level of §7 times the set's gain and
a jitter:

$$a_s = a\,\gamma\,\sqrt{g(d)}\;10^{\mathrm{gain\_db}/20}\;10^{J\,(2u_1-1)/20},$$

$J$ the set's `gain_jitter_db`, $u_1 \in [0,1)$ hashed from the play
count. The pitch is $p = 1 + j\,(2u_2 - 1)$ for `pitch_jitter` $j$; the
file is read at $r_f / r_o \cdot p$ frames per output frame ($r_f$ the
file's rate, $r_o$ the mixer's) with linear interpolation, and the voice
is held for the file's length over $p$. Picks among $n$ files with the
hash $u_3$: `random` $k = \lfloor u_3 n \rfloor$; `shuffle` draws among
the $n - 1$ files other than the last, $k' = \lfloor u_3 (n-1) \rfloor$,
$k = k' + [k' \ge k_{last}]$; `round_robin` $k = k_{last} + 1 \bmod n$;
`strength` $k = \mathrm{clamp}(\mathrm{round}(s\,(n-1)) + \delta, 0, n-1)$
with $\delta = -1, 0, +1$ for $u_3$ below 0.25, between, above 0.75, and
the strength $s$ per event:

| Event | $s$ |
|---|---|
| footstep | its gain, §7a |
| dig, place | $\min(\ln V/10, 1)$ |
| break | $\mathrm{clamp}(\ln n/8, 0.2, 2)/2$ |
| impact | $\mathrm{clamp}((v - 0.5)/6, 0.05, 1.5)/1.5$ |
| splash | size/2 |
| gust | $\mathrm{clamp}(u/12, 0.2, 1.5)/1.5$ |
| custom | its gain, clamped to $[0, 1]$ |

**Loops.** A lane plays file $f$ from its position $x$ (source frames)
and, when $x \ge L_f - X$ with $X = \min(c\,r_f, L_f/3)$ for
`crossfade_s` $c$, starts the next file at 0; over the next $X$ frames
($t$ from 0 to 1) the output is

$$y = y_{cur}\cos\frac{\pi t}{2} + y_{next}\sin\frac{\pi t}{2}$$

(equal power: uncorrelated material keeps its energy through the
handover). With `pick = "layers"` lane $k$ of $n$ plays its own file and
weighs it by

$$w_k = \sqrt{\max\!\left(0,\ 1 - \left|\,x_p - k\,\right|\right)},\qquad x_p = \mathrm{clamp}\!\left(\frac{P - P_0}{P_1 - P_0}, 0, 1\right)(n-1),$$

$P$ the layer parameter `layer_param`, $[P_0, P_1]$ the `layer_range`
($\sum_k w_k^2 = 1$: equal power between neighbours), smoothed with a
0.3 s time constant. Each emitter seeds its first file, its start offset (up to 90 % of the
file) and its pitch $1 + j\,(2u - 1)$ from its emitter seed.

**Calibration.** Files normalised to one loudness do not sit at their
procedural voice's level, since each procedural voice carries its own level
and the layer drives a sample loop by its level alone. A set's `gain_db`
is the difference that matches the two, so the mix keeps its balance with
or without the files. One way to measure it:

- beds: $\mathrm{gain\_db} = R_{proc} - R_{samp}$, $R$ the median 50 ms
  RMS (so drips and other events do not count) of a render of the category
  alone (`LITHIUM_AUDIO_SOLO`, `--audio-render`) at a camera where it
  sounds, with `--audio-samples off` and on;
- events: $\mathrm{gain\_db} = \bar P_{proc} - \bar P_{samp}$, $P$ the
  loudest 50 ms RMS of the whole play rung out, averaged over several
  plays at 1.5 m in an empty world. A hard hit's recording can reach the
  limiter's -1 dBFS ceiling before it reaches the procedural burst's level
  (its crest factor is higher), so more gain only flattens it.

## 9. Tests

| Test | Checks |
|---|---|
| `aggregation::a_leaf_block_is_one_emitter_in_its_quadrant` | a 2 m leaf block on the NE diagonal: NE emitter within 0.5 m of it, other quadrants below 2 % of its energy; at 20 m under half the energy at 10 m |
| `aggregation::two_clusters_are_two_emitters` | symmetric blocks NE and SW: equal energies within 5 % |
| `aggregation::a_moving_listener_moves_emitters_smoothly` | 160 steps of 10 cm through both clusters: no sounding emitter moves more than 0.5 m in a frame |
| `aggregation::edits_patch_the_map` | carving the block silences it; placing it back restores it |
| `aggregation::many_edits_in_one_frame_patch_the_map_as_a_fresh_count` | 60 overlapping edits in one frame (bricks written twice, over bricks written that frame): the patched map is a fresh count's |
| `acoustics::a_closed_cube_has_the_mean_free_path_and_eyring_decay` | 8 m cube, $\alpha = 0.25$, 8 updates: $\ell$ within 10 % of $2L/3$, $T_{60}$ within 15 % of Eyring; bare stone above 3 s |
| `acoustics::an_open_meadow_is_open_and_dry` | $o > 0.9$, $0.4 < e < 0.6$, send at 10 m below 0.15 |
| `acoustics::a_cave_is_enclosed` | a closed tunnel: $e > 0.9$, $o < 0.05$, drip points found |
| `acoustics::a_wall_blocks_and_transmits` | 1 m stone wall: $f = 0$, $\bar\tau$ within 30 % of $\tau^{1\,m}$ |
| `acoustics::a_wall_with_a_gap_is_partial` | a 0.5 m gap, 16 jittered updates: $0.1 < f < 0.9$ |
| `acoustics::diffraction_over_a_wall_follows_maekawa` | 3 m wall halfway along 10 m: loss within 1 dB of $10\log_{10}(3+20N_F)$ over the edge |
| `footsteps::*` | the cadence rises with speed and caps; feet alternate at the beat; a pause keeps it and a stand restarts it; a stair is not a landing and a fall is; level and tone rise with speed; the `[footsteps]` table round-trips and refuses unknown keys |
| `music::playlist::*` | silence, a track, a gap, another; never the same track twice unless it is the only one; weights bias the pick; the fade rises, holds and falls and shrinks to fit a short track; a track that fails is skipped; no tracks, no cues |
| `music::environment::*` | open air leaves the music alone; a ringing cave echoes, dulls and wets it and a dead closet much less; the cave fades in over seconds and out slower; water burbles (the cutoff and level move); a gale is patchy and a breeze is not; shelter keeps it whole; deterministic |
| `music::drift::*`, `music::config::*` | swells and balance stay in range; no swell plays at the track's level; `music.toml` round-trips, refuses unknown keys and nonsense |
| `music` (integration) | the backend plays once and pans; a pack's track follows a silence, fades and comes again; a broken track is skipped; muting silences without stopping the clock; no tracks no service |
| `acoustics::a_wall_that_passes_treble_badly_sounds_duller_at_the_same_loudness` | the same mid transmission with a poor treble band gives the same gain and a much lower cutoff |
| `shaping::*` | the event voice's tone low-pass dulls a step, its attack removes the start edge, its tail cap ends it faded |
| `events::*` | dig, place and no sound digging air; 3 to 6 footsteps over 5 m at 3 m/s, none standing or pushing against a wall (the feet move, the body does not), one landing after a fall, the ground as the larger share under the foot; a falling stone's impact and splash; a pickaxe strike plays one tool sound more than its breaks when the engine knows the tools (at construction or through `set_tools`) |
| `presentation::state_hashes_are_equal_with_audio_on_and_off` | 600 ticks of a burning copse: hashes every 100 ticks and save bytes equal |
| `report::the_report_is_reproducible` | report bytes equal across runs |
| `no_alloc::rendering_the_mix_does_not_allocate` | the full mix with explosions and splashes rendered under `assert_no_alloc`, with a looping sample set (a generated tone) playing |
| `extension::a_game_category_with_its_own_layer_and_voice_sounds` | id 1000, its own layer and voice sound; a removed built-in is gone |
| `mixer::reverb::tests` | slot weights; each slot's measured T30-extrapolated decay within 25 % of its $T_s$ |
| `voices::tests::every_voice_sounds_and_stays_bounded` | every registered voice silent at level 0, audible and bounded at level 1 |
| `samples::tests` | CC0 / CC BY accepted, NC refused, missing entries refused; a missing and a broken file fail once and are remembered; interpolation |
| `sample_set::tests` | shuffle never repeats and reaches every file; round robin cycles; strength picks the softest and loudest; malformed sets refused |
| `voices::sample_loop::tests` | a loop runs through its files without a gap and every file is heard; layers follow their parameter |
| `table::tests::sample_references_round_trip_and_are_checked` | sets and references round-trip through TOML; stripping and laying over samples; a missing set, an empty sound and an empty set refused |
| `samples::a_played_file_comes_out_of_the_mixer_as_itself` | a generated chirp played as an event correlates above 0.9 with the capture (resampled 44.1 to 48 kHz) |
| `samples::a_missing_file_falls_back_to_the_procedural_voice`, `samples_off_plays_only_procedural_voices` | no sample plays, the procedural knock does |
| `samples::a_looping_set_is_placed_like_any_emitter` | a looping set on a glow block 6 m east and west: the stereo balance flips |

## 10. Music

`music/`, constants in `music.toml`. **Playlist.** Silence $s_0$, then a
track picked with probability $w_i / \sum w_j$ over the tracks that play
and are not the last one (all of them if only one plays), played for its
length $L$, then a gap drawn uniformly in `gap_s`. The fade gain with
$r(x, F) = \tfrac12(1 - \cos(\pi\,\mathrm{clamp}(x/F, 0, 1)))$ is
$r(t, F_{in})\,r(L - t, F_{out})$, the two fades scaled by
$L/(F_{in} + F_{out})$ when they do not fit. **Level**, in dB:
$20\log_{10} \text{fade} + \text{swell} + g_{track} + m + g_{env}$, the swell
being the raised cosine below (0 with `swell = false`), $m$ the user's
`music_db`; muted is $-80$ dB. The swell, over a span of random length
$L_s \in$ `swell_s`, is the amplitude
$a(t) = a_0 + (a_1 - a_0)\,\tfrac12\bigl(1 - \cos(2\pi t / L_s)\bigr)$ between
$a_0 = 10^{\text{floor}/20}$ and $a_1 = 10^{\text{peak}/20}$; the balance
glides ($\tau = 4$ s) to a target drawn in $\pm$`pan_reach` every
8 to 20 s.

**Place.** With $\rho = \mathrm{smoothstep}(0.5, 2.5, T_{60})$ the cave
target is $c = \mathrm{smoothstep}(0.5, 0.9, e)\,(0.4 + 0.6\rho)$ for enclosure $e$
(0 under water; open ground encloses a little and must not count),
the water target 1 under water, the wind target
$\omega = \mathrm{smoothstep}(u_0, u_1, u)(0.5 + 0.5\,g)\,o$ for wind
speed $u$, gust wave $g$ and sky openness $o$; each glides with a time
constant (cave 1.2 s in and 2 s out, water 0.35 s, wind 1 s). Then
cutoff $f = \min\bigl(20000\,(f_{cave}/20000)^{c},\;
20000\,(f_w\,(1 + 0.4 b(t))/20000)^{w}\bigr)$ Hz with the burble
$b = 0.6\sin(2\pi\nu t) + 0.4\sin(2\pi\,2.7\nu t + 1.3)$, send
$\sigma_0 + (\sigma_1 - \sigma_0)c$, echo mix $c\cdot$`echo_mix`, and the
gain $g_{env} = w\,(G_w + B\sin\theta) - \omega\,(D\,\delta + G\,g)$ with the
tremolo phase $\theta = 2\pi(5.5\nu t + \ldots)$, the patch
$\delta = \mathrm{smoothstep}(\vartheta, \vartheta + 0.2, n(t))$ where
$n$ is smooth value noise at `patch_hz` cells a second and
$\vartheta = 0.85 - 0.5\omega$ (a stronger wind lowers the threshold, so
more of the noise dips), $D$ = `patch_db`, $G$ = `gust_db`. In a patch
the cutoff is also scaled by $1 - 0.5\,\delta\,\omega$.

## 11. Constants

| Constant | Value | Where |
|---|---|---|
| sound map reach | 48 m (the default category radius) | `category::DEFAULT_RADIUS_M` |
| chunks counted per frame | 24 | `soundmap::JOBS_PER_FRAME` |
| $D_0$ | 4 m | `aggregate::D0_M` |
| hero reach, hysteresis | 24 m, 1.5 | `aggregate` |
| listener rays, range | 64, 64 m | `acoustics` |
| occlusion rays, detour probes, refinement | 4, 6, 4 | `acoustics` |
| acoustics rate, room smoothing | 10 Hz, 0.5 s | `settings`, `engine` |
| reverb slots | 0.3, 0.8, 1.8, 4 s | `mixer::reverb::SLOT_T60` |
| wetness, send cap | 0.5, +6 dB | `engine` |
| panning strength | 0.7 | `settings` |
| music swell, peak, floor | 30-90 s, -6 dB, -40 dB | `music.toml` |
| music balance reach, hold, glide | 0.6, 8-20 s, 4 s | `music.toml`, `music::drift` |
| music first delay, gap, fades | 8 s, 30-90 s, 6 s / 8 s | `music.toml` |
| music cave cutoff, send, echo | 2400 Hz, 0.25 to 1.6, 0.42 s / -8 dB / 0.3 | `music.toml` `[environment]` |
| music water cutoff, gain, burble | 520 Hz, -5 dB, 0.8 Hz / 2.5 dB | `music.toml` `[environment]` |
| music wind range, patches | 5 to 14 m/s, 1.3 /s, -12 dB, gust -2.5 dB | `music.toml` `[environment]` |
| limiter ceiling | -1 dBFS | `mixer::limiter::CEILING` |
| event voices | 16 | `settings` |
| impact threshold | 1 m/s | `lithium_core::object::physics::IMPACT_SPEED` |
| silent track pause | after 0.5 s | `engine::QUIET_PAUSE_S` |
| sample log (`recent_samples`) | 64 plays | `engine_events::SAMPLE_LOG` |
| event sample fade-out | 3 ms | `voices::event` |
| layers per set, at most | 8 | `sample_set::MAX_LAYERS` |
| default crossfade | 1.5 s | `sample_set` |

## Read next

[audio.md](audio.md); [wind-math.md](wind-math.md) for $N_g$ and the
field; [water-math.md](water-math.md) for flux and foam.
