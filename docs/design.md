# Lambda Survival — Design Document

Living document. Update it whenever a design decision is made or changed.

## 1. Vision

A multiplayer voxel survival game for a small group (≤ 4 concurrent players), in the spirit of
pre-Adventure-Update Minecraft: quiet, open-ended, exploration and building first.

Pillars:

- **Purposeful large builds.** Progression is gated by machines built *in the world*
  (bloomery → bellows-fed blast furnace → water-wheel trip hammer …), not by recipes in a grid.
- **Mechanisms.** Two separate systems:
  - *Mechanical power* (shafts, gears, belts, water wheels, windmills) drives machines.
  - *Signals* (redstone-like logic) carry information, and must work over arbitrary distances
    (telegraph lines).
  - No full automation: mining and building stay manual. Machines process; players haul.
- **Exploration and multiple bases.** Resources depend on region. Geology determines ores, and
  climate determines plants and materials. Real-world associations are the default inspiration
  (tin in granite, coal in sedimentary basins, rubber in the tropics …), and real-world
  cultures inspire the fantastical elements.
- **Upgradable worlds.** New content must appear in existing worlds without regenerating them.

## 2. World geometry

- **Axes: x = east, y = north, z = up** (right-handed, as in maps and physics). Horizontal pairs
  are always `(x, y)`.
- The world is a **cylinder**: X wraps around (east–west), and Y is bounded by impassable polar
  ice walls.
- Height range: **−256 ≤ z < 256** (fixed, 512 blocks).
- **Chunks are 32 × 32 columns**, made of 16 cubic sections of 32³. The size comes from a single
  constant (`CHUNK_SHIFT`), and all code derives from it.
- Default size: circumference **65536** blocks in X; Y from −16384 to 16384, with y = 0 the
  equator. That's about a 4 h walk around the world and about 1 h from the equator to a pole.
  The size is a per-world parameter, stored in the world metadata. Travel should be a
  logistical challenge, so vehicle speeds and carrying capacity must stay modest.
- **Equal-area latitude:** `sin(latitude) = y / y_max` (a Lambert cylindrical projection). Each
  climate band covers the share of the world it would on a sphere; the polar regions beyond
  ±66.5° take about 8%.
- Planned later: local time from longitude (sun position depends on x), seasons from latitude.

### Coordinate conventions

- Block and chunk X coordinates are **canonical**: block x ∈ [0, W) and chunk x ∈ [0, W/32).
  Every world-facing API canonicalises its inputs through `WorldShape`.
- Distances and relative offsets in X must use `WorldShape::delta_*`, which returns the shortest
  signed offset around the cylinder.
- The client renders relative to the camera using wrapped deltas, so the seam is invisible.
- Entity positions are `f64`. Rendering uses camera-relative `f32`.
- Procedural noise must be periodic in X with period W (periodic lattice noise).
- Continent-scale generation data must be computed lazily at coarse resolution and cached.
  The world is too big to precompute.

## 3. Architecture

A Cargo workspace. Crates depend only on the public APIs of crates below them.

```
lambda_client ──┐
                ├──> lambda_server (lib) ──> lambda_worldgen ──┐
lambda_server ──┘          │                                    ├──> lambda_core
   (bin)                   └──> lambda_save ────────────────────┘
                           (lambda_protocol: later, shared by client/server)
```

| Crate             | Responsibility |
|-------------------|----------------|
| `lambda_core`     | Coordinates and world shape, block and item registries, the content loader, chunk data structures. No I/O apart from parsing embedded content. |
| `lambda_save`     | World metadata, chunk serialisation (codec + migrations), the chunk store backend. |
| `lambda_worldgen` | The `WorldGenerator` trait, generation passes, and the noise and climate/geology models. |
| `lambda_server`   | The authoritative simulation: loaded world, chunk loading/generation/saving, players, ticking. A library plus a dedicated-server binary. |
| `lambda_protocol` | (Milestone 5) The network message definitions. |
| `lambda_client`   | (Milestone 3+) Rendering (wgpu + winit), input, UI. Single-player runs an internal server. |

The server is always authoritative. Single-player is just a local server, so multiplayer is
never retrofitted.

Target platforms: Linux and Windows.

## 4. Content: blocks and items

- Static block and item properties live in RON files under `assets/content/`. They are
  embedded into the binaries at compile time, so a release is a single executable.
