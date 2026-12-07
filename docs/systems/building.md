# Building: placing pieces

Laying masonry bricks, stones, planks and panes as real pieces: one command places a whole pattern at a pose turned about the vertical axis, every machine writes the same voxels, each piece carries a colour that marks its seams, and a small record remembers the pose so the next piece can snap to it.

After a placement, piece removal, brush or blast through edit history, pieces past their materials' cantilever and span limits fall ([destruction.md "Structural load per piece"](destruction.md#structural-load-per-piece)).

The maths (the integer rotation, the row walk, each family's layout, the colouring, the pool numbers) is in [building-math.md](building-math.md).

## Purpose and where it sits

Brushes paint one material into a shape. Building needs more: a wall is bricks and mortar, each brick a piece that breaks off at the mortar ([destruction.md](destruction.md)), stones are cells, planks have grain. Placement writes all of that in one command:

```
building tool (pose from the pick, snap or free)
   └─ EditHistory::place (history/place.rs)
        ├─ World::place_bricks: plan + objects/movers check (place/apply.rs)
        ├─ snapshot the storage bricks it writes and the records on them
        └─ World::issue(CommandKind::Place) → World::apply_place
             ├─ Pattern::classify per voxel centre in the pattern frame (place/raster.rs)
             ├─ overlap mode, piece colours, the material report
             ├─ edit_brick + structure bytes + built marks, propagate_changed
             └─ insert the PlacementRecord (place/records.rs)
```

Code: `crates/lithium-core/src/place.rs` and `place/` (`rotate.rs`, `pattern.rs`, `raster.rs`, `apply.rs`, `records.rs`, `remove.rs`, `file.rs`, `families/`).

## The command

`CommandKind::Place(PlaceCommand)` carries, all integers: the pattern's id in `World::patterns` (saved and recorded by name), the anchor (where the pattern's local origin goes, `i64` in 1/256 voxel like edits), the yaw (`u16`, turns/65536, about +Y only), the extent (three integer parameters whose meaning is the family's: a wall's units and courses, a pane's size in voxels), the materials per slot (ids; by name in saves through the material table), a seed (stone cells use it), the overlap mode and the record serial the authority allocates (`World::allocate_placement_serial`).

It is refused whole, never half applied: an unknown pattern or a bad extent or material (`Invalid`), a reused record serial, a level 0 chunk it touches that is not loaded (`Unloaded`), a non-air voxel under `Refuse`, a piece with no free colour, a placement that would write nothing, a full pool (`CommandError::Place(PlaceRefusal)` for the placement-specific ones).

**Overlap modes** (a player setting, part of the command because it changes the result): `Refuse` refuses if any voxel the pattern would write is solid; `FillAir` writes only the open voxels; `Overwrite` writes every voxel, the old material and byte replaced. **Foliage and water count as air** in every mode: ground cover flagged `replaceable` in `materials.toml` (grass blades, flowers, clover, saplings in the example pack; leaves are not, so a wall stops at a tree's canopy) is written over, and liquid is **displaced**, not deleted (below).

**Displaced water.** The water core displaces a placement's water itself, from the change journal, like any solid a command writes into a body: the body keeps its volume and its level rises, or it spills, with no ledger entry. The placement keeps no record for the water: the world only marks its serial as unseen until a water tick has read it (`World::mark_placements_taken`, called by the water simulation every tick; not saved). **Undo** (`place/undo.rs`): a restore that deletes a placement record no tick has seen writes the water back as recorded (it never moved); once a tick has seen it, the liquid the restore would write into a non-liquid voxel inside the record's box is written as air instead (and the coarse levels rebuilt above it), so the water the simulation holds flows back into the hole rather than being counted twice. The rest of the record's bricks are the simulation's as well: wherever such a restore, or one that brings a record back (a redo, the undo of a removal), would write liquid or air into a voxel holding liquid or air now, the voxel keeps what it holds, so the water that rose beside the wall stays on undo, and a redo's pieces displace the water that flowed back into their space as the placement did.

**What gets written.** Every written voxel gets the built bit; piece voxels a piece colour 1-7 and, for planks, the grain axis turned by the yaw; joint voxels (mortar, a pane's came) colour 0. The storage bricks are marked player-built (the collapse option's support pass), coarse levels follow through `propagate_changed` and the GPU mirror through the dirty sets, as for any edit.

**Piece colours.** Each piece takes the lowest colour no touching piece uses: old pieces next to it (voxels the placement does not overwrite) and the placement's own pieces coloured before it, in piece order. Mortared pieces never touch, so colours matter for dry pieces; a piece that touches all seven colours refuses the command rather than merging two pieces.

## Patterns and the four families

A `Pattern` (`place/pattern.rs`) describes a placement in its own frame (x along, y up, z across): its local bounds, what any local point is (`Cell::Piece { piece, slot, grain }`, `Cell::Joint { slot }` or `Cell::Empty`), the local box of a piece, and its next slots. Core does the rest: it turns every candidate voxel centre into the pattern frame with integer maths, so a pattern never sees a float or a rotation. Patterns live in `World::patterns` (a `PatternRegistry`), registered before the first step and closed with the materials, ids in registration order, names in saves and recordings (a replay maps ids by name).

The engine's families (`place/families/`), configured from the content pack's `patterns.toml`:

| Family | Parameters | Extent | Pieces |
|---|---|---|---|
| masonry | brick size in voxels (the default pack uses 16×8×8, the example pack 8×4×4), mortar (1), bond: running, stack, Flemish | units along, courses | bricks; cut ends are bats; odd courses shifted by half the bond's pitch |
| stone | cell edge (6), mortar (1, 0 dry) | length, height, depth (voxels) | Voronoi cells of the integer fracture field, seeded by the command |
| plank | width, thickness, gap, floor or wall | length (voxels), boards | boards with grain along their length; gaps are air |
| pane | tile size, thickness, joint (0) | width, height (voxels) | one per tile; with a joint, came between tiles |

Joints lead: a mortared wall starts with a head joint at x = 0 and a bed joint at y = 0, so a placement at a next slot meets the one before it through mortar. Flemish is the face pattern of Flemish bond (a header as long as the brick is deep, then a stretcher) in one brick's depth, not a two-wythe wall.

## Placement records

One `PlacementRecord` per placement: serial, pattern, anchor, yaw, extent, materials, seed, overlap mode and the pieces it wrote. `World::placements` keeps them in a `BTreeMap` by serial with an index from level 0 storage brick to the records whose turned box covers it. Queries for snapping:

- `World::placements_near(voxel, radius)`: the records near a point;
- `World::placement_at(voxel)`: the newest record whose box holds a voxel;
- `World::next_slots(serial)`: the poses of the next brick in the course, the course above (with the bond's offset), the board beside, the next pane: the pattern's local slot offsets turned by the stored yaw and added to the stored anchor, never read from the voxels, so a long rotated wall does not drift.

A record is deleted when no built piece voxel remains inside its box, checked after any command that wrote into one of its storage bricks (simulation writes do not trigger the check; a record whose pieces burnt away goes at the next command touching it). Undo and redo carry records with the voxels: a step snapshots the records on the storage bricks it snapshots, and a placement records its new serial as absent (`PlacementPatch` in `Restore`). Saves and recordings carry them. Records are world state: hashed, kept in memory while their chunks stream out.

## The building tool

`crates/lithium-app/src/building.rs` (state, poses, drag, commands) and `build_overlay.rs` (preview, inspector, tint, the F1 panel section). Holding the build item (`kind = "build"` in `items.toml`, listed under Tools) switches both mouse buttons to it, and selecting another slot puts it away (`hud::apply_selection`). The HUD's top line then reads like `build · free (Q) · refuse · yaw 90°`.

- **Pattern and materials**: the F1 panel's building section lists the pack's patterns (`World::patterns`) and a material per slot (the pattern's defaults until changed).
- **Free mode**: the anchor is the voxel one out of the picked face (its corner), the yaw the camera's horizontal right quantised to the command's `u16` (local +x runs across the view), plus an offset that `,` and `.` turn by 1/128 turn, with Shift by an eighth (only while the build item is held).
- **Snap mode** (the Q tool-option action with the build item held switches snap and free): the record under the crosshair (`World::placement_at` on the picked voxel, else the newest of `placements_near` within 16 voxels); of its `next_slots`, the one whose anchor is nearest the pick becomes the pose. With nothing to snap to the frame is free and the HUD says `snap: nothing near, free`.
- **Overlap mode** (the F1 panel's building section): refuse, fill air, overwrite.
- **Drag**: right press fixes the pose; while held, the pick's offset from the press, turned into the pattern frame (`Yaw::to_local`), is the size the extent must cover, and `Pattern::drag_extent` turns it into the pattern's units (bricks and courses, boards, pane tiles, stone cells; a click is one unit). Dragged the other way along an axis the extent uses, the anchor moves back so the far end stays at the press. Release issues the placement through `EditHistory::place` as one undo step (Ctrl+Z, Ctrl+Y); a refusal shows the status message the brushes use.
- **Remove**: left click issues `RemovePiece` on the picked voxel through `EditHistory::remove_piece`.
- **Preview**: each frame the tool builds the command (serial `u64::MAX`, never a record's) and, when it changed or every 250 ms, runs `World::place_preview` with the boxes of every player (`lithium_entity::walker::player_box`, `player.toml`'s box). The pieces' outlines (`place::piece_boxes`, at most 512) are drawn green when it would be accepted, amber when accepted but pieces would fall under their load limits, and red when refused, with a text beside the crosshair: pattern and extent, where the pose came from, then the pieces and material counts (written, replaced solids, foliage, displaced water) and "will fall: N pieces past their load limits" (`PlacePreview::falls`: the dry run runs the structural load check on the would-be structure, [building-math.md §9a](building-math.md#9a-load-limits)), or the refusal (solid voxel under `refuse`, no colour, an object, a mover).
- **Structure inspector**: the F1 panel reads the level 0 voxel under the crosshair: material, piece colour, grain axis (`StructureByte::grain_axis`), built or natural, placement record. "piece colours" in the F1 panel's building section tints the faces of placed pieces within 3 m of the crosshair by piece colour: egui polygons over the frame for faces that face the eye, are open to a non-solid neighbour and are the first thing a CPU ray from the eye meets (at most 4,096). It is drawn only while on; the GPU never sees it, so frames without it are byte-identical.
- **CLI**: `--edits` takes `pattern:NAME,x,y,z,yaw,e0,e1,e2[,refuse|fill|overwrite]` items (the authority's dry run without movers, then `Place`), for headless checks.

## Taking a piece out

`CommandKind::RemovePiece { voxel }` removes the piece holding a voxel: the voxels of its colour that its record's pattern puts in the same piece, inside that piece's local box. Joints stay. A voxel without a record (mortar, natural stone, a build whose record is gone) is refused with `PlaceRefusal::NotAPiece`. The record goes once its last piece does. Through `EditHistory::remove_piece` the step is followed by the load check: what the piece held and can no longer reach within its limits falls in the same undo step. The same holds for `EditHistory::place`: a piece laid past its limits (a beam too long, a brick in the air) falls at once as an object.

## The material-use hook

There is no inventory in the engine. Applying a placement returns `CommandOutcome::Placed { serial, pieces, report }`, where the `MaterialUse` report lists the voxels written per material, the solid voxels replaced per (old) material, the foliage written over (`foliage`) and the liquid voxels displaced (`displaced`), each per old material; `RemovePiece` returns `CommandOutcome::PieceRemoved(report)` with the recovered material in `replaced`. `World::place_preview` and `World::remove_piece_preview` give the same counts without writing, for a survival mode's cost check and for the tool's preview.

## Objects and the player

A placement whose voxels would overlap a solid voxel of a physics object or a box the caller passes (the player's: `sweep::Aabb`) is refused whatever its overlap mode, with `PlaceRefusal::Object(serial)` or `Mover(index)`. The check reads physics state, which is the authority's, so it runs in the dry run (`place_preview`, and `place_bricks`, which `EditHistory::place` calls), not in `apply_command`: every peer applies what the authority accepted, whatever its own object poses.

## Configuration and extension points

- `patterns.toml` (content pack, required; may be empty): `[[pattern]]` rows with `name`, `family`, the family's parameters and `materials` by name in slot order; an unknown field, a parameter of another family or an unknown material is an error ([extending.md](extending.md#patterns-and-placement)).
- A game's own pattern: implement `Pattern` and register it on `World::patterns` before the first step. Every method must be a pure integer function of the command and the pattern's parameters.
- The report is the hook a survival mode reads; the movers slice is how a game adds its characters' boxes.

## Design choices and what was rejected

- **Core rotates, patterns classify.** A pattern answers "what is at this local point" and never sees the yaw, so every family and every game pattern gets the same deterministic rotation. Rejected: patterns rasterising themselves (rotation maths in every family).
- **Integer trigonometry.** A Taylor series in `i128` fixed point instead of libm, which is not bit-exact across platforms (the workspace forbids `f64::sin` by lint).
- **Leading joints.** Snapping a next placement against the previous one must put mortar between them; leading joints do that without a joint of mortar sticking out on top of a finished wall.
- **Records index their box, not their voxels.** The footprint is recomputed from the pattern on load, so a record stays small and saves need no brick lists.
- **Water displaced by the water core, not deleted.** The water core sees a placement's writes in the change journal and displaces the covered water into its body, so the ledger needs no entry and a pond rises; rejected: pushing water voxels aside in core (core does not know a still voxel's settled level).
- **Drag extents from the pattern.** `Pattern::drag_extent` lets each family (and a game's) say what its units are; rejected: the app knowing family names.
- **The movers check at the authority.** A check inside `apply_command` would make a peer with slightly different object poses refuse what the authority accepted.

## Known gaps

- Snapping, removal and the load check do not depend on brick size; `place/tests_big.rs` tests them with the default pack's 16×8×8 bricks, including a snap to a wall at another yaw: a next slot always carries its record's yaw, whatever the camera faces.
- Snapping chains a slot offset per hop: each hop rounds by at most half a unit (1/512 voxel), tested to stay within 1/8 voxel over 40 hops.
- `placement_has_pieces` counts any built piece voxel inside the box, so a record overlapped by another placement's pieces can outlive its own.
- The tint is an egui overlay near the crosshair, not a GPU view: faces partly hidden by other geometry show whole when their centre is seen.

## Read next

- [building-math.md](building-math.md): the maths.
- [destruction.md](destruction.md): how pieces break at their seams.
- [editing.md](editing.md): the command path, undo and saves.
