# The held view: tools and the torch in the hands

*Maths: [view-model-math.md](view-model-math.md).*

First-person voxel models for held tools (pickaxe, axe, shovel) and the
torch, drawn in the bottom corners of the view with swing animations,
idle sway, and a walk bob.

## What the player sees

- The selected tool (pickaxe, axe, shovel) in the bottom right of the
  view, a small voxel model about 0.4 m long, held by its handle and
  tipped towards the crosshair, its head pointing forward: the pickaxe's
  point, the axe's edge and the shovel's blade edge lead the swing.
- A left click (break, dig) swings it: the pickaxe winds up and strikes
  down, the axe chops across, the shovel thrusts and scoops. One swing
  per press, and one per hit while a tool with a `swing_s` is held
  (`tools.toml`; also in the air between hits).
- A new item comes up from below the view (the equip). Standing, the
  tool breathes a few millimetres; walking, it dips at each step and
  sways from side to side, by speed.
- The held torch light (Q with the torch item) shows the torch in the
  bottom left, its flame glowing, lighting the tool in the other hand.
  The torch item selected with the light off shows the torch unlit.
- Materials, the building tool and the other items show nothing in the
  hands. Hiding the HUD hides the hands too.

## How it works

The held view is **presentation only**: it is not a world object. It
has no physics, never reaches a save, the world hash, a recording or
the command path, and the world does not know it exists.

1. **Data.** The pack's `viewmodels.toml` (parsed into
   `lithium_core::viewmodel::ViewModelSet`, `crates/lithium-core/src/viewmodel.rs`)
   holds the models, the two hands' rest poses, the animations and
   which item shows which model in which hand. A model is a small voxel
   grid (at most 64 voxels a side) built from boxes of palette
   materials by name (`viewmodel/model.rs`); a pose is an offset in
   metres and a rotation in degrees in view space (`viewmodel/anim.rs`).
2. **Animation.** Each binding names an animation per action: `idle`
   (looped on the clock), `walk` (looped by distance walked, weighted by
   speed), `swing` (once per press or held swing), `equip` (once when the model comes
   into the hand). The pose of a held model is its hand's rest pose,
   plus the item's own, plus every playing animation's sample
   (`ViewModelSet::pose`). Keys lie on a Catmull-Rom curve, so motion
   passes through every key without stopping at it.
3. **The client** (`crates/lithium-app/src/view_model.rs`, `HeldView`)
   decides what each hand shows from the selected item and the held
   light, starts the swing when the edit tool's held mode turns to
   "remove" (the left button went down with a break tool or the brush)
   and again at each held swing (`EditTool::swings` increases),
   starts the equip when a hand's model changes, advances the clocks by
   the frame time and hands the renderer up to two posed draws and the
   torch's light.
