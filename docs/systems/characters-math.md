# Characters: the maths

The player's walker, the camera that follows it, its digest and its
save, behind [characters.md](characters.md).

## Contents

1. [The walker](#1-the-walker)
2. [The camera from the player](#2-the-camera-from-the-player)
3. [Quantisation and hashing](#3-quantisation-and-hashing)
4. [Saves](#4-saves)
5. [Costs](#5-costs)
6. [Tests](#6-tests)

## Notation

$s = 1/16$ m is the level 0 voxel. $\Delta t = 1/120$ s is the physics
step. $\mathbf{p}$ positions in metres.

## 1. The walker

Per physics step $\Delta t = 1/120$ s with input axes $f, r \in
\{-1, 0, 1\}$ and look yaw $\psi$: the wish direction is
$\mathbf{w} = f\,(-\sin\psi, 0, -\cos\psi) + r\,R_y(\psi)\,\hat x$,
normalised if longer than 1, and the horizontal velocity is
$\mathbf{v}_{xz} = v\,\mathbf{w}$ with $v$ the walking (or, in a
liquid, swimming) speed times the sprint factor when Shift is held:
horizontal motion follows the input at once. Vertically, on land: a
jump sets $v_y = v_J$ when grounded, then
$v_y \leftarrow \max(v_y - g\Delta t, -v_{\max})$. In a liquid (the
chest point $\mathbf q$, $0.35\,H$ above the feet, is in a liquid: its
voxel flows or holds moving water the flow sampler knows; under the
sea's waves, $16 q_y < S$, the drawn surface of
[water-math.md](water-math.md),
and the voxel lowered to the column's top water voxel holds liquid):
$$
v_y \leftarrow v_y + (u + c_y - v_y)\,(1 - e^{-\Delta t/\tau_w}),\qquad
u = \begin{cases} +v_s & \text{Space} \\ -v_s & \text{Ctrl} \\ -v_{\text{sink}} & \text{otherwise}\end{cases}
$$
($v_s = 2.5$ m/s, $v_{\text{sink}} = 0.4$ m/s, $\tau_w = 0.25$ s): the
drag of the water with buoyancy just short of floating. The water
carries a swimmer by $\mathbf c$ (`PlayerState::water`, saved and
hashed), each step
$$
\mathbf c \leftarrow \mathbf c + (\mathbf c^* - \mathbf c)\,(1 - e^{-\Delta t/\tau_w}),\qquad
\mathbf c^* = k\,\big(\mathbf u_f(\mathbf q) + e^{-k_p \max(S - 16 q_y,\,0)/16}\,P\,\mathbf o\big)
$$
in a liquid and $\mathbf c^* = 0$ out of it ($\mathbf c = 0$ at once
on dry ground): $\mathbf u_f$ the world's flow, $\mathbf o$ the waves'
orbital velocity at the surface over $\mathbf q$ (0 without waves),
$P = \operatorname{diag}(p, 1, p)$ with $p$ the sea's `push`, $k_p$
the wavenumber of the sea's longest peak (`Sea::depth_fade`) and $k$
`water_carry` (1). Its horizontal part adds to $\mathbf v_{xz}$. The move
$\Delta\mathbf{p} = (\mathbf{v}_{xz}, v_y)\Delta t$ is swept
(`sweep_aabb`, x then z then y) with a step height of
$\lfloor S/s \rfloor$ voxels while grounded or swimming, then the
snap-down sweep on slopes; a blocked vertical move zeroes $v_y$. Pushed objects
take $J = \min(m(v - v_{\text{surf}}),\, F\Delta t)$ along the blocked
axis per step. Standing on objects, the player's weight
$m_p \cdot 9.81\,\text{m/s}^2 \cdot \Delta t$ and its gait push
$F_s \sin(2\pi f_s t)\,\Delta t$ across the walking direction are shared
by the floor contacts on objects. Flight is
$\Delta\mathbf{p} = v_f\,\widehat{f\hat\ell + r\hat r + (u - d)\hat y}\,\Delta t$
with $\hat\ell$ the look direction, clamped to the world's edge. The
heading is $\psi + \pi$ (the transform's $+z$ front, the camera's $-z$).

### 1.1 The glider

The wing from `[glider]`: with $C_{L,\max} = 1.4$, stall speed $v_s$,
best glide speed $v_b$ and glide ratio $E$,
$$
C_{L,b} = C_{L,\max}\left(\frac{v_s}{v_b}\right)^2,\quad
C_{D0} = \frac{C_{L,b}}{2E},\quad
k = \frac{C_{D0}}{C_{L,b}^2},\quad
a_u = \frac{g}{v_b^2\,C_{L,b}}
$$
so the best glide ($C_L/C_D$ largest) is at $C_{L,b}$ with ratio $E$,
lift equals weight there at $v_b$, and at $C_{L,\max}$ at $v_s$
($a_u = \rho S / 2m$ folds the air, the area and the mass into one
number). The lift coefficient is linear,
$C_L = C_{L,\max}\,\alpha/\alpha_s$, to the stall angle $\alpha_s$,
then blends (smoothstep over 8 degrees) to a flat plate's
$0.9\sin 2\alpha$; $C_D = C_{D0} + kC_L^2 + 1.2\,\sigma\sin^2\alpha +
0.6\sin^2\beta$ with $\sigma$ the blend and $\beta$ the sideslip.
Straight down at zero lift the dive ends where $a_u C_{D0} v^2 = g$:
$v = v_b\sqrt{2E} \approx 80$ m/s for 18 m/s at 10:1.

Per step, with the relative wind $\mathbf{a} = \mathbf{v} - \mathbf{w}$
(the world's wind at the chest), the attitude's nose $\hat n$, back
$\hat u$ and right $\hat r$: $\alpha = \operatorname{atan2}(-\mathbf{a}\cdot\hat u,
\mathbf{a}\cdot\hat n)$ and
$$
\dot{\mathbf{v}} = -g\,\hat y + a_u|\mathbf{a}|^2\left(C_L\,\hat l - C_D\,\hat a\right)
+ a_B\operatorname{clamp}\!\left(\frac{v_T - \mathbf{a}\cdot\hat n}{10}, 0, 1\right)\hat n\ [\text{Shift held}],\qquad
\hat l = \widehat{\hat u - (\hat u\cdot\hat a)\hat a}
$$
(semi-implicit Euler, at most 150 m/s). The body rates chase
$$
\boldsymbol{\omega}^* = \operatorname{clamp}\!\left(\frac{|\mathbf{a}|}{v_b}, 0.2, 1.3\right)
\big(\operatorname{clamp}(10(\alpha^* - \alpha), \pm 2),\ \omega_{\text{rudder}} - 6\beta,\ \omega_{\text{roll}}\big)
$$
by $\boldsymbol\omega \leftarrow \boldsymbol\omega + (\boldsymbol\omega^* -
\boldsymbol\omega)(1 - e^{-\Delta t/\tau_c})$ and turn the attitude,
$q \leftarrow q \exp(\boldsymbol\omega\Delta t)$. A pitch command
$c \in [-1, 1]$ sets $\alpha^* = \alpha_b + c(\alpha_s + 4° - \alpha_b)$
pulling, $\alpha_b + c(\alpha_b + 8°)$ pushing ($\alpha_b$ the best
glide's angle, hands off). The aim steering banks to
$\phi^* = \operatorname{clamp}(1.1\,\Delta\psi, \pm\phi_{\max})$
($\Delta\psi$ the heading to the aim, A / D add 20 degrees), rolls at
$6(\phi^* - \phi)$ and pitches $c = 2.5(\theta_{\text{aim}} - \theta)$.
In a bank $\phi$ the lift's horizontal part turns the path at about
$g\tan\phi/v$ (1.1 rad/s at 45 degrees and 18 m/s) and the
weathercock term brings the nose round.

## 2. The camera from the player

The pacer keeps $\alpha \in [0, 1)$ of a step unconverted after a
frame's steps; the feet drawn are
$\mathbf{p}_{\text{draw}} = \mathbf{p}_{n-1} + \alpha(\mathbf{p}_n -
\mathbf{p}_{n-1})$ (one step behind, never judder), and the eye is
$(p_x, y, p_z)$ of $\mathbf{p}_{\text{draw}}$ with the rest height
$y^* = p_y + h_e$. While walking on the ground the height eases towards
it each frame of $\Delta t_f$ seconds,
$y \leftarrow \operatorname{clamp}\big(y + (y^* - y)(1 - e^{-\Delta t_f/\tau}),\ y^* - S,\ y^* + S\big)$,
with $\tau$ the step smoothing (0.1 s default, $\tau = 0$ snaps) and
$S$ the step height `step_m` (0.5 m), so the eye is never more than one
step behind; airborne, swimming or flying $y = y^*$. A step of
height $h$ leaves the eye $h e^{-t/\tau}$ behind after $t$ seconds:
5 % of it after $3\tau = 0.3$ s.

Gliding, the camera's orientation is the attitude slerped by $\alpha$
between the last two steps, as yaw, pitch and roll
($R_y R_x R_z$); with the aim steering the yaw and pitch are the aim's
and the roll is the attitude's bank $\operatorname{atan2}(\hat r_y, \hat u_y)$; plus a shake of
$s\cdot\min(|\mathbf{w}|/10, 1)\cdot
\operatorname{clamp}(|\mathbf{a}|/v_b, 0.5, 2)$ (sums of sines; $s$ =
`player.toml` `[glider] shake_rad`, the engine default 0.006 rad, the
default pack's 0.003; capped at a 10 m/s wind, so a stronger wind shakes
no more). The field of view scales by $1 + 0.15\operatorname{clamp}\big((|\mathbf{a}|
- v_b)/(60 - v_b), 0, 1\big)$, eased over 0.3 s; with the wings closed
the roll and the scale settle back over 0.3 s.

## 3. Quantisation and hashing

Per player in serial order, the digest takes the serial, the position at
$2^{-12}$ m (integers of $4096\,\mathbf{p}$), the heading at $2^{-16}$
rad, the input (axes, the keys, the mode, yaw and pitch at $2^{-16}$),
the body's mode, $v_y$ at $2^{-10}$ m/s and the ground, liquid and box
flags. The digest is
`World::entity_hash` (its low bit set), folded into `World::state_hash`
only when not 0, so a world without players hashes as before. The
interpolation origin $\mathbf{p}_{n-1}$ is saved but not hashed
(presentation). The spawn command carries the position at $2^{-12}$ m
and the yaw at $2^{-16}$ turns, so the authority and a replay start from
the same numbers.

## 4. Saves

The save section stores the same state unquantised (every `f32`/`f64` as
its bit pattern) plus the digest $h$ the last step left in
`World::entity_hash`. A load restores $h$ verbatim rather than
recomputing it: a player spawned between steps joins the digest only at
the next step, so a digest of the loaded store would differ from the
saving world's for that one hash. Since every quantity that feeds a step
is restored bit for bit, the loaded world's step $n$ performs the same
float operations as the saving world's and the state hashes agree at
every later step.

## 5. Costs

Per player per physics step: one box sweep, plus a snap-down sweep on a
slope. The cost grows linearly with the players; `cost_of_one_and_33_players`
(ignored by default; `cargo test --release -p lithium-entity -- --ignored
--nocapture cost`) times one player and 33.

## 6. Tests

- Walker (`player/tests.rs`): fall and land, step up, stop at a wall, a
  sprint never passes a thin wall, diagonal slopes never stall, a far
  walk equals the walk at the origin to the bit, unloaded terrain holds
  the player, grass blades never lift it, a start inside terrain pushes
  it up, pushes, standing on an object; flight and swimming; a plank
  tips under the player's weight; the input payload round-trips and
  refuses junk.
- System (`system/player_tests.rs`): a recorded player (spawn plus seven
  inputs, walking, jumping and flying) replays to the same state hash at
  every one of 600 steps; a recorded glide from 20 m in a 6 m/s wind
  (opened while falling, a boost, the stick and the aim, a landing)
  replays the same; a save taken mid-walk loads and walks on with
  equal hashes, and a gliding player's state round-trips a section.
- Glider (`glider/tests.rs`): the wing's lift over drag is the glide
  ratio at the trim angle and the lift breaks past the stall; hands off
  every steering settles to about 10:1 near 18 m/s; nose down it dives
  to 65 to 90 m/s; pulled up it slows under the stall and drops; a bank
  (A / D, the stick) turns and the aim steers to its heading and levels
  out; holding the boost runs it up to near its top speed and no further; a tailwind carries it;
  in a world Space opens the wings only while falling, Space and Ctrl
  close them, it lands, glancing hits slide and hard ones close the
  wings, and closing in the air keeps the speed.
- Saves (`system/save_tests.rs`): a walking and a standing player saved
  part way (with a spawn queued) load into a fresh world and step on
  with equal hashes, and a replay of the log after the save agrees; an
  empty section loads to none; truncated, overlong and wrong-version
  sections are refused and change nothing.
- `player.toml` (`config.rs`) and the spawn payload (`command.rs`)
  round-trip and refuse junk; the app's eye trails a step by at most
  one step and settles at the eye (and snaps with smoothing 0);
  `lithium-sim`'s `replay_from_save` and the app's `players_ride_the_save`
  carry players through a save.
