# The held view: maths

*High level: [view-model.md](view-model.md).*

## Notation

| Symbol | Meaning |
|---|---|
| view space | metres from the eye; $x$ right, $y$ up, $z$ forward (the held view's own frame, not the world's) |
| $g$ | a point of a model's grid, in voxels from its corner |
| $s$ | the model's voxel edge in view space, metres (`voxel_m`) |
| $c$ | the model's pivot (grip), grid voxels |
| $P = (o, r)$ | a pose: offset $o$ (m) and rotation $r = (r_x, r_y, r_z)$ (degrees: pitch, yaw, roll) |
| $u$ | an animation's normalised time, $0 \le u \le 1$ |
| $\phi$ | vertical field of view of the held view (`fov_deg`), $a$ the output's aspect |

## 1. Grid to view

A posed model's grid point $g$ is at

$$ v(g) = o + R(r)\, s\,(g - c), \qquad R(r) = R_y(r_y)\, R_x(r_x)\, R_z(r_z) $$

(`ViewModelSet::grid_to_view`): the pivot lands on the offset and the
model turns about it. $R_x$ with positive $r_x$ takes $+y$ towards $+z$
(the top tips away), $R_z$ with positive $r_z$ takes $+y$ towards $-x$
(the top tips left), $R_y$ with positive $r_y$ takes $+z$ towards $+x$.
Tests: `the_grid_transform_holds_the_pivot_at_the_offset`,
`poses_add_and_turn`.

## 2. Sampling an animation

An animation is keys $(u_k, P_k)$ with $u_0 = 0 < u_1 < \dots < u_n = 1$.
At $u$ in $[u_k, u_{k+1}]$, with $t = (u - u_k)/(u_{k+1} - u_k)$, each
component of the pose is the uniform Catmull-Rom spline

$$ p(t) = \tfrac12\left[2p_1 + (p_2 - p_0)t + (2p_0 - 5p_1 + 4p_2 - p_3)t^2 + (3p_1 - p_0 - 3p_2 + p_3)t^3\right] $$

through $p_1 = P_k$ and $p_2 = P_{k+1}$ with neighbours $p_0 = P_{k-1}$,
$p_3 = P_{k+2}$ (`Animation::sample`). It passes through every key with
a continuous first derivative. An animation played once clamps $u$ to
$[0, 1]$ and repeats its end keys as the missing neighbours; a looping
one wraps $u$ and takes its neighbours across the seam, skipping the
last key (the same instant as the first). Rotations are interpolated as
angles, then turned into one rotation (§1): the held view's angles stay
within a few tens of degrees of rest, where that is indistinguishable
from a quaternion curve. Tests: `samples_pass_through_the_keys`,
`once_clamps_and_a_loop_wraps`, `the_curve_is_smooth_between_keys`.

## 3. A held model's pose

With the hand's rest pose $H$, the binding's own $B$, the idle and walk
loops $I$, $W$, the swing and equip $S$, $E$:

$$ P = H + B + I\!\left(\frac{\tau}{T_I}\right) + w\, W\!\left(\frac{d}{L}\right) + S\!\left(\frac{a_S}{T_S}\right) + E\!\left(\frac{a_E}{T_E}\right) $$

component by component (`ViewModelSet::pose`): $\tau$ the presentation
clock, $d$ the metres walked, $L$ `stride_m`, $T$ each animation's
seconds, $a$ the seconds since the swing or equip started (a term is
left out when it is not playing or the binding has no animation for
it). The walk weight $w$ eases towards $\min(v / v_{full}, 1)$ for the
horizontal speed $v$ (0 while flying) at rate $8\,\mathrm{s}^{-1}$:
$w \leftarrow w + (w^* - w)(1 - e^{-8\Delta t})$. A frame that moves the
eye more than 2 m (a teleport) is not walked. Swing and equip end when
$a \ge T$. Tests: `a_swing_moves_the_held_model_and_ends`,
`a_press_swings_and_a_new_item_equips`, `walking_bobs_and_standing_does_not`.

## 4. The screen rectangle and the grid walk

Per draw the CPU projects the grid's eight corners
$v = (v_x, v_y, v_z)$ to NDC $(v_x / (v_z \tan\frac{\phi}{2} a),\ v_y / (v_z \tan\frac{\phi}{2}))$,
takes their bounds, widens them by two pixels and clamps them to the
screen (`screen_rect`; a corner nearer than 2 cm makes it the whole
screen). The vertex shader draws that rectangle as two triangles.