4. **The renderer** (`crates/lithium-render/src/view_model.rs`,
   `passes/view_model.rs`, `crates/lithium-render/shaders/view_model.wgsl`) uploads the shapes
   once (`Renderer::set_view_models`: one storage buffer of every
   model's voxels, one of their colours), and per frame
   (`Renderer::set_view_model_frame`) writes one 480-byte uniform and,
   after the composite pass, draws one small render pass: for each
   posed shape a rectangle covering its projection, whose fragments walk
   the shape's grid along the pixel's view ray (four samples a pixel),
   light the face hit by the sun (its visibility from one CPU ray from
   the camera, eased), the sky's ambient (by how much sky the camera
   sees, the fog's probe), the ground's bounce, the held torch and a
   small fill, expose and tone map it as the scene is (the same
   exposure state and AgX grade) and blend it over the frame. No depth
   test: the hands are in front of everything.

The pass runs at output resolution after tone mapping, so the
upscalers, TAA and the denoisers never see it: no ghosting, no history
to reject, and its edges are anti-aliased by its own four samples.
`trace.wgsl` and the world passes are untouched.

### Off means the same bytes

A frame with nothing held records no pass and writes nothing: the
pipeline is built on the first frame that draws, the buffers exist only
after shapes were uploaded. The held view is on in play and **off by
default in `--offscreen` runs and benches**, so reference frames,
frame hashes and bench numbers are those of a build without it.
`--view-model` turns it on there (`--view-model off` turns it off in
play); `--view-model-item NAME`
picks the right hand's item (default: the first item with a model) and
`--view-model-pose swing:0.4` holds the right hand at a point of its
swing (or `equip`) for a look check. `--held-torch` puts the lit torch in
the left hand.

### The torch's light

The held light the scene sees is the renderer's transient emitter
(`tools.toml` `[torch] held_offset_m`, [lighting.md](lighting.md)). The
default pack's offset, `[-0.27, -0.18, 0.6]`, puts it at the left-hand
torch's flame, so the scene's torch light comes from where the torch is
drawn. The held view lights its own models with a light at the drawn
flame (the model's `light` point), of the flame material's radiance and
the held light's glowing area.

## The file

```toml
[view]
fov_deg = 60.0        # the held view's own vertical field of view
voxel_m = 0.015625    # a model voxel in view space (a model may set its own)
stride_m = 1.6        # metres per walk cycle (two steps)
walk_speed = 4.3      # m/s at which the walk bob is full

[hands.right]         # rest poses: offset (m: right, up, forward), rotation (deg)
offset = [0.30, -0.36, 0.62]
rotation = [15.0, -25.0, 18.0]

[[model]]
name = "pickaxe"
size = [2, 26, 20]    # voxels: x right (the thickness), y up the handle, z forward (the head)
pivot = [1.0, 5.0, 10.0]   # the grip
boxes = [{ min = [0, 0, 9], max = [2, 22, 11], material = "plank" }, ...]

[[animation]]
name = "swing"
seconds = 0.32
keys = [{ t = 0.0 }, { t = 0.25, offset = [0.0, 0.04, -0.02], rotation = [-30.0, 0.0, 5.0] }, ..., { t = 1.0 }]

[[item]]
name = "axe"          # an items.toml item
model = "axe"
swing = "chop"        # per action: an animation name, "" none; default: the action's name

[torch]               # what the held light shows
model = "torch"
hand = "left"
swing = ""
```

The loader refuses unknown keys, values out of range, a model or
animation named twice, a binding naming a missing model or animation,
a material the palette lacks and an item `items.toml` lacks, with
`viewmodels.toml` in the message. Every pack ships the file; an
empty one (`content/example`'s) has no held view.

## The axe

The default pack has an `axe` preset in `tools.toml` and an `axe` break
item in Tools in `items.toml`; its `sounds.toml` gives the axe a duller
knock than the pickaxe. A tool's strength is per tool class (the wood
materials, bark and planks included, name `tool_class = "wood"`). The
three tools are hits tools: the axe takes 3 hits on a trunk, the pickaxe
4 on stone, the shovel 2 on dirt, and the wrong tool takes more
([destruction.md, "Hits to break"](destruction.md#hits-to-break)).

## Budget

Memory: the four default models' grids are 2,352 voxels (9.4 KB as
`u32`s) on the GPU, with their colours (32 bytes each) and a 480-byte
uniform. CPU: one raycast towards the sun and the pose of two models per
frame, no heap allocation. GPU: only the fragments of the two
rectangles run, each walking at most two grids four times; a grid walk
is at most 3 x 64 steps. The pass is timed as `view_model` in the bench
and the performance overlay, and is empty while nothing is held or the
view is off.

## Extension points

- **Data:** a pack's `viewmodels.toml` (models, hands, animations,
  bindings), see [extending.md](extending.md#the-held-view).
- **Rust:** `ViewModelSet::register_model`, `register_animation`,
  `bind_item` and the `torch` binding; `ViewModelSet::pose` and
  `grid_to_view` for a game's own animation logic.
- **Renderer:** `Renderer::set_view_models` takes any small voxel
  shapes and `Renderer::set_view_model_frame` any posed draws (up to
  `MAX_VIEW_MODEL_DRAWS`, two), so a game can draw its own held items
  with its own animation system, or none.

## Rejected

- **A world object for the held tool.** It would collide, be saved,
  be hashed and go through the command path, and it would be drawn at
  world scale and clip into walls.
- **Drawing before tone mapping into the scene colour.** TAA and the
  upscalers would smear a tool that moves with the camera, and its
  motion vectors would need their own path.
- **Meshes.** A voxel walk over a tiny grid needs no mesh builder,
  matches the world's look and is one small shader.

## Visual inspection

To capture a frame with the held view enabled:
`--offscreen --view-model --screenshot`, optionally combined with
`--view-model-item axe`, `--view-model-pose swing:0.55`, `--held-torch`,
and `--time-of-day 22`.
