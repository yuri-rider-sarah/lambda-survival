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
lambda_client ──┬──────────────────────────> lambda_protocol ──┐
                └──> lambda_server (lib) ──┬─> lambda_protocol  │
lambda_server (bin) ──┘                    ├─> lambda_worldgen ─┼──> lambda_core
                                           └─> lambda_save ─────┘
```

| Crate             | Responsibility |
|-------------------|----------------|
| `lambda_core`     | Coordinates and world shape, block and item registries, the content loader, chunk data structures, and rules shared by client and server: physics, inventories, breaking and placing. No I/O apart from parsing embedded content. |
| `lambda_save`     | World metadata, chunk serialisation (codec + migrations), the chunk store backend. |
| `lambda_worldgen` | The `WorldGenerator` trait, generation passes, and the noise and climate/geology models. |
| `lambda_server`   | The authoritative simulation: loaded world, chunk loading/generation/saving, players, ticking. A library plus a dedicated-server binary. |
| `lambda_protocol` | Client/server messages and transports (in-process now; network in milestone 5). |
| `lambda_client`   | Client world copy with lighting, rendering (wgpu + winit), input. Single-player runs an integrated server on a background thread. |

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
- Hot per-state data (opaque, solid, render layer, light emission and absorption) is packed
  into 4 bytes per state in a flat array, for meshing and lighting performance.
- **Render layers:** `Solid` (opaque), `Cutout` (fully transparent pixels: leaves, glass,
  plants) and `Translucent` (blended: water, ice). Non-opaque blocks default to `Cutout`.
- `light_absorption` (0–15, in steps of 1/16) dims light passing through a non-opaque block
  (leaves 1, water 0.45). Water's is physical: light crossing a few metres of lake water loses
  about 10% of its luminance per metre, which is 0.45 levels of ×0.8.
- Content files enable RON's `implicit_some`, so optional fields are written without `Some(…)`.
- Every block gets an item automatically unless `item: false`. Extra items go in
  `assets/content/items.ron`, with a 16×16 texture in `assets/textures/item/` (named after
  the item unless `texture` says otherwise).
- `replaceable` blocks (air, water, tall grass) give way to a block placed into them.
- Textures are named by folder and file: `block/granite`, `item/stick`, `misc/breaking`. All
  are embedded at build time into one texture array.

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

## 8. Server runtime

- **The tick thread owns the world** (`World`: loaded columns in a hash map) and accesses it
  without locks. It runs at **60 ticks per second**.
- **Time:** the tick (1/60 s, `lambda_core::time`) is the fixed unit of game time. All durations
  and saved timestamps are in ticks. If 60 Hz proves too expensive, a reduced-rate option
  would step the server less often and advance several ticks per step, with per-step effects
  scaled, so saved times and rules keep their meaning.
- **Network update rate** (milestone 5) is a separate setting. A dedicated server may send
  state to clients less often than it simulates (e.g. 20–30 Hz), while single-player keeps
  the full rate.
- **Tickets** (a centre and a radius in chunks) express interest: one per player, plus the
  always-loaded spawn area. Wanted chunks are loaded nearest-first. Loaded chunks stay while
  within the radius + 2, which avoids thrashing at borders.
- **Background I/O** (`io` module):
  - A worker pool loads chunks from the store, or generates them if they're missing.
    Generator panics are caught.
  - One save thread encodes chunks and writes them in batched transactions, retrying on failure.
- **Copy-on-write snapshots:** columns live in `Arc`s. Saving shares the `Arc` with the save
  thread, and a write during the save copies the column (`Arc::make_mut`). Autosaving costs
  almost nothing on the tick thread.
- **No stale reads:** a chunk queued for saving stays in memory until the write is confirmed.
  Re-requesting it in the meantime returns that copy instead of reading the store.
- Chunks are saved on unload (if dirty), on autosave (every 60 s) and on shutdown. Ctrl+C and
  the `stop` command both shut down gracefully.
- Freshly generated chunks are saved, so later generator changes don't alter visited areas.
  An unwanted freshly generated chunk is dropped, since generation is deterministic.
- Load failures:
  - A **corrupt** blob is quarantined to `<world>/corrupt/` and the chunk is regenerated.
  - **I/O errors** leave the chunk unavailable (it is never overwritten).
  - A **newer data version** stops the server.
- `WorldMeta` (seed, shape, game time) is owned by the server and written on every save.
- Chunk loading is independent of simulation. Future network simulation (§11) must not keep
  chunks loaded.

### Clients

- Clients connect through `ServerHandle::connect_local` (in-process) and the `lambda_protocol`
  messages. A client says `Hello` (with its name and load radius) and receives `Welcome`
  (world shape, time, spawn).
- Each player holds a streaming ticket at their position. Loaded chunks within the load radius
  are sent nearest first, at most 16 per tick per client. Chunks beyond radius + 2 are unloaded
  on the client.
- Block changes are logged by `World` and broadcast each tick to clients that have the chunk.
  Time is re-synchronised every second.
- Messages carry runtime block and item ids, so both sides need identical content (to be
  verified by the network handshake).
- Players are described by a `Pose` (feet, body state, eyes, look direction). Clients send it
  every 100 ms and before every action, so the server judges each action from where the player
  was when taking it.

### Players and loose items

- Each player has an inventory on the server (`player` module), which is authoritative. Player
  actions (see §10) are checked: the block must be in reach, breakable or targetable, the held
  item must place a block, and a solid block must not land in any player's box. Positions
  themselves are still trusted (until milestone 5).
- Breaking a block next to a liquid (beside or above) fills it with the liquid. This is a stand-in
  until liquids flow; without it, digging by water would leave air pockets in it.
- **Loose items** (`items` module) are entities: thrown with Q, or dropped when something
  doesn't fit in the inventory (a broken block's drop, the stack carried when the inventory
  screen closes, `give`). Those are dropped without velocity above the middle of the block the
  player stands on (under their box, nearest their feet), so they land on the player's level
  instead of flying off a ledge. They follow `physics::step_item` (gravity, kinetic
  friction on the ground, drag, slow sinking in liquids, lifted out of blocks placed on them),
  only in loaded columns. A player picks one up when within 1 block horizontally and 0.5
  vertically of their box, 2 s after it was thrown. They despawn after 5 minutes.
- Clients are told about loose items in the chunks they have (added, moved, removed) and about
  their inventory whenever it changes.
- Not saved yet: inventories (with player persistence, milestone 5) and loose items are lost
  when the server stops.
- The console's `give <item> [count]` gives every player items (the client's `--give` does the
  same for screenshots).

## 9. Client

- **World copy** (`world`): received columns plus light. The client computes lighting itself.
  - Sky light (high byte) and block light (low byte), each 0–15 levels in steps of 1/16
    (`LIGHT_STEPS`, so blocks can absorb fractions of a level), stored per section (uniform
    or dense).
  - Light spreads by breadth-first search, losing 1 level per block plus the entered block's
    absorption. Full sky light travels straight down without loss through blocks that don't
    absorb. Sky light sinking into a liquid from full sky, or going down within one, loses
    only the liquid's absorption: daylight dimming with depth, as in a lake. The initial
    straight-down pass of a new column follows the same rules as later updates, so editing
    blocks never changes light that it shouldn't; it also seeds dimmed cells (under leaves,
    in water) so their light reaches sideways into pockets.
  - The light engine is the single source of brightness: the renderer only adds colour and
    direction (faces, the sun), so gameplay and what's drawn agree.
  - Block changes update light incrementally (removal, then refill).
  - Light crosses column borders. A newly loaded column pulls light in from its neighbours.
- **Meshing:**
  - A section is meshed only when its column and all 8 neighbouring columns are loaded.
    Each column is marked exactly once, when it becomes meshable.
  - The main thread copies a padded 34³ snapshot (block and light). Worker threads build
    quads with per-vertex smooth lighting and ambient occlusion.
  - Vertices are packed into 8 bytes. Each records how far below a liquid surface it is
    (counting the liquid stacked above, up to 62 blocks, including above the section), so a
    block change above water remeshes the water's sections below it.
- **Rendering** (wgpu):
  - **Principle:** where it's reasonable, visuals simulate the real physics (light transport,
    optics) with simple models, rather than hand-tuned looks. Constants are physical quantities
    (optical depths, absorption coefficients, refractive indices) near real values, and the
    look follows from them. Examples: sunlight and sky below, and the view under water.
  - Block textures live in a 16×16 texture array with mipmaps (no atlas bleeding).
  - Terrain is drawn per section with a camera-relative origin, so the X wrap is invisible.
  - Depth is reversed with an infinite far plane.
  - Each frame draws the sky first, then the solid, cutout and translucent passes
    (translucent back to front).
  - Fog uses horizontal distance. It ends at the view distance and is at most 4 chunks deep.
- **View vs load radius:** the view radius is the distance actually rendered. The client asks
  the server for `view radius + LOAD_MARGIN` (3) chunks. Meshing a column needs its 8
  neighbours, and chunk selection uses chunk-centre distances, which together cost up to
  2 + √2 chunks at the edge. A test checks the coverage.
- **Sun and seasons** (`sky.rs`):
  - Local time of day depends on longitude.
  - The axis is tilted 23.44° (as on Earth) and a year is 80 days. The sun's declination
    swings with the seasons, which gives solstices and equinoxes, day length that varies with
    latitude, and midnight sun / polar night beyond the polar circles (±66.6°).
  - A day is 20 minutes. The world starts 8 days into northern spring.
  - The sun is a square, its edges kept parallel to its path (via the celestial pole axis).
- **Sunlight** follows a simple physical atmosphere model instead of hand-tuned ramps:
  - **Beam:** the sun's light is attenuated per colour channel by `exp(-optical_depth ×
    air_mass)`. Air mass comes from the Kasten–Young formula (1 at the zenith, about 38 at the
    horizon), and the optical depth is larger for blue (Rayleigh scattering). So the low sun
    is dimmer and orange to red. The sun disc, its halo and the sunset glow all use this colour.
  - **Sky (ambient) brightness:** sunlight per unit of ground area (∝ sin elevation) × the
    fraction scattered (1 − transmittance) × √transmittance (the scattered light crosses
    about half the atmosphere again). Ambient light and sky colours scale with it, so
    sunrise and sunset are dim. Below the horizon, twilight fades over 6° (civil twilight).
  - **Surfaces** open to the sky get ambient light weighted by how much of the sky dome they
    face (tops most), plus the beam in proportion to how squarely they face the sun.
  - **Shade:** direct sun needs full sky light (an open view straight up). Surfaces at sky
    light 14 or less (under leaves, overhangs) are in shade. Shadow edges blend because
    vertex light averages several blocks. These are not angle-dependent cast shadows; those
    would need shadow mapping.
  - Block light (torches) uses fixed per-face shading.
- **Sky:** a zenith-to-horizon gradient, plus the sunrise/sunset glow on the sun's side of the
  horizon. Fog takes the sky colour in its direction, so it picks up the glow too. The sun is
  clipped at the horizon.
- **Water** (`shaders/water.wgsl`; `render::underwater` finds the water around the camera).
  The same effects apply looking from above the surface and from below:
  - **Light under water:** brightness comes from the light engine (daylight and torchlight
    dimmed by water's absorption). The shader colours it: water absorbs red fastest and blue
    slowest (as in a clear lake), so light turns blue-green with the distance it crossed,
    tinted at constant luminance. For daylight that is the vertex's depth below the surface;
    for torchlight, the distance its fading implies, assuming it came all the way through
    water. The sun shines down steeper (refracted at the surface), and counts as direct where
    the light came straight down from open sky. So lakebeds are lit by dimmer, blue-green
    light, and shallows over sand look turquoise.
  - **Extinction:** along the part of each view ray in water, what lies behind dims as
    `exp(-extinction × length)` (Beer–Lambert). Visibility is about 25 blocks. From above, the
    path starts at the surface (from the fragment's depth); from below, at the camera, up to the
    camera's surface plane if the ray leaves through it.
  - **In-scattering** gives the water its own colour: light scattered towards the viewer along
    the ray. Daylight dims with depth, so the water is brighter towards the surface; the
    integral along the ray is closed-form. Torchlight at the camera counts too (the brighter
    one wins, as in block lighting).
  - **The surface** is the water texture: a thin, light blue film that marks the boundary,
    drawn from both sides (liquids get inner faces, each outer face again, reversed). Tried and
    dropped, as they look wrong in the game: Snell's window (refraction squeezing the sky into
    a cone overhead, with a mirror around it) and Fresnel reflections of the sky (too bright at
    noon, and showing the sky where a hill should be reflected).
  - Simplifications: no waves, caustics or light shafts; a view ray is taken to cross the
    surface only once.
- **Player movement** (`lambda_core::physics`, shared with the server for later validation):
  - The player is a 0.6 × 0.6 × 1.8 box with eyes at 1.62 when upright, and 0.6 × 0.6 × 0.9
    with eyes at 0.8 when lying (swimming or crawling; boxes don't rotate, so a short box
    stands in for the lying body).
  - Each step integrates velocity, then moves one axis at a time (Z first), stopping at solid
    blocks, so the player slides along walls. Unknown (unloaded) blocks count as solid.
  - Walking accelerates towards 4.3 blocks/s, with weaker control in the air. A jump rises
    1.25 blocks. Gravity is 32 blocks/s². If Space is held from a jump's start until it
    touches down, the next jump waits 0.1 s after touchdown, so holding Space a moment too
    long doesn't jump twice. Releasing it at any point lifts the wait, so pressing it again
    jumps straight away on landing.
  - **State machine** (`BodyState`, in `physics::state`; the box depends on the state).
    Prefer explicit states like this to piles of conditions on velocity or position.
    - *Standing* (upright): on the ground, falling, sinking or wading.
    - *Jumping* (upright): from a jump's start until it touches down (on the ground, back
      into a liquid from the air, or against a ceiling). No jumping again or lying down
      meanwhile, so a jump under way isn't boosted.
    - *Swimming* (lying, only in a liquid): while swimming up (Space) or diving (Shift).
      Lying down keeps the eyes level (but no higher than floating). Swimming up never
      lowers the eyes: where lying down would (shallows, where a swimmer floats lower than
      a stander's eyes), the player stays standing and Space jumps. Diving lies down at the
      float depth there instead. Letting go stands up with the eyes level (unless the floor
      is in the way), once there's room.
    - *Crawling* (lying, only out of liquids): Shift on the ground lies down with the feet
      put; letting go stands up once there's room. Crawling is slower (1.5 blocks/s), can't
      jump, and a crawler on the ground doesn't move anywhere without ground within half a
      block below, so they stop at edges (sliding along them) instead of falling off, unless
      they hold Space to drop down. A swimmer leaving the liquid crawls if Shift is held or
      there's no room to stand, and stands otherwise; a crawler entering a liquid swims.
    - *Climbing out* (lying): a swimmer's jump out of a liquid (see below). Lying, so it fits
      under overhangs. It lands crawling if Shift is held or there's no room to stand, and
      standing otherwise.
    - So players pass through one-block gaps (diving into ones underwater, crawling on land)
      and stay low in one-high spaces until they reach headroom. The client glides the
      camera to the new eye height (time constant 0.08 s).
  - **In liquids** (the block's `liquid` flag), in any state: reduced gravity, drag and
    slower movement. Holding Space acts like buoyancy for swimmers: a critically damped
    spring towards a float depth, so they rise and settle without bouncing. At the float
    depth the swimming box is half under (bottom 0.45 below the surface, eyes 0.35 above it)
    and clears the floor of one-deep shallows. Swimming up from the ground (or the bottom,
    lying down to do so) kicks off it: a one-time upward push at a jump's speed times the
    liquid speed factor, which drag and gravity take back to swimming speed within about a
    block. The same factor (0.58) sets swimming speed from walking speed. Holding Shift dives (extra downward
    acceleration). Submersion follows the liquid up to its surface (up to 3 blocks), not
    just the blocks the box overlaps.
  - **Getting out** is by jumping, the same jump as on land (slowed a little by drag while
    in the liquid), so nothing higher than a jump is reachable. In a liquid, standing or
    swimming (which climbs out lying), Space jumps when standing on the bottom of shallows,
    or when pushing against a wall with a dry bank level with the surface, feet at most 1
    block under (the floor of one-deep shallows, from which the jump still clears the
    bank). So a player sinking into shallows
    next to a bank jumps out without touching the bottom. Banks a block above the surface
    aren't reachable: only a body falling back near the surface could reach them, and that
    would be a double jump. Elsewhere, against plain walls or underwater, Space just swims
    up.
  - The body state is sent to the server with the player's pose (it sets the box the server
    checks block placement and item pickup against).
  - The client steps physics at the 60 Hz tick rate and interpolates the camera between
    ticks. It doesn't simulate while the player's own column is unloaded.
  - F toggles free flight (debug). Screenshot mode always flies.
  - For now the server trusts the client's position.
- **Input** has three layers:
  - Reading keys and mouse buttons (client `input`): each maps to an action (one each, in
    `BINDINGS`), and `Controls` records which actions are held and in what order they were
    pressed. Key repeats don't count as presses. Losing focus releases everything.
  - Opposing pairs resolve the same way everywhere: the most recently pressed of the held
    ones wins (W, A, then D walks forward-right; releasing D goes back to forward-left).
  - Meaning depends on context: up and down (Space, Shift) reach the physics as
    `physics::UpDown`, which keeps both held states and which was pressed last. Flight,
    swimming and standing use whichever was pressed last; crawling uses both (down keeps
    crawling, up drops off a ledge).
- **Items in the world** (`render::items`, `shaders/items.wgsl`): blocks are cubes with their
  faces' textures; other items, and blocks drawn as crossed quads (torches), are sprites
  extruded one pixel deep. Loose items are drawn at their physics size (sprites a little
  bigger), turning slowly and bobbing so they catch the eye. They are lit like terrain: the
  light engine's levels in their block, the same sun and sky, the same water optics. The held
  item is drawn in the bottom right, lit by the light at the eyes, in a pass of its own over
  everything (so it never sinks into walls); it dips forward with each swing of the arm.
- **The block aimed at** gets a thin outline, and while it is being broken, cracks: a pixel-art
  pattern (`misc/breaking`) whose alpha says when each pixel appears, multiplied over the block
  so the cracks read as shadowed gaps in any light.
- **Interface** (`ui` for layout and hit-testing, `render::ui` for drawing): pixel art at a
  whole-number scale, the largest that leaves at least 320 × 240 interface pixels. A crosshair
  (inverting the colour behind it, so it shows against anything) and the hotbar while
  playing. The inventory screen (E) shows the 4 × 9 grid with the hotbar
  row set apart, the stack carried on the cursor, and the hovered item's name. Block icons are
  true isometric cubes as tall as the icon; other icons are flat. Stack counts sit in the icon's
  bottom right, with a shadow to the right and below reaching into the slot's border. Text uses a built-in 5 × 7 pixel font.
- **Development aids:**
  - `--screenshot <png>` renders off-screen once the view has loaded. Pose and time are set
    with `--pos`, `--look`, `--time-of-day`, `--day-of-year` and `--size`. `--hud` adds the
    interface (hotbar, held item, the block aimed at), `--inventory` the inventory screen, and
    `--give item[:count]` gives items first.
  - Textures are hand-written pixel art (palette + 16 rows of characters) in
    `assets/textures/src/*.txt`, converted to PNGs by `tools/pixelart.py`. Edit the text
    source, or replace a PNG directly and remove its source entry.
- Server messages about columns wait in a backlog (`backlog`): columns are applied within a
  time budget per frame, and a block change waits only if messages about its own column are
  still waiting. Everything else (block changes in columns already applied, inventories,
  items, time) takes effect at once, so breaking a block right after joining doesn't wait for
  the world to finish loading.
- Known cost: lighting a new column takes about 3 ms on the main thread (time-budgeted per
  frame). Move it to workers if loading becomes a bottleneck.

## 10. Player actions: inventory, breaking and placing

The rules are in `lambda_core` (`inventory`, `interaction`, `raycast`), so the client predicts
and aims with exactly the rules the server checks.

- **Inventory:** a 4 × 9 grid of stacks (64 per stack unless the item says otherwise), numbered
  from the top left; the bottom row is the hotbar. The player holds the selected hotbar slot's
  item, or nothing (key 0). Keys 1–9 and the mouse wheel select. Items picked up or broken go
  onto stacks of the same item first, then into the first empty slot, so the hotbar fills
  last.
- **Inventory screen:** the left button picks up, puts down, merges or swaps stacks; the right
  button picks up half or puts down one. Clicking outside the panel throws the carried stack
  (left) or one of it (right). Closing the screen puts the carried stack back (what doesn't fit
  is dropped at the player's feet).
- Inventory actions are numbered. The client applies them at once and sends them; the server's
  inventory says which it includes, and the client re-applies the rest on top
  (`client::inventory`), so the screen never waits for the server.
- **Aiming:** a ray from the eyes (Amanatides–Woo grid traversal) finds the first block drawn
  that isn't a liquid, within **4.5 blocks** (`REACH`). The server accepts a block if any point
  of it is in reach of the eyes.
- **Breaking:** hold the left button on a block for its break time, `hardness × 0.75 s`
  bare-handed (granite 1.5 s, dirt 0.4 s; tools later). Looking away restarts it. After breaking a block that
  breaks instantly, the next break waits 0.25 s, so holding the button through plants doesn't
  mow them all; other blocks need no pause. The
  client times breaking and sends the block; the drop (`Drops`) goes into the inventory, or is
  dropped at the player's feet if it doesn't fit.
- **Placing:** the right button places the held block against the face aimed at, or into the
  block aimed at if that is replaceable (tall grass); repeated every 0.2 s while held. Blocks
  with an `axis` property take the face's axis (logs). Not into a player's box, for solid blocks.
- **Throwing:** Q throws one of the held item, Ctrl+Q the stack: from just below the eyes at
  5 blocks/s along the look direction plus 1.5 upward.
- Not yet: break-time checks on the server, prediction of block changes (the client waits for
  the server's change), support for blocks that need it (torches, plants stay when the block
  below goes).

## 11. Long-distance networks (future)

Signal and mechanical-power networks are **compiled into graphs** when the blocks forming them
are placed or changed. The server simulates the graph directly, without loading the chunks it
passes through. A 5 km telegraph wire therefore costs the same as a 5-block one. Chunk loading and
block-update code must not assume that simulation requires loaded chunks.

**Signal timing.** Circuits are not limited by the world tick:

- Gate and wire delays are measured in logic steps finer than a tick. Within each world tick,
  the network simulation processes signal events in time order. The result is deterministic
  and independent of the order the server processes things in.
- **World-facing effects** (lamps, pistons, machine inputs) are applied at tick boundaries, so
  at most 60 Hz. A lamp display can therefore animate at 60 fps.
- Long wires (telegraph) can have length-dependent delay, so signals are fast but not
  necessarily instantaneous across the planet.

## 12. Milestones for v0.1

1. ~~Workspace, registries, chunk storage, save format.~~ Done.
2. ~~Server world container: chunk loading/generation/saving around players, ticking skeleton.~~ Done.
3. ~~Client renderer: window, chunk meshing, textures, lighting (sky and block), fog, day/night.~~ Done.
4. ~~Player: movement and physics, breaking and placing blocks, inventory.~~ Done.
5. Networking: dedicated server plus multiple clients, persistence of players (and their
   inventories). ← *next*
6. World generation: regions/climate/geology, terrain, caves, ores, vegetation, plus a debug
   map viewer.
7. Basic crafting (moved after world generation, which decides what materials exist).

Survival mechanics (health, hunger, mobs) are out of scope for v0.1.

Every major change is followed by a code review and refactoring pass.
