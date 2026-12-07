# Changelog

Notable changes to Lithium. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and versions follow
[Semantic Versioning](https://semver.org/); before 1.0, a minor version may
break APIs, saves and content packs.

## [0.1.0] - unreleased

First public release.

- GPU ray traced micro-voxel renderer on wgpu (Vulkan, Metal, DX12) with
  sun and sky lighting, one-bounce global illumination, volumetric clouds
  and fog, and FSR upscaling.
- Streamed world with levels of detail and deterministic, seeded world
  generation.
- Tick-based simulation: water, fire, heat and other material rules.
- Destruction and rigid-body voxel objects.
- Saves, recordings and client/server multiplayer.
- Content packs: materials, generation, rules, tools, sound and look as
  data, with Rust registries for what data cannot express.