- **Adding a plain block** = one entry in `assets/content/blocks.ron` plus a texture. Blocks
  that need behaviour also get a Rust implementation registered by block id (behaviour hooks:
  milestone 4+).
- Blocks are identified by **string ids** (`"granite"`). At runtime each block *state* gets a
  dense `u16` id (`BlockState`). The numbering is per process and never persisted.
- Block properties (e.g. `axis=x|y|z`) multiply out into states, mixed-radix, with each block
  owning a contiguous state range. The on-disk name of a state is `id[prop=value,...]`.
- `aliases` on a block definition let it be renamed without breaking saves.
- Hot per-state flags (opaque, solid, light emission …) are stored in flat arrays indexed by
  state, for meshing and lighting performance.
- Every block gets an item automatically unless `item: false`. Extra items go in
  `assets/content/items.ron`.

## 5. Chunk data

- `Section`: either `Uniform(state)` (common for air and deep stone, 2 bytes) or a
  `Dense(Box<[BlockState; 32768]>)` array (64 KB). Index = `z << 10 | y << 5 | x`, so
  horizontal layers are contiguous.
- Each section has an optional 32768-bit (4 KB) **"modified" mask**: set whenever a block is changed by
  anything other than world generation. World-upgrade passes only touch unmodified (natural)
  blocks.
- Each column has a **generation record**: `pass id → version` for every generation pass applied
  to it.

## 6. Save format

```
<world>/
  world.ron      # WorldMeta: format version, seed, shape, generator info, game time
  chunks.redb    # chunk store (redb, ACID, pure Rust), key = (chunk x, chunk y)
```

- Chunk blob = `u16 data version (LE)` + LZ4-compressed postcard-encoded `ChunkRecord`.
- `ChunkRecord` holds a per-column **palette of state names**, so the save never depends on
  runtime ids. Sections are uniform (one palette index) or dense (u8 or u16 indices).
- Unknown block names load as the `missing` block and log a warning. Unknown property values
  fall back to the property default.
- Each blob carries its data version; `lambda_save::codec` migrates old versions on load.
- The store sits behind a `ChunkStore` trait, so the backend can be swapped.

## 7. World generation and upgrades

Generation is a fixed sequence of **passes**, each with a stable id and a version:

1. `regions`: continental layout, climate (latitude-based), geology (rock provinces).
   Computed at large scale and cached; not stored in chunks.
2. `terrain`: base shape, rock layers, water level.
3. `caves`
4. `ores`: depend on geology.
5. `surface`: soil, vegetation (depends on climate).
6. `structures`

Rules:

- Every pass is a **pure function** of (seed, world shape, chunk position, data from earlier
  passes). It never depends on generation order or on neighbour state, so features that cross
  chunk borders are computed deterministically from the seed on every side.
- **Terrain is frozen** once real worlds exist. Changing it would create seams at chunk borders,
  so the `regions` and `terrain` passes must be right before the first long-lived world.
- **Later passes can be retrofitted.** When a chunk loads and its generation record shows an old
  version (or a missing pass), the upgrader runs the new or changed pass in "retrofit" mode:
  it may only replace blocks whose modified bit is clear, and structures are only placed where
  their whole footprint is unmodified.
- During development (before the worldgen milestone), a throwaway `dev` generator is used.
  Worlds made with it are disposable.

## 8. Long-distance networks (future)

Signal and mechanical-power networks are **compiled into graphs** when the blocks forming them
are placed or changed. The server simulates the graph directly, without loading the chunks it
passes through. A 5 km telegraph wire therefore costs the same as a 5-block one. Chunk loading and
block-update code must not assume that simulation requires loaded chunks.

## 9. Milestones for v0.1

1. ~~Workspace, registries, chunk storage, save format.~~ Done.
2. Server world container: chunk loading/generation/saving around players, ticking skeleton. ← *next*
3. Client renderer: window, chunk meshing, texture atlas, lighting (sky and block), fog, day/night.
4. Player: movement and physics, breaking and placing blocks, inventory, basic crafting.
5. Networking: dedicated server plus multiple clients, persistence of players.
6. World generation: regions/climate/geology, terrain, caves, ores, vegetation, plus a debug
   map viewer.

Survival mechanics (health, hunger, mobs) are out of scope for v0.1.

Every major change is followed by a code review and refactoring pass.
