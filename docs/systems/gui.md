# The in-game GUI: hotbar, top line, performance overlay, inventory

Maths and layout: [gui-math.md](gui-math.md).

## What the player sees

The held item also shows in the hands (the selected tool in the bottom
right, swinging when used; the torch in the bottom left while the held
light is on): that is the held view, [view-model.md](view-model.md),
drawn by the renderer under the GUI and hidden with it.

```
        ┌────────── 09:40 sun · overcast · walking · meadow ──────────┐
                         edit skipped: terrain not loaded            (toast)
                                                     ┌ 142 fps 7.0 ms p99 8.4 ┐
                                                     │ CPU 2.30  GPU 6.10     │
                                                     │   primary      2.10    │ (F6)
                                                     │   lighting     1.40 …  │
                                                     │ sim 0.80  water 0 / 65536
                                                     │ bricks 612k / 1.0M     │
                                                     │ stream 0 queued        │
                                                     │ light 71 % pages, 47 % blocks of 1.04 GB
                                                     │ light RAM 0.68 GB / 2.00 GB
                                                     │ RAM 1.51 GB VRAM 1.72 GB
                                                     └ ~~~~ sparkline ~~~~~~~~┘
                                 +
                      stone · sphere r 1.0 m
          ┌──┬──┬──┬──┬──┬──┬──┬──┬──┐
          │St│Di│Gr│Sa│Wo│Le│Sn│Wa│Pi│   1-9, wheel
          └──┴──┴──┴──┴──┴──┴──┴──┴──┘
```

- **Hotbar** (bottom centre, `hud/hotbar.rs`): nine slots. Keys 1-9 and
  the mouse wheel select one; the selected slot has the gold ring and
  its item's name and parameter (brush shape and radius, flatten, break
  force and reach) fade in above the bar for two seconds; the keys'
  numbers sit under the slots, never on them. Materials show
  their albedo as a swatch (clear glass its tint, half transparent);
  tools and world actions a dark tile with a short text (the item's
  `icon`, else the first two letters of its label).