A fragment at pixel $q$ (four samples at the rotated-grid offsets
$(\pm\frac18, \pm\frac38)$, $(\pm\frac38, \pm\frac18)$) takes the view
ray $\hat d = \mathrm{normalize}(n_x \tan\frac{\phi}{2} a,\ n_y \tan\frac{\phi}{2},\ 1)$
from the eye and, per draw, maps it into the grid with $M = v^{-1}$:
origin $M\,0$, direction $M \hat d$ (not normalised, so the ray
parameter stays in view metres and hits of two draws compare). A slab
test against $[0, \text{size}]$ gives the entry $t_0$; from the cell at
$t_0$ an Amanatides-Woo walk steps along the axis of the smallest
boundary distance until a filled voxel, the exit, or a nearer hit of an
earlier draw. A ray crosses at most $s_x + s_y + s_z$ cells, so the walk
is bounded by $3 \cdot 64$ steps (`VIEW_MODEL_MAX_EDGE`). The face's
normal is the stepped axis against the step's sign, turned into the
world by the draw's axes.

## 5. Lighting

For albedo $\rho$ (with the world's per-voxel variation,
$\rho\,(1 + 0.16\,\nu\,(h - \frac12))$ for a hash $h$ of the cell and the
material's variation scale $\nu$), world normal $n$, sun direction
$\ell$ and colour $L_\odot$ (`sun_color · sun_intensity`), sun
visibility $V$ and sky openness $O$:

$$ L = \rho\left[L_\odot V \max(n\cdot\ell, 0) + O\, A_{sky}(n) + O\, L_\odot \max(\ell_y, 0)\, 0.25 + L_t \frac{\min(A_t / r^2,\ 2\pi)}{\pi}\max(n\cdot\hat t, 0)\right] + g\, L_e $$

$A_{sky}$ is the sky's ambient cube (`sky_ambient`, as the particles
use), the third term the ground's bounce (albedo 0.25, as `spray.wgsl`),
the fourth the held torch as a glowing surface of area $A_t$ (the held
light's edge squared) at distance $r$ in direction $\hat t$, radiance
$L_t$ (the flame material's emission), and $g L_e$ the model's own
emission by the draw's glow. $V$ is one CPU ray from the camera along
the key light, 96 m, eased at $6\,\mathrm{s}^{-1}$; $O$ is the fog's
camera sky probe (`CameraSky`). The display colour is
`tonemap_graded`$(L \cdot e)$ with the frame's exposure $e$ (auto or
manual, times the compensation) and grade, plus a fill of $0.035\,\rho$
in display units so a tool stays readable in the dark, sRGB-encoded
when the target is not an sRGB format, averaged over the samples that
hit and blended premultiplied with coverage $k/4$.

## Constants

| Constant | Value | Where |
|---|---|---|
| `MAX_VIEW_MODEL_DRAWS` / `VIEW_MODEL_MAX_DRAWS` | 2 | `lithium_render::view_model`, `common.wgsl` |
| `MAX_MODEL_EDGE` / `VIEW_MODEL_MAX_EDGE` | 64 voxels | `lithium_core::viewmodel`, `common.wgsl` |
| `VM_SAMPLES` | 4 | `view_model.wgsl` |
| `VM_FILL` | 0.035 | `view_model.wgsl` |
| sun probe | 96 m, eased 6/s | `passes/view_model.rs` |
| walk ease | 8/s; jumps over 2 m ignored | `lithium-app/src/view_model.rs` |

## Tests

Core (`cargo test -p lithium-core viewmodel`): animation sampling,
clamping, wrapping, smoothness, refusals; boxes, carving, the linear
index; the file's defaults, overrides and refusals; palette checks;
poses and the grid transform. Render (`cargo test -p lithium-render
view_model`): packing, rectangles, the uniform; the shader through
naga's validator (`embedded_shaders_parse_with_naga`). App
(`cargo test -p lithium-app view_model`): off offscreen unless asked,
which hand shows what, the hands' place on screen, swing per press,
equip on change, the walk weight, the pose flag, the shapes' colours.
None needs a GPU; none checks a rendered frame.
