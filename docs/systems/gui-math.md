# The in-game GUI: layout, scale and timing

High level: [gui.md](gui.md).

## 1. Points, pixels and scale

egui lays out in **points**; one point is `ppp` physical pixels, where
`ppp` (pixels per point) is the window's scale factor from winit (1 on a
plain 1080p desktop, 2 on a HiDPI/Retina display). Every size below is in
points, so the GUI has the same physical size on every display; the
surface is `W × H` pixels and the viewport rect is

$$ V = [0, W/\mathrm{ppp}] \times [0, H/\mathrm{ppp}] . $$

At 1920x1080 and `ppp = 1`, $V$ is 1920 × 1080 points; on a 2560x1600
Retina window at `ppp = 2` it is 1280 × 800 points.

## 2. The hotbar strip

Sizes are whole layout units $u = 4\,\text{scale}$ points
([gui.md "Layout rules"](gui.md#layout-rules)), with the theme's gap
$g$, inset $p$ (the outline rounded up to units) and control height
$c$. With $n = 9$ slots of side $s_0 = \lceil 44\,\text{scale} / u \rceil u$
a unit apart and the inset around them (`hud/hotbar.rs`, `slot_rects`),
the unscaled strip is

$$ w_0 = n s_0 + (n - 1) u + 2p, \qquad h_0 = s_0 + 2p . $$

A window narrower than the strip plus a gap on each side scales it
down, never up:

$$ k = \operatorname{clamp}\!\left(\frac{|V|_x - 2g}{w_0},\ 0.25,\ 1\right), \qquad s = k s_0 . $$

Under the strip is the keys' room $r = u + \lceil 1.25\,t_s / u \rceil u + g$
($t_s$ the small text size): a unit, the line of keys 1-9 (each centred
under its slot), a gap to the window's bottom. The strip's top left
corner and slot $i$'s ($0 \le i < n$) are

$$ P = \left(c_x - \tfrac{k w_0}{2},\ V_{\text{bottom}} - r - k h_0\right), \qquad
   S_i = P + k\,(p + i (s_0 + u),\ p), $$

with $c_x$ the viewport's centre. Inside a slot the swatch is inset by
$\min(p, s/4)$. The held item's name is a strip $c$ high, a gap above
the bar. The inventory reuses the same $S_i$ as widgets, so the bar
does not move when it opens; its panel's bottom is at
$P_y - 2g - c$ (room for the name) and its top at least a gap under
the window's top (the top line hides while it is open). The item grid
takes the height the panel's other rows, measured the frame before,
leave.

## 3. The top line and the performance block

The top line is one galley of 15 point text (times scale) centred at
$c_x$ in a strip $c$ high, a gap below the window's top, as wide as the
text plus $2(p + u)$ in units; the toast is the same strip a gap under
it. The performance block is anchored at its top right corner, (12, 44)
points in from the viewport's top right, 12 point monospace text over a
28 point sparkline, at least 180 points wide.

## 4. Fades

The toast and the held item's name use one opacity function of the time
$t$ since they appeared, a hold $T_h$ and a fade $T_f = 0.5$ s:

$$ \alpha(t) = \begin{cases} 1 & t \le T_h \\ 1 - \min\!\left(\frac{t - T_h}{T_f}, 1\right) & t > T_h \end{cases} $$

with $T_h = 3.5$ s for a toast and $2$ s for the item name. A status
message identical to the one shown does not restart it (the brush sets
the same refusal every frame while painting on an object).

## 5. The wheel

Wheel notches arrive as lines (a mouse) or pixels (a touchpad, 40
pixels a notch). The hotbar keeps the fraction: with $a$ the
accumulated steps, the selection moves by
$\operatorname{trunc}(a)$ slots (away from the player is the previous
slot) and $a$ keeps $a - \operatorname{trunc}(a)$; the
slot wraps modulo 9. With Alt the steps scale the brush radius by
$1.2^{\text{steps}}$ (or the break force).
Each wheel event is one input, `wheel_up` for positive steps and
`wheel_down` for negative, looked up in the bindings with the held
modifiers (`hotbar_prev` and `hotbar_next`, with Alt `tool_size_up` and
`tool_size_down`); the action takes $|\text{steps}|$, so fractions still
accumulate.

## 6. The performance numbers

- fps $= 1000 / \bar{t}$ with $\bar t$ the mean frame interval of the
  history (240 frames).
- p99: the history's intervals copied into a 240-entry stack array and
  `select_nth_unstable` at index $\operatorname{round}(0.99 (N - 1))$,
  no allocation.
- The five slowest passes: the pass indices sorted by the last timed
  frame's pass time (`PASS_COUNT` entries on the stack), skipping passes without a
  mean (not run) or at 0 ms.
- CPU is the smoothed sum of the CPU stages (`FrameHistory::stages`,
  an exponential moving average with weight 0.05), sim its `sim` stage.

## 7. The biome under the camera

The top line asks the generator for the biome at the camera only when
the camera has moved more than 4 m horizontally since the last lookup:
`surface_at(x, z)` for the ground height, then the biome table's climate
mix at $(x, z, h)$, naming biome $a$ when its weight $1 - w \ge 0.5$,
else $b$ (the same mix `--gen-preview` maps). Walking at 4.3 m/s that is
about one lookup a second.

## 8. Cost

Painter shapes only while playing: the hotbar is 9 slots of at most six
shapes (panel, swatch, two dither quarters or a tile and its text, key
number, outline) plus the strip, the top line 2-4 shapes, the
performance block one galley, a rectangle and a 240-point line. The
inventory lays out up to ~150 widgets while open.

## 9. The radial menu

Holding the tool options key for $T = 0.25$ s opens the ring
(`hud/radial.rs`); a release before that is a tap. While open, raw mouse
motion $(d_x, d_y)$ (counts, $y$ down) accumulates into an aim
$\mathbf a$, clamped to $|\mathbf a| \le 160$ counts. With $n$ options
placed clockwise from straight up, option $i$ sits at

$$ \mathbf c + R\,(\sin\theta_i,\ -\cos\theta_i), \qquad \theta_i = \frac{2\pi i}{n}, $$

with $\mathbf c$ the viewport centre and $R = 96$ points. The option
aimed at is none while $|\mathbf a| < 30$ counts (the dead zone, drawn
as a circle of radius $30/160\,R$), else

$$ \varphi = \operatorname{atan2}(a_x, -a_y) \bmod 2\pi, \qquad i = \left\lfloor \frac{\varphi + \pi/n}{2\pi/n} \right\rfloor \bmod n , $$

the sector of width $2\pi/n$ centred on each option. A dot at
$\mathbf c + 0.6\,R\,\mathbf a / 160$ shows the aim. The ring is one
translucent disc of radius $1.45\,R$ and $n$ labels (four for a material),
painted only while open.