- **Top line** (`hud/top.rs`): the time of day with the sun or the moon
  (the sun's path of `sky.toml` at the world's hour), walking or flying, and the biome under the
  camera (looked up again every 4 m), and while the building tool is on
  its mode: `build · snap: next (Q) · fill air · yaw 90°`
  ([building.md](building.md#the-building-tool)). The app's status message (an
  edit refused, saved, a key's result, an A/B change) appears under it
  for 3.5 s and fades. While the renderer warns about memory
  (`RendererStats::memory_warning`: the world past half the VRAM or the
  RAM, its brick pool at the GPU's ceiling, or frames skipped for out of
  GPU memory), the warning stays under the line in amber, above the
  status message, e.g. "the world takes 6.5 GB of the GPU's 12.0 GB:
  lower the view or simulation distance"; the settings' Video tab shows
  it under the distances.
- **Performance overlay** (F6, `hud/perf.rs`): fps, mean frame time and
  its p99 over the history, CPU and GPU time, the five slowest GPU
  passes of the last timed frame, the simulation's CPU time, water
  particles and their cap, the brick pool and the streaming queue (with
  "POOL FULL" while streaming backs off), the light store (the GPU
  pool's pages and entry blocks in use, ", FULL" for two seconds after
  a brick found no room, and the RAM store against its budget; lighting.md
  "How full the store is"), RAM and VRAM, over a sparkline
  of the last 240 frame intervals with a 60 fps guide. Shown by default.
  RAM is the process's resident memory (`VmRSS` of
  `/proc/self/status`, Linux only; "n/a" elsewhere), VRAM the GPU memory
  the device has reserved (`Renderer::gpu_memory_bytes`, wgpu's allocator
  report: Vulkan and DX12, "n/a" on Metal and GL). Both are read twice a
  second (`hud/mem.rs`), not per frame.
- **Inventory** (E, `hud/inventory.rs`): a translucent panel above the
  hotbar with one tab per category of the pack's items, a search field
  (across categories), the item grid, the brush row (shape, flatten,
  radius) and the break force, and buttons for the A/B panel (F3), the
  performance overlay (F6) and the F1 debug overlay. Click an item to put
  it in the selected slot; drag it onto any slot; drag a slot onto
  another to swap them, or off the hotbar to clear it; right click a slot
  to clear it; click a slot to select it. Items already on the hotbar are
  outlined. The mouse is released while it is open and grabbed again
  when it closes (E or Esc) if it was grabbed before.
- **A/B panel** (F3) and the **F1 debug overlay** are unchanged windows
  beside it ([settings.md §5](settings.md#5-the-ab-panel-f3)); the F1
  overlay starts hidden (`--overlay` shows it).

Nothing is drawn that the player did not ask for beyond the hotbar and
one line. The default pack draws it as solid dark grey boxes in a brown
groove, gold for what is selected ([Theme](#theme)).

## What the mouse does

The held item decides:

| Item kind | Left button | Right button |
|---|---|---|
| material | remove with the brush (hold to paint) | place the material with the brush (hold to paint) |
| break (pickaxe, shovel) | break at the crosshair with the preset | - |
| flatten | level the ground to the hit face | lay a slab of the last brush material |
| objects | remove with the brush; carrying, throw it | pick up the object at the crosshair, or cut the brush region into one and pick it up; carrying, drop it ([objects-physics.md](objects-physics.md#carrying)) |
| torch, fire, gust | remove with the brush | place a torch / set fire / the gust at the crosshair |
| build | remove the piece under the crosshair | press, drag and release lays the pattern ([building.md](building.md#the-building-tool)) |
| empty slot | remove with the brush | nothing |

Left always digs, so any slot can clear the way,
except while the objects item carries something (it throws);
right is the item's own use. Selecting a slot sets the edit tool up
(`hud::apply_selection`): a material becomes the brush material, a break
item turns the break tool on with its preset (its force when the preset
changes), flatten turns the brush's flatten on, the build item turns the
building tool on (another slot puts it away), anything else uses the
plain brush for digging. Alt and the wheel set the brush radius, or the
break force while a break item is held. **Q** is the held item's
options. Held (250 ms) it opens the **radial menu**
(`hud/radial.rs`): a ring of the options around the crosshair, the
current one outlined; the mouse, still grabbed, aims (the view stops
turning) and releasing Q picks the option aimed at, or none from the
centre ([gui-math.md §9](gui-math.md#9-the-radial-menu)). With a
material the options are sphere, box, cylinder and flatten; with the
build item snap and free; with the torch carry lit and place (the held
light off). Tapped, Q cycles them. An item without options
(break tools, flatten, objects, fire, gust)
opens nothing and its tap says so. `,` and `.` turn the placement while the build item is
held. No key acts without its corresponding item selected.

Every use goes through the command path: brush strokes,
torches and embers are undoable edits, and gusts and thrown
objects are commands (`hud/use_item.rs`).

## Actions and bindings

Inputs map to named actions (`actions.rs`): `App` looks every key, mouse button and wheel
direction up in a `Bindings` table and does the action, never a raw key.
The actions are movement (`move_forward`, `move_back`, `move_left`,
`move_right`, `look`, `up`, `down`, `sprint`), `primary` and
`secondary` (the mouse buttons), `hotbar_1` to `hotbar_9`,
`hotbar_next` and `hotbar_prev`, `tool_size_up` and `tool_size_down`
(Alt and the wheel), `tool_options` (Q), `tool_adjust_back`,
`tool_adjust_forward` and their coarse forms (, . and Shift), `inventory`,
`console` (/ and T, [console.md](console.md)), `undo`, `redo`, `mute`, `music`, `pause` (Esc), the dev toggles
(`dev_overlay`, `dev_vsync`, `dev_ab_panel`, `dev_ab_flip`, `dev_perf`),
`save`, `load` and `screenshot`. The default table is data (`DEFAULTS`);
README "Controls" and the Controls pane (`controls.rs`) describe it.

- **Chords.** A binding names the modifiers it needs; when several match,
  the one needing the most wins (Shift+M is music, M mute; Cmd+Shift+Z
  redo, Cmd+Z undo). A chord ends the held actions its modifier keys
  started, so Ctrl+Z undoes without also sinking the flying camera on
  Ctrl's descend.
- **Held actions** (movement, the mouse buttons) last until the input
  that started them goes up, even if the modifiers changed; key repeats
  do nothing. Releasing the mouse ends them all.
- **Contexts.** Movement and the mouse buttons work only while the mouse
  is grabbed (`Context::Play`); everything else also while it is free.
  Two bindings of one input and modifiers to different actions in
  overlapping contexts are a conflict (`Bindings::conflicts`; the
  default table has none, a test checks it).
- **Esc is `pause`**: it closes the inventory, else opens the pause
  menu, and in a menu goes back ([Menus](#menus)). It never quits.
- **World settings have no keys.** The hour, an hour back or forward
  and stopping the day are in the pause menu's World screen; the day
  length and drawing the wind are in the F1 overlay, and the building
  tool's overlap mode and piece colours are in its building section.
- **Storage.** `Bindings` is serde (rows of `action`, `input`, `mods`;
  keys by winit's physical key names such as `KeyW`), kept in
  `prefs.toml` when it differs from the defaults (the settings' Controls
  tab, [Menus](#menus)); gamepad and touch inputs can be added as `Input` variants.

## The console

`/` or T opens the console, a chat-style command line bottom left above
the hotbar in the pack's theme, with tab completion, a history and an
output log that fades ten seconds after closing; while it is open the
keys are its own and the mouse is free. Its commands (`/time`, `/tp`,
`/fill`, `/give`, `/save`, ...) and how they reach the world are in
[console.md](console.md).

## Where things come from

**Items** are the content pack's `items.toml`
(`lithium_content::ItemRegistry`, [extending.md](extending.md#the-hud-and-items)):
the default pack lists every placeable material in six categories
(blocks, ores and gems, wood and leaves, plants, building, liquids), and
the break presets, flatten, objects, build, torch, fire and gust under
Tools and World. Embers, the saplings and torch parts are not items. Items name materials, tools and gusts by name, resolved
when used, so a pack that renumbers materials keeps its items right.

**The hotbar** starts as the pack's `hotbar` list (the default pack:
stone, dirt, grass, sand, wood, leaves, the building tool, water,
pickaxe; the example pack has glass on 6 and the building tool on 7) and
is kept per
pack name in `hud.toml` beside `settings.toml` whenever it changes
(`hud/store.rs`). `--no-settings` keeps no file; a broken
file is logged and ignored. The hotbar is not world state: saves,
recordings and every hash are unchanged.

## Menus

The game menus (`menu/`) are centred
panels in the pack's theme over a dimmed view. Which one is open is a
stack of screens (`menu/state.rs`, `MenuState`, pure logic with its own
tests); an empty stack is play. The screens read the session and return
a `MenuAction` (open a screen, back, play, continue, a new world, save,
load, quit to title, quit, a time change), and the app does it
(`app/menu.rs`) through the same paths as the keys: saves and loads
through `persist.rs`, time changes as `SetTime` / `SetDayLength`
commands (`sky::apply`), a new world through `Scene::new_world`.

| Screen | What it holds |
|---|---|
| Title | At launch: Continue (loads the newest save slot), Play (the world behind the menu, seed shown), New world, Multiplayer, Load, Settings, Quit |
| Pause (Esc) | Resume, Settings, World, Save, Load, Multiplayer, Dev, Quit to title, Quit |
| Settings | Video: quality preset, view distance (the level count, applied live by Apply), simulation distance (how far water, fire and grass run, 56 to 120 m in 4 m steps, applied live by Apply), detail distance (the LOD bias), upscaler (TAA, FSR 1, FSR 3, DLSS, DLSS Ray Reconstruction, MetalFX or off: no temporal anti-aliasing; those this build or GPU cannot run greyed out, the reasons under the row; a switch is live), resolution, lighting quality, full-resolution sun, sharpness, god rays, fog slices, brightness, torch flicker, clouds, foliage animation (grass and tree sway), vsync, field of view. Audio: master, ambience, effects and music volume, mute, music. Camera: field of view, mouse sensitivity, invert Y, step smoothing (the walking eye's easing over steps, 0 to 0.3 s, default 0.1 s, 0 snaps). Controls: every action with its inputs (click one to rebind, `+` to add, `×` to remove one, never the last), the conflicts listed, Reset to defaults |
| World | The hour slider, an hour back and forward, "the day runs" (stopping the day), the seed with Copy seed (share it: New world takes it) |
| New world | The seed (a number, or any text hashed with FNV-1a; empty draws a random one; Random fills one in), start at the seed's spawn point or the origin, water on or off: the flags `--seed`, `--spawn` and `--no-water` a session takes at start |
| Save | A slot name (letters, digits, spaces, `-`, `_`), the slots to pick a name from; overwriting asks for a second click |
| Load | Every slot (name, date in UTC, size) with Load, Copy path (a save is one file: sharing it is sending that file) and Delete (a second click confirms) |
| Multiplayer | An address and a port (7700); Host this world (this world becomes a server others join, as `--host`), Join (the game at the address, as `--join`), Leave the game ([networking.md](networking.md) §3) |
| Dev | The F1 overlay, the A/B panel, the performance overlay, vsync |

- **Who sees the title screen.** Interactive runs start at it, the
  world streaming in behind it with the simulation paused. `--no-title`,
  `--bench`, `--fly`, `--exit-after`, `--screenshot-at`, `--load`,
  `--record`, `--camera`, `--carve` and `--inventory` start playing at
  once (`starts_at_title`, a test lists them), and offscreen runs never
  open a window, so benches, screenshots and frame hashes are unchanged.
- **The world waits** while any menu is open (single player): no player
  input, no clock steps (`Session::update` is not called), no brush
  painting; streaming, the sound and drawing go on. Resume grabs the
  mouse again.
  Hosting or joined, the world does not wait: the menu only stops this
  player's input, as the server's clock runs on for everyone.
- **Save slots** are the `*.lith` files of the saves directory (the
  directory of `--save PATH`, `saves/` by default), listed newest first
  when the Save, Load or title screen opens (`menu/saves.rs`), never per
  frame. The slot last saved, loaded or made is the one F5 and F9 use; a
  new world takes a fresh name (`world 2`, ...) so F5 never overwrites
  the world it replaced.
- **A new world** is made in place (`new_world.rs`): `World::reset`
  empties the world as a load does, the generator and streamer restart
  with the new seed and options, the clock goes back to step 0, the day,
  the wind and the simulation start over, the players are cleared and a
  new one spawns at the new spawn point. It is refused while `--record`
  records.
- **Quit to title** keeps the world behind the title screen (Play
  resumes it); nothing is saved without Save.
- **Settings apply at once and are saved when the settings screen
  closes** (`menu/settings_pages.rs`, `menu/controls_page.rs`,
  `App::save_settings`): the preset, quality knobs and volumes to
  `settings.toml` (machine settings), the look choices, vsync, field of
  view, mouse, mute, music and bindings to `prefs.toml` beside it
  (`settings/prefs.rs`, [settings.md](settings.md#2-the-pieces)), read at
  start. User-facing video and rendering options live in the Video tab
  rather than the F1 debug overlay or F3 A/B panel.
- **Rebinding**: a click on an input waits for the next key,
  mouse button or wheel turn, taken by the app before anything else sees
  it (`App::capture`, `Menu::capture_input`): a key binds with the
  modifiers held (Ctrl+Z), a modifier key alone binds on its release
  (Left Shift), Esc cancels. Conflicts are listed, not refused, so two
  actions can swap keys in two steps. A saved table from an older build
  gets the defaults of actions it lacks (`Bindings::merge_defaults`).

## Theme

The game menus, the inventory, the HUD and the console take their look
from the content pack's `ui.toml` (`lithium_content::UiTheme`,
[extending.md](extending.md#the-menus-theme)): colours,
a drawing style, corner radii, spacing, text sizes and two optional
font files. `menu/theme.rs` turns it into an egui `Style` (widget fills
and strokes per state, selection and slider colours, spacing, the five
text styles in the theme's font family) that every menu and the
inventory set on their own `Ui`, and the colours and sizes the boxes
are drawn with. The F1 overlay, the A/B panel and the performance
overlay keep egui's default style: they are dev tools, and the pack
fonts are families of their own (`theme` and `logo`, falling back to
egui's fonts for missing glyphs) that the default text styles never
name.

**Boxes** (`menu/voxel.rs`). Buttons, tabs, text fields, panels,
hotbar and inventory slots, the radial's options and the HUD strips
are boxes drawn behind egui's own widgets (a button keeps egui's
layout and padding with an invisible frame). `shape.style` picks how:

| Style | A box |
|---|---|
| `flat` | a rounded fill and an even border, anti-aliased (the example pack's) |
| `sharp` | a solid fill inside a square groove of two bands, each `border_width` wide: no rounding, no anti-aliasing, all snapped to whole screen pixels |

The sharp outline is a bevelled groove lit from the top right:
the outer band is dark on the top and right and
light on the left and bottom, the inner band the reverse. The light
tone is the outline colour (`panel_border`, `button_hover` under the
pointer, gold when selected), the dark one that colour 42% of the way
to black (`voxel::SHADE`), so hover and gold get their own groove. A
sharp box is one mesh of nine rectangles that never overlap (four per
band and the inside), so its edges are crisp at any position and
scale; a band is at most a sixth of the box's shorter side. The
material swatches in slots are sharp too: a raised block with a light
top-left and dark bottom-right edge a border wide.

**Scale.** `shape.scale` multiplies every size of the themed GUI: text
sizes, spacing, panel width, radii, the border, the hotbar's and
inventory's slots, the radial, the top line and the console. The
hotbar still shrinks to fit a narrow window. Settings pages taller
than the window scroll (`SETTINGS_CHROME_PT` leaves room for the
heading, tabs and Back).

**States never change a box's size**, and a box never
draws outside its rectangle (`a_box_stays_inside_its_rectangle_in_every_state`).
In the sharp style only the outline changes: hover lightens it
(`button_hover`); pressed and selected (the open tab, the held slot, a
focused field, a binding waiting for its key, the radial's current
option) turn it gold (`accent`, the HUD's `hud_selected`). The fill
never changes. In the flat style hover lightens the fill and pressed
darkens it, inside the same rectangle.
egui's own hover growth is off (`expansion` 0) and every widget state
strokes as wide (`no_state_changes_a_widgets_size`). A label that
changes on a click keeps its width: the Load screen's "Delete" is as
wide as "Delete? Again" (one `layout::choice` group), and a binding waiting for
its key keeps its label and turns gold instead of showing "…".
`hover_and_press_move_nothing` hovers and presses buttons, tabs and
slots in every style and checks that no text on the screen moves.

### Layout rules

Every screen is built from the helpers in `menu/layout.rs` rather than
sizes placed by hand, keeping spacing and alignment consistent across
every screen. `Theme::new` derives the grid
from the pack's sizes:

| Theme field | What it is |
|---|---|
| `unit` | 4 points times `scale`; every size and gap below is whole units |
| `outline` | the box's outline: both bands (sharp) or the border (flat) |
| `inset` | the outline rounded up to units: content stays this far inside its box |
| `gap` | `spacing.item` snapped to units: between widgets, rows and sections |
| `control_h` | button text × 1.25 plus both outlines, in units: every button, tab, field, toggle and form row |
| `label_w`, `value_w` | a form's label column (0.4 of the menu width) and a slider's value box (four controls) |

The rules: a button is as wide as its text needs, in whole pairs of
units and at least square (`layout::button`, `wide` for a full-width
one); the buttons of one group (`choice`: tabs, presets, brush shapes,
±hours) share the widest width and wrap into aligned columns; a form
row (`row`) puts its label in the label column and its controls after
it; on and off is a square toggle (`check`, `toggle`), a slider a rail
and its value in a box (`slider`); sections are split by a line
(`section`). Nothing overlaps: the open inventory hides the top line,
the keys 1-9 sit under the hotbar, the held item's name a gap above it.

`ui_shots::rules::every_screen_keeps_the_layout_rules` renders every
screen, the HUD, the inventory, the radial and the console in both
styles at 1920x1080 and 1280x800, records every box drawn
(`voxel::DRAWN`, test builds only) and every text, and fails on a box
partly overlapping another, a box nested closer than `inset` to its
parent's edge, a gap under `gap` (a unit between slots), a button or
field not `control_h` high, text on an outline or crossing a box,
texts overlapping, or anything leaving the window. A new screen built
from the kit passes it; one that does not names what broke.

**Fonts.** `font` is the menus', inventory's, HUD's and console's;
`logo_font` the title screen's game name, which the sharp style
extrudes into a block a sixteenth of its size deep (gold face, darker
gold sides). Both are files inside the pack; the built-in pack's
`fonts/` are compiled into the binary (`ContentPack::font_bytes`), so
the default binary has them without the pack directory.

**The default pack** (`crates/lithium-content/pack/ui.toml`): the `sharp`
style at `scale` 1.25: solid dark grey boxes (`#262626`) in a brown groove of
two 3-point bands (`#7a5636` and its shade), a lighter brown groove
under the pointer (`#9b7247`), faded gold (`#9c8148`) for what is
selected or pressed;
Chakra Petch Medium for text and Silkscreen Bold for the title (both
OFL, `crates/lithium-content/pack/fonts/README.md`). `content/example/ui.toml`
is the plain default written out (`flat`, egui's font, scale 1).

## When it is drawn

The GUI is painted with egui into the presented frame after the
renderer's passes (`App::frame`), in the same egui pass as the overlays:
the hotbar, the top line and the performance overlay as painter shapes
on the background layer (no input, no layout), the inventory and its
hotbar as widgets. Offscreen frames, benches without a window, replays
and every reference hash never draw it. F12 and `--screenshot-at` save
the frame alone unless `--screenshot-gui` is given. Its CPU cost is in
the "overlay" CPU stage of `--bench`;
`cargo test --release -p lithium-app -- --ignored hud_cost --nocapture`
prints the headless layout and tessellation cost.

## Rendering the GUI without the game

`scripts/ui_shots.sh [NAME]` renders every menu screen, the HUD with
the toast, the inventory, the radial menu and the console to PNGs in
`target/ui-shots/<style>/` (one directory per `shape.style`, the
pack's own first, in the pack's colours), with a contact sheet
(`_sheet.png`) each. The real GUI code draws into a headless egui context over
the fixed test scene (`crate::ui_shots`, a test module), and a CPU
rasteriser (`ui_shots/raster.rs`: egui's triangles, top-left fill
rule, bilinear texture reads, premultiplied blending in gamma space)
makes the image: no GPU, window, streaming or world rendering, so it
runs while other work holds the GPU. Shots named `-hover` and `-press`
put the pointer over (and press) the widget showing a given text, to
check states; each shot runs a few frames with the clock a second
apart so fades have finished. `UI_SHOTS_BACKDROP` puts a screenshot
(F12) behind the GUI instead of the painted voxel hills;
`UI_SHOTS_SIZE` and `UI_SHOTS_SCALE` set the window and the pixels per
point.

## Flags

`--no-hud` hides the hotbar and the top line, `--perf-overlay off`
starts without the performance overlay (on by default), `--inventory`
starts with the inventory open (screenshots, cost runs),
`--screenshot-gui` puts the GUI into screenshots, `--overlay` shows the
F1 overlay at start.

## Rejected

- **A `UiLayer` trait**: the reference client does not expose a plugin
  layer entry point (`lithium_app::run` owns the client UI), so a trait
  would be unused ceremony. The layers are plain functions over one
  `Hud` state.
- **The hotbar in `settings.toml` or the save**: the settings file is
  for per-machine quality settings and is reset when the GPU changes;
  the save is world state and its hash. A side file keeps both clean.
- **Item thumbnails rendered from voxels**: swatches and text tiles cost
  nothing.
- **Mouse wheel for the brush radius by default**: the wheel selects
  hotbar slots; Alt+wheel adjusts the radius.
- **Tinted glass over GPU blur, and pixel-art borders**: the sharp style
  uses crisp, un-blurred bevelled outlines snapped to whole screen
  pixels.
