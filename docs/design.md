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
  - *Power is a resource* (from steam and electricity on): everything that does work draws power, which
    has to be generated somewhere, so that growing means building out what supplies it.
  - No full automation: mining and building stay manual. Machines process; players haul.
- **Exploration and multiple bases.** Resources depend on region. Geology determines ores, and
  climate determines plants and materials. What progression needs is found in modest amounts in
  every region; bulk deposits and the better materials belong to particular ones. Real-world associations are the default inspiration
  (tin in granite, coal in sedimentary basins, rubber in the tropics …), and real-world
  cultures inspire the fantastical elements.
- **Upgradable worlds.** New content must appear in existing worlds without regenerating them.

## 2. World geometry

- **Axes: x = east, y = north, z = up** (right-handed, as in maps and physics). Horizontal pairs
  are always `(x, y)`.
- The world is a **cylinder**: X wraps around (east–west), and Y is bounded by impassable polar
  ice walls.
- Height range: **−512 ≤ z < 1024** (fixed, 1536 blocks; 1 block = 1 m, sea level z = 0).
  The highest peaks reach about 600–750 m (most ranges 200–500 m), leaving room above; ocean floors go
  down to about −300, with crust below for mining. Air and deep stone sections are uniform, so
  the height costs little to store or send. (Lighting a column starts its sky light below the
  highest non-air section, and takes in light from its neighbours only where it can raise
  its own, so open sky costs nothing.)
- **Chunks are 32 × 32 columns**, made of 48 cubic sections of 32³. The size comes from a single
  constant (`CHUNK_SHIFT`), and all code derives from it.
- Default size: circumference **65536** blocks in X; Y from −16384 to 16384, with y = 0 the
  equator. That's about a 4 h walk around the world and about 1 h from the equator to a pole.
  The size is a per-world parameter, stored in the world metadata. Travel should be a
  logistical challenge, so vehicle speeds and carrying capacity must stay modest.
- **Equal-area latitude:** `sin(latitude) = y / y_max` (a Lambert cylindrical projection). Each
  climate band covers the share of the world it would on a sphere; the polar regions beyond
  ±66.5° take about 8%. Local time of day depends on longitude (X), and seasons follow axial
  tilt and latitude (§9).

### Coordinate conventions

- Block and chunk X coordinates are **canonical**: block x ∈ [0, W) and chunk x ∈ [0, W/32).
  Every world-facing API canonicalises its inputs through `WorldShape`.
- Distances and relative offsets in X must use `WorldShape::delta_*`, which returns the shortest
  signed offset around the cylinder.
- The client renders relative to the camera using wrapped deltas, so the seam is invisible.
- Entity positions are `f64`. Rendering uses camera-relative `f32`.
- Procedural noise must be periodic in X with period W (periodic lattice noise).
- Continent-scale generation data comes from a planet simulation on a grid of 16-block
  cells, run once at world creation and stored (§7). Blocks are generated lazily, per chunk.

## 3. Architecture

A Cargo workspace. Crates depend only on the public APIs of crates below them.

```
lambda_client ──┬──> lambda_net ──┐
lambda_server ──┘                 └──> lambda_engine ──┬─> lambda_worldgen ─┐
                                                       └─> lambda_save ─────┴──> lambda_world
lambda_mapview ──> lambda_worldgen, lambda_save
```

(The client and server also use `lambda_engine` and `lambda_world` directly.)

| Crate             | Responsibility |
|-------------------|----------------|
| `lambda_world`    | The world's data model: coordinates and world shape, block and item registries (and item stacks), the content loader, chunk data structures, time units. No rules, no I/O apart from parsing embedded content. |
| `lambda_save`     | World metadata, chunk serialisation (codec + migrations), the chunk store backend. |
| `lambda_worldgen` | The planet simulation (tectonics, climate, erosion, drainage, soils, placers) and its stored data, the `WorldGenerator` trait, and chunk generation (§7), including regeneration for world upgrades. |
| `lambda_engine`   | The world and everything that happens in it (§8): opening worlds (with their planet, generator and upgrade), loaded columns and their light, chunk loading/generation/saving, the rules (physics, inventories, breaking and placing), players and their actions, entities (loose items), ticking. Also the client's predicting `Replica` (§12). |
| `lambda_net`      | Multiplayer (§12): the protocol, links (QUIC, or in memory with simulated latency), the server's host and the client's remote session. |
| `lambda_server`   | The dedicated server: an engine ticking on its own, with a console, hosting players over QUIC. |
| `lambda_client`   | The interface (§9): window, input, rendering (wgpu + winit), sky, the inventory screen. Single-player runs an engine in the same process. |
| `lambda_mapview`  | The debug map viewer (§7). |

**Engine and interface.** The engine owns the world and its rules; the interface only
handles what the player sees and does. It reads the engine's world directly (meshing,
drawing), sets the player's controls, and passes on inventory clicks; it interprets nothing it
doesn't need to. Single-player is the interface on top of one authoritative engine, so it has
no synchronisation to get wrong. Multiplayer (§12) adds a server engine and predicting client
engines behind the same interface.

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
  into 6 bytes per state in a flat array, for meshing and lighting performance.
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
  anything other than world generation. World upgrades only touch unmodified (natural)
  blocks.
- Each column records the **generator version** that generated (or last upgraded) it (§7).

## 6. Save format

```
<world>/
  world.ron        # WorldMeta: format version, seed, shape, generator version, game time
  planet.bin       # the planet simulation's result (§7): versioned raw binary + LZ4, frozen once created
  chunks.redb      # store (redb, ACID, pure Rust): table `chunks`, key = (chunk x, chunk y);
                   # table `players`, key = player name; table `state`, key = 0 (`WorldStateRecord`:
                   # game time and loose items, committed atomically with chunks and players)
  server_cert.der  # persistent self-signed QUIC certificate & key (dedicated server only)
  server_key.der
```

- Chunk blob = `u16 data version (LE)` + LZ4-compressed postcard-encoded `ChunkRecord`.
- `ChunkRecord` holds a per-column **palette of state names**, so the save never depends on
  runtime ids. Sections are uniform (one palette index) or dense (u8 or u16 indices).
- Unknown block names load as the `missing` block and log a warning. Unknown property values
  fall back to the property default.
- Each blob carries its data version; `lambda_save::codec` migrates old versions on load.
- Player blob = `u16 data version (LE)` + postcard-encoded `PlayerRecord`
  (`lambda_save::player`): feet, look, body state and flight by name, and the inventory with
  items by name. Unknown items are dropped and oversized stacks shrunk on load, with a
  warning; a stack carried on the cursor goes back into the inventory.
- A blob that can't be decoded (chunk or player) is quarantined to `<world>/corrupt/`.
- The store sits behind a `Store` trait, so the backend can be swapped. Writes come in
  batches, each one transaction.

## 7. World generation and upgrades

World generation (milestone 6) has two stages: a **planet simulation** that runs once, when the
world is created, and **chunk generation**, which turns the planet's data into blocks as chunks
are first needed.

### Scale

- Locally, 1 block = 1 m, horizontally and vertically. Local processes (erosion, rivers,
  evaporation) are simulated at that real scale with real constants. (Height's effect on the
  climate is the exception: it is scaled, see below.)
- The planet is tiny (65 km around by default). Planet-wide geometry is sized so that a player
  finds variety within reach: the default world has about four times Earth's count of plates
  (~60) and continents (~25), each a quarter of the area Earth's shrunk with the planet would
  cover, with climate bands by latitude as on Earth. Distances that belong to that geometry
  are Earth's shrunk by twice the ratio of the circumferences (about 1/1200): the age of the
  ocean floor from its distance to a ridge, how far wind carries moisture.
- Tectonic landforms (mountain belts, arcs, rifts, shelves, volcanoes) are not shrunk that
  far: they are one to three kilometres wide and some hundreds of metres high, so that erosion
  at real scale can shape them and they fit the height range. Their sizes are their own
  constants. Ocean depths are Earth's compressed (to −150 … −350 m).
- **Rivers carry the flow of catchments 400 times their own** (`RIVER_SCALE`). Real runoff
  from the tiny planet's catchments would make creeks of all its rivers: its whole land gives
  off a few m³/s. Rivers stand for those of larger catchments, as mountains stand for larger
  mountains. Every gain and loss of water is scaled alike (lakes' evaporation too, so lakes
  balance as unscaled). The sediment they carry to their deltas is scaled less (100 times):
  a delta covers a small share of its catchment, and the land it comes from isn't larger.
- **Mountains stand for mountains 5 times higher** (`RELIEF_SCALE`): their 600–750 m peaks
  for Earth's high ranges'. What height does through the atmosphere acts on heights scaled by
  it (the air cools 5 × 6.5 °C per km), so mountains have the climate of those they stand
  for: a treeline (where the warmest month is under 10 °C, which trees and the tundra soil
  rule share), and frost-shattered alpine ground above it.
- **Proportions are the Earth's.** Lengths are scaled, shares aren't: how common each rock,
  biome, climate and landform is should come near its share of the Earth's surface, measured
  over several worlds, and any deliberate difference is noted here. For the rock that shows on
  dry land (Blatt & Jones 1975; the GLiM map is close), as `exposed_rocks` reports it:

  | | Earth | Generated |
  |---|---|---|
  | Sedimentary | 66 % | 62 % |
  | Metamorphic | 17 % | 16 % |
  | Intrusive | 9 % | 8 % |
  | Volcanic | 8 % | 14 % |

  There is more volcanic rock because there are more plates than on Earth, so more of the land
  lies along their edges.

  Deposits, as the `deposits` report has them (land with it underneath; the generated columns
  look 400 blocks down):

  | | Earth | Generated |
  |---|---|---|
  | Coal | 13 % (of the USA: Averitt 1975) | 11 % |
  | Rock salt and gypsum | 25 % at any depth (Ford & Williams 1989) | 21 % |
  | Peat | 2.8 % (PEATMAP, Xu et al. 2018) | 2.6 % |
- Sea level is z = 0.

### Planet simulation

A simulation of the whole planet, run once at world creation (a few minutes for the default
world, on 4 cores: creating a world is rare, so quality comes first) and **stored in the world** (`planet.bin`, §6). Code:
`lambda_worldgen::planet`. Each stage runs at the resolution it needs, on its own grid
(`Grid`, which resamples between them):

- the **planet's grid** of 16-block cells (4096 × 2048, about 8 M cells, for the default
  world), on which the relief, rivers, soils and ores are worked out and stored; the cell
  size is its own constant (`CELL_SIZE`), not tied to the chunk size. Generating the whole
  surface at block resolution is out of reach: the default world has 2 G columns, whose
  heights alone take 4 GB, and erosion at that size would need tens of GB of memory;
- a **tectonic grid** of 64-block cells: plates and boundaries, whose landforms are
  kilometres wide, and the geology they leave;
- a **climate grid** of 128-block cells: climate varies over kilometres.

- **Everything it produces is stored and frozen.** Nothing is recomputed from it later, so
  biomes and ore regions never shift under existing worlds. The layers are stored as
  fixed-point integers (heights in decimetres, temperatures in hundredths of a degree,
  discharge in thousandths of a cubic metre per second …), so a freshly simulated planet and
  one read back are identical; about 30 MB compressed (170 MB in memory) for the default
  world. The climate is stored on its own grid, as the temperature at sea level: a cell's
  temperature is that less the lapse rate times its height.
- Because the result is stored, the simulation itself needn't be bit-identical across
  platforms: it runs in parallel. Chunk generation, which reads it, must be.
- Stages:
  1. **Tectonics** (kinematic). Continents are assembled from terranes grown from seeds spread
     around well-spread centres, each within an elongated outline of its own (so a continent
     of several has peninsulas and gulfs); where terranes meet, an old collision
     left a worn mountain belt (a suture), lower the older it is. Microcontinents (slivers) lie
     in the oceans as banks just under the sea, with islands where their relief rises above
     it. Plates are grown from a seed on each continent (so most boundaries run through
     oceans and along margins) and more in the oceans, and given motions. Each boundary
     converges, diverges or slides, and builds by the crust on either side: continental
     collision → a mountain belt (metamorphic core, fold belts, foreland basins); subduction
     → trench and volcanic arc: over oceanic crust its crest stands near sea level, higher
     and lower along it, and its high segments rise, so it is a chain of mountainous islands
     (the Philippines); half of the trenches retreat, opening a back-arc basin behind the
     arc, which splits a continental margin's arc off as an island arc (Japan); continental rift → graben
     with shoulders and basalt; oceanic ridge → floor deepening with its age (half-space
     cooling, smoothed across plate boundaries, where the age is worked out per plate).
     Landforms are profiles of the distance to their boundary, within the plate.
     **Mountain belts are a rate of uplift, not a height**: erosion decides how high they
     stand (it varies along each belt's strike, giving massifs and passes). **Volcanoes**
     are cones at their own scale: arcs are rows of separate stratovolcanoes; hotspots leave
     chains of shield volcanoes along their plate's motion, older and lower down the chain
     (with rift zones that make their islands lobed), and volcanic fields on continents.
     **Flood basalts** bury a region of a continent here and there under a lava plateau.
     Shields, platforms and granite batholiths fill in the rock provinces.
  2. **Crust → level**: shelves, slopes and the rise of continents' interiors give the level
     each cell's crust stands at.
  3. **Climate, first pass**: sea-level temperature by latitude (fitted to Earth's zonal
     means), with the standard lapse rate over heights scaled by `RELIEF_SCALE`. Precipitation is the steady state of moisture
     transport: prevailing winds by latitude band (trades, westerlies, polar easterlies, with
     their north–south parts, varying smoothly with latitude), eddy diffusion, uptake over
     the sea (Clausius–Clapeyron), rain-out, more where air rises on a large scale (tropics,
     storm tracks), far less where it sinks under the subtropical highs (the deserts' belt),
     up to 4 times more where the wind climbs the terrain (less where it descends), and part
     of the rain on land recycled. Solved by Gauss–Seidel sweeps of an
     upwind scheme. Seasonal swing grows with latitude and downwind of land.
  4. **Erosion**: the land rises as a block (0.1 mm/yr: slowly enough that rivers dissect
     uplands as they rise, rather than leaving flat tops between gorges) up to its crust's level (which is
     given roughness, more near sea level, so coasts wind), active belts keep rising, and
     rivers cut it down (stream-power law, implicit O(n) solver over a drainage tree from
     priority flood), slopes creep (diffusion) and fail in landslides beyond their rock's
     critical slope (0.6 for shale and ash to 1.1 for granite: hard rock stands steep). **The
     rock is what the ground has cut down to** (`crate::rock`, the same rock chunks are made
     of), looked up again at each step: hard formations come out as ridges, plateaus and steps,
     shale as valleys, granite as massifs. It runs in steps of 50,000 years, short enough not to
     wear through a formation in one, for
     5 Myr: 4 Myr on 32-block cells, where the large networks organise cheaply,
     then 1 Myr on the planet's grid, which carves the small valleys. The drainage area
     spreads over every way downhill in proportion to the slope (multiple flow directions),
     and each cell's receiver is chosen among the ways downhill at random, weighted by slope
     (Rho8). **The sea stands 30 m lower** (an ice age's), so rivers cut their valleys across
     today's shelf; eroded sediment leaves the land.
  5. **Climate, final pass** on the eroded terrain.
  6. **Drainage**: the sea at today's level drowns the valleys' mouths (inlets) and coastal
     hills (islands); **waves** cut back low exposed headlands and fill sheltered inlet heads
     (so coasts lose the teeth of every drowned gully, not their bays); **deltas** are built
     at the river mouths from the sediment rivers brought since the sea's rise (a plain
     sloping from the mouth to a lobed shore, and a delta front below), drowned valleys
     filling first; runoff from Budyko's curve; depressions at least 3 m deep hold lakes,
     shallower ones are silted up into flats; a lake that evaporates more than flows in
     shrinks until it balances and closes (salt); discharge accumulated down the tree;
     larger rivers split into **distributaries** across their deltas (each down the steepest
     way, cut into the plain, with a share of the discharge); river courses smoothed through
     the cells, wandering from their centres so they wind.
  7. **Rock provinces**: the kind of rock each cell's ground cuts into. The geology itself
     (`rock::geology`) comes with tectonics, before erosion, as quantities on its grid: the
     crust's original surface (its level, and all it rose by), the sediments' thickness over
     the basement (thick in mountain belts and at continents' edges, none on shields), folding
     and the position across the belt, the volcanoes' base, how basaltic their lava is (little
     on continents, half in the ocean's arcs, wholly over hotspots), the granite's roof, and how oceanic the crust is. Old mountain belts have lost the
     more rock the older they are, so the younger show slate and quartzite, the oldest their
     gneiss roots. After erosion the volcanoes' layers are fitted to the ridges left.
  8. **Soils** by rules from climate, slope and sediment (tundra, desert below Köppen's
     aridity, alluvium, peat, laterite, chernozem, savanna, podzol, brown earth), bare rock
     where the ground erodes faster than rock weathers into soil (0.25 mm/yr: rising
     mountains) or is steep, and **placers**: how rich river gravel is in gold, tin stone and flint, the share of
     them in all the rock worn down upstream (weighted by how fast it erodes; lakes let none
     past). Every other deposit follows from the rock or soil where it lies, so nothing is
     stored for it.
- Climate is stored as the annual mean temperature at sea level, its seasonal swing (the phase
  follows the hemisphere) and the yearly precipitation. Seasonal rain and weather come later.
- Each cell stores its river's course point, flow direction, discharge, and where a
  distributary enters it from, so channels meet exactly across chunk borders.
- `--layer` in the map viewer shows each layer; `--probe x,y` prints a cell.

### Chunk generation

Generation is a sequence of passes over a column:

1. `terrain`: the planet's cells refined to blocks by a few rules, each standing for a real
   process (code: `model`):
   - **Relief.** The height is interpolated smoothly between cell centres (Catmull–Rom,
     within the range of the cells around), with detail below the cell size: a few metres
     on plains; on steep ground spurs and gullies up to 20 m (streams cutting it), more on
     crests, so steepness is uneven. How steep "steep" is goes by the relief of the cells
     around, not the local gradient alone (which vanishes on crests and summits). Anything
     decided from the cells around is interpolated between cells like their values, so the
     ground is continuous across cells (a test samples both sides of every cell's lines).
   - **Outcrops.** Rock doesn't wear back evenly: on steep ground crags stand out at
     irregular places (higher in granite and gneiss, more on crests, where soil creeps off),
     and in bedded rock a hard bed over a weak parting holds up a short band of cliff here
     and there, with a ledge where the parting wears back (the beds the rock itself has).
     Steeply dipping beds make none.
   - **Rivers only cut down.** Channels follow the courses (Catmull–Rom curves through the
     course points; a distributary's curve leaves its delta's apex), with hydraulic geometry
     from the discharge (width ≈ 4·Q^0.5, at most 32 blocks; depth ≈ 0.4·Q^0.4, at least 2
     blocks, over a flat bed), the surface falling linearly from cell to cell. The valley is
     a trough (a 6-block floor at the river's surface, walls rising at 0.6 and steepening to
     meet the ground within 40 blocks), and the ground is the lower of trough and relief:
     never a ridge beside a river. (Earlier designs raised or lowered the ground over a band
     to meet the river, which made grooves and ridges wherever the two disagreed.) The water
     lies the banks' height below the floor (0.6 of the depth: rivers fill their channels
     only in floods), but never below where its cell's curve ends, so it meets the sea or a
     lake at its level; only the 2 blocks at the channel's edge are raised to the water, so
     water never stands against air. A river ending in standing water carries on a cell into
     it.
   - **Standing water.** Near a lake or the sea, ground below its level is either under it
     or a dry shore, as the share of its cells around compares with a smooth random
     threshold (so shores meander); the shore comes down from the water's level away from
     it (no pit beside the water), and ground under the water lies at least a block below
     it. Neither detail nor outcrops take ground from above the water's level to below.
   - **Rock** (`crate::rock`) is worked out at each place from its history, newest events first:
     volcanic rock (flows and ash in layers following the surface the volcanoes built, before
     valleys cut it); granite that rose in domes; sediments (formations 20 to 75 blocks thick
     mostly of one stone, in beds of varied thickness with weak partings, a bed passing sideways into
     the stone laid down at the same time elsewhere); and a basement of banded gneiss and
     granite with belts of greenstone, or the ocean floor's basalt over gabbro. **Faults** moved
     everything older than the volcanoes: steep ones everywhere, by some 20 blocks, and in
     mountain belts thrusts, over which sheets of older rock lie on younger. Mountain building
     folded the sediments and basement along the belt, and changed them the more the deeper
     they lay under the crust's original surface: shale to slate, schist and gneiss, limestone
     to marble, sandstone to quartzite; deepest, rock melted in part, so there is more granite.
     Nothing says where metamorphic rock is: erosion decides what shows. Thicknesses thin out to
     nothing, so contacts slope; they and the mixing of stones wander with 3D noise, worked out
     (with the folds and faults) on an 8-block lattice and interpolated.
     **Deposits that formed with the rock** are rocks like the others, in the same piles and
     bands, so they are folded, faulted, metamorphosed and eroded with them:
     - coal measures (fireclay, a seam of coal, shale with ironstone, and sandstone, over and over), where the
       sediments are a basin's beside mountains that rivers filled (some basins they didn't);
       out at sea the same beds are only mud and sand;
     - gypsum and rock salt, in beds between mud, away from mountains. Groundwater dissolved the
       salt down to 30 blocks but in deserts, leaving the mud;
     - courses of flint nodules in pure limestone; crusts of obsidian on rhyolite;
     - banded iron, as a few of the bands of greenstone belts.
     Sediments come in cycles, each with every kind of formation, so every world has them all.
     Rock textures show each rock as it looks outdoors, with a mean reflectance near real
     weathered rock's (about 0.13 to 0.5). Weathering changes dark volcanic rock most, so
     basalt within a few blocks of a dry rock face is a block of its own, `weathered_basalt`;
     fresh basalt underneath stays dark.
   - **Loose sediment** is lenses of gravel and sand where currents ran, in mud where the water
     was still, muddier with depth below the ice ages' sea level (rivers ran down to there).
   - **Deposits in what lies loose** (`model::deposits`), at most one in a column: bog iron
     under peat, reaching the surface in places, bauxite under laterite, and patches of gravel with
     gold, tin or flint in rivers' beds and at the bottom of the gravel they left. Closed lakes have a floor and flats of rock salt.
   - Soil comes from the cells around, blended by a smooth random threshold at a wandering
     position, so its boundaries meander.
   - **What covers the ground** (`Column::cover`, which features ask where plants can root)
     goes by the ground's steepness at block scale (the gradient of the relief, outcrops
     included, worked out analytically with it): each way soil forms has a mantle of
     materials, each holding up to a steepness, and steeper ground is bare rock. Soil holds
     up to 45°; where the ground erodes faster than soil forms, only on ledges (river gravel
     on valley floors); above the treeline frost shatters the rock: turf on gentle ground,
     scree up to its angle of repose (37°); deserts: dunes, then gravel. Under water, sand,
     clay or gravel; sand on beaches and dry shores.
2. `caves`: fissures and veins along faults; other caves are planned (see below).
3. `surface` and `vegetation`.
4. `structures` (not in milestone 6).

Rules:

- A column is a **pure function** of (seed, world shape, planet data, chunk position). It never
  depends on generation order or on neighbouring chunks' blocks, so features crossing chunk
  borders come out the same on every side.
- **Passes read the model, not the blocks** of other chunks: a tree asks the terrain model
  what its column is like (ground, water, what covers the ground). Fresh chunks contain no player blocks, so
  fresh generation reads nothing stored. (Upgrades add player blocks to the checks: see
  below.)
- **Independent random streams.** Each feature draws from `hash(seed, feature id, cell)`.
  There is no shared sequential RNG, so adding or reordering a feature never changes another.
- **Cross-chunk features are placed by cell.** Each feature type has a grid of cells; a chunk
  visits the cells near enough to reach it, decides each placement from the cell's hash and
  writes only its own blocks. A feature reaches less than one chunk outside the chunk holding
  its anchor (enforced), which the upgrade relies on.
- **What goes where is a rule in code or data**, applied at chunk time to the stored physical
  fields: which plants grow in which climate, which deposits form in which rock. A "biome" is
  what the vegetation rules make of the stored climate, not a stored label. Rule tables live in
  `assets/content/worldgen/` where that is natural.
- **Bit-identical maths** (the `libm` rule of `lambda_engine` applies to `lambda_worldgen`
  too), with parallel work combined in a fixed order. A world moved between Linux and Windows
  must generate unvisited chunks identically.
- Blocks are looked up by name once, up front (a missing block is an error), so adding content
  never changes the output.

### Caves, groundwater and ores

**Fissures** (`rock::fissures`, carved by the `caves` pass) follow the faults of the rock model, and the
**joints** that branch off and cross them. Both are known as distances (`Distortion`), so that the
rest is a function of position along them:

- **Faults and joints are ragged** at several scales, and joints reach from fault to fault in places,
  so that caves make networks over the land rather than lines. (A smooth pattern gave perfect arcs and
  long straight runs.)
- **Passages** are tall and narrow, along the borders of an irregular 3D pattern of cells where the
  fault cuts them (`fissures::network`): a net whose meshes meet three at a time, no two alike, mostly
  flat enough to walk. Some borders are closed, which leaves dead ends; fewer are open the deeper, down
  to z = −300. They wander to either side of the fault, differently at each depth, vary in height, squeeze
  to about two blocks, and widen into chambers here and there, most where the rock is soft; beds of hard
  rock stay as ledges.
- **Side passages** (`fissures::sides`) leave the fault, up to 100 blocks: the fault is a nearly upright
  sheet, so passages in it fork only up and down. They follow the contacts between beds where those lie
  nearly flat, and elsewhere level joints, in a net of their own on each. Each is open along the fault,
  too, which joins it to the main passages (without them, far less of the caves could be reached). They
  are low, and pinch to a **crawl** here and there, but only where the floor is level: crawlers can't climb
  steps, so there is always room to jump at one.
- **Walls and roofs are rough** (`fissures::walls`), in lumps of two sizes, and side passages' walls lean in
  or out: smooth ones were straight and upright, and looked unnatural. Floors stay smooth, to crawl on.
- **Mazes** of tight passages in beds of gypsum near a fault, as high as the bed.
- **Rubble** chokes a passage in places, with gaps between the boulders; and **hollows** lined with quartz
  and amethyst lie by the fault in granite and the basement.
- **Shafts** join them in places where a joint crosses the fault.
- **Entrances** are where a passage meets dry, bare ground in regions that allow it; elsewhere
  5 blocks of roof stay. They are about 300 blocks apart.
- **Water** is kept out: within 4 blocks of any, nothing opens from a little below its bed up to its
  surface (`caves::WATER_MARGIN`).
- Volcanic rock is younger than the faults, so it has none.

The caves' rock must vary at every depth, too (the `cave_rocks` report has it): 300 blocks down, 64 % of
it was plain granite. So granite domes are built as real ones are, of several pulses of magma one around
the other (`strata::PULSES`): granite, granodiorite, diorite and gabbro, with pods of pegmatite.

The `caves` report measures how much joins up and can be reached (over 512-block areas; smaller ones cut
the caves off), and what walking is like: how much is only to crawl, and how far it is to the nearest sight
of ore (half of all places: 13 blocks; before there were pockets of it, 83).

*The rest of this section is planned, but for the ores marked as done.*

**Caves** are found in every region, in a form that depends on the rock. One network of
chambers and passages, a function of position in the model (so passes and features can ask
whether a cave opens somewhere), carved by the `caves` pass. (They can't be `Feature`s, which
only write into replaceable blocks and reach less than a chunk.)

| Rock | Caves |
|---|---|
| Limestone, marble | Karst, the largest systems: branching passages descending from inlets to springs in valley sides, chambers, sinkholes, pools |
| Basalt | Long lava tubes under the flanks of shield volcanoes, with skylights |
| Volcanic arcs | Old vents and emptied magma chambers |
| Granite, gneiss, schist | Tall, narrow fissures along faults, chambers where they cross, crystal hollows (done) |
| Sandstone, slate, quartzite | Fissures with wider chambers and ledges along the beds (done) |
| Gypsum | Mazes (done) |
| Sea cliffs | Small caves cut by the waves, after the volcanic ones: easy to find, a good first cave |

- Limestone and marble show on about 22 % of the land and volcanic rock on 14 % (`exposed_rocks`);
  fissures are the caves of most of the rest. The form follows the rock a passage is in, not the region,
  so that a fissure can lead down into karst in a bed of limestone.
- Fantastical places may add to the natural caves later: rare, deep, and worth a journey. The deep
  underground is still rather dull, and is probably where they go.
- **To do, once gameplay shows what is needed:** a reward for squeezing through gypsum mazes, or they are
  dull the second time; and more ways to move while crawling (it can't climb steps now), to make them
  easier to get through.
- Deep faults in the basement, reachable from the caves above, make depth worthwhile anywhere.
- Entrances are typically 500–1000 blocks apart (to be tuned by playing).
- Cave geometry is frozen like terrain: moving a cave under a base is as bad as moving the
  ground.

**Groundwater** deviates from reality, where nearly everything below the valley floors would
be flooded. It is a layer near the surface, not everything below a level: a few blocks down in
valleys, deeper under hills. Rock below it is tight and dry, and caves drain the rock around
them. The model gives its height.

- Until hydrology (v0.2), it only places pools in chamber floors, below the passages leading out.
- With hydrology, wells that reach it fill. Only permeable ground (sand, gravel, sandstone,
  limestone) would seep, so that not every mine floods.
- Karst passages that start at a riverbank stop a few blocks short of the river; hydrology
  opens them, and they carry a stream (they always descend).
- Caves open to a lake or the sea are flooded to its level. A flooded cave joins a dry one only
  through a passage that rises above that level, so static water never stands against air.
  Other caves keep a margin of rock from surface water.

**Ores**: those that form with the rock or gather on the surface are done (coal, salt, banded
iron, ironstone, bog iron, bauxite, flint, placer gold and tin: see the terrain pass), and so is the ore
that hot water left along faults (`fissures::ore`, whose table `MINERALS` is provisional until milestone 7
decides what progression needs). It comes in two tiers, so that finding a vein doesn't end the exploring:

- **Pockets** of a few blocks, in the rock close around all caves: met often, and more the deeper.
- **Lodes**: rare, thick sheets of quartz on either side of the fault, with ore through them. None is less
  than 60 blocks under the ground, so getting the ore out, past the monsters on the way back, is a
  challenge of its own. They should yield little per block, so that they need explosives and machines (from
  milestone 7). From each a thin vein leads up along the fault to the ground, as the clue to it.

Hematite and copper ore (with arsenic, which makes the earliest kind of bronze without tin) are
everywhere; galena (lead, with silver) and sphalerite (zinc, for brass) in sediments; gold in the basement;
cinnabar (mercury, which gathers gold) by volcanoes. Some begin only at a depth of their own. Ore blocks are ore all over, distinct from
any rock around. (Drawn over the rock they lay in, with a variant for each, they looked odd.) Still to come:

- **Rich deposits**, each formed as in reality and mostly a rock of its own, so ores need no
  variant per host rock: tin in quartz veins around the roofs of granite domes, in the regions
  whose granite carries it (`Strata::tin`, which placer tin follows too); porphyry copper under
  arcs; native copper in basalt flows, the first metal people worked.
- With the caves: sulphur at volcanic vents, and saltpetre in dry karst caves (together with
  charcoal, gunpowder).

**Prospecting.** Caves are where most minerals are found up close, but finding the region of a rare
one mustn't take searching cave after cave. The surface gives clues rather than supplies, as it
did real prospectors, each narrowing the search:

1. **The country rock**, seen from afar: greenstone hills for banded iron and gold, granite for tin,
   a volcanic arc for copper, coal measures for ironstone and fireclay.
2. **The rivers**: gravel holds what its basin wears down, the richer the nearer the source. Follow
   it upstream until it stops: the source is up the last side valley. (Lakes break the trail.)
3. **The spot**: what a deposit looks like where it meets the surface. Coal and banded iron show
   as they are; bog iron seeps out rusty. A vein stands out of the soil as white quartz with
   **gossan**, the rusty cap iron and lead ores weather to, or green malachite where there is
   copper. As veins and caves follow the same faults, a line of them leads to entrances. *Planned:*
   loose pieces of it down the slope.

So every rare deposit added needs a clue on each of these scales, and rare things stay rare in
the open. The `visible_deposits` report has how often each shows on the surface over several
worlds, and the map viewer's exposed layer shows where.

### Versions and upgrades

- The generator has a single **`GENERATOR_VERSION`**, bumped for any change to its output.
  Each saved column stores the version that generated (or last upgraded) it, and `WorldMeta`
  stores the world's.
- **`OLDEST_COMPATIBLE`** is the oldest generator version whose worlds can be upgraded. A
  change to the planet simulation, or one to the terrain that would move the ground under
  players' builds, sets it to the new version: older worlds are refused, and need a new world.
  (We run one world at a time.) A minor terrain change, a few blocks where nobody is likely to
  have built (say, lake floors beside river mouths), upgrades like any other change, and its
  `golden.ron` entry says so (`upgradable: true`).
- **Upgrades add, they don't move.** A new feature gets its own random stream and reads only
  stored fields, so it can't disturb existing ones. Changing how existing content is placed
  breaks compatibility, like a terrain change.
- **Upgrading regenerates and merges.** A column from an older (compatible) version is
  generated afresh with the current generator; every block whose modified bit is clear takes
  the fresh value, and modified blocks stay as the player left them. New, changed and removed
  content are handled alike, and passes have no separate retrofit mode.
- **Checks against player blocks.** During an upgrade a feature (a tree, say) is placed only if
  its checks pass both in the fresh natural world and in the world as the players left it (the
  fresh generation with the saved modified blocks laid over it): a tree doesn't grow where the
  ground was replaced with stone, or where something the player built is in the way.
- **The whole world is upgraded at once, when it is opened**, before anyone plays, rather than
  chunk by chunk as each loads. Every check then sees one consistent snapshot and can read the
  neighbouring chunks' modified blocks. The upgrade also generates and stores the ring of chunks
  just beyond the stored ones, so a feature refused at the edge of explored land can't
  reappear there later. The per-column version makes an interrupted upgrade resume. Cost: one
  generation per stored chunk, across all cores.
- **Golden tests** guard the versions: hashes of the terrain alone (heights, rock, water) at
  fixed positions and seeds are tied to `OLDEST_COMPATIBLE` (but for changes declared
  upgradable), and hashes of complete columns to
  `GENERATOR_VERSION`, so a change that forgets its bump fails (`crates/worldgen/golden.ron`,
  append-only, one entry per version). They should pass on Linux and Windows alike.
- The engine is given its generator (`Engine::new`); `open_or_create_world` builds it from the
  stored planet and runs the upgrade. A cheap generator without a planet (`Hills`) stays behind
  the `WorldGenerator` trait for tests. Worlds from before versioned generation (the `dev`
  generator, version 0) are refused.

### Debug map viewer

`lambda_mapview` shows a world's planet (read straight from `planet.bin`, or simulated from a
seed) in a window: pick a layer (the surface's blocks, hill-shaded elevation, water, rock,
plates, sediment, soil,
placers, exposed deposits, caves, temperature, seasonal swing, precipitation; later the vegetation rules'
result), drag and scroll to pan and zoom, see everything about the place under the pointer,
and pin a place to copy its `--pos` for the game. Rivers are drawn as lines at every zoom.
The blocks layer shows each column's top block (coloured as its texture, under any water) as
chunk generation makes it, from the generator rather than the cells, at every zoom; zoomed in
to a few blocks per pixel, so do the elevation and water layers. It is the way to check the
terrain pass. (Features such as trees aren't shown.) The exposed layer marks where
deposits show on the surface, on top or on a side, and gives the share of the land chunks in
view that show each: the way to judge how easily they are found (flying around isn't). It
searches whole chunks in the background (`Generator::exposed`), all of them zoomed in, evenly
spread ones zoomed out. The caves layer shows where caves are, coloured by their depth under the ground,
of a range of depths to choose; pointing at one lists all under it. `--section` draws a vertical cross-section of
the complete generated blocks under a line on the map, for checking what is underground;
Shift+drag on the map draws such a line in the window. With `--out` it writes PNGs instead, and `--probe` prints a cell; both
double as a visual regression check.

### Rivers and hydrology

The valleys are terrain, so rivers are part of milestone 6: the simulation computes the river
network, and the terrain pass carves the channels and fills them with today's static water,
stepped down the slope. Hydrology, in v0.2 (§13), makes the water real:

- **Steady state from generation.** Each river block knows its flow velocity and direction
  from the discharge and the channel's cross-section; water wheels read this directly.
- **Local simulation where players disturb it** (dams, channels, buckets, broken banks), with
  the steady state as the boundary condition. Whole rivers are never simulated block by block.

#### What hydrology touches

Everything that assumes static water today, or could use moving water. Add to it whenever a
feature is built or planned that depends on water; names in brackets are where to look.

**Stand-ins to replace**

- Breaking a block beside or under water fills it with water at once, as nothing flows
  (`flooding_liquid` in the engine's `action.rs`). Clients predict it, so what replaces it must be
  predictable or arrive from the server cleanly.
- The `water` block has no level or flow, and isn't an item (no buckets).
- A river's surface falls in whole-block steps with still water on each: these become rapids and
  falls (`model::water`).

**Rules of generation that keep static water from standing against air**

Hydrology may relax them, and must not start leaks where they have gaps.

- The ground at a channel's edge is raised to the water (`BANK_WIDTH`), and only that: lower
  ground may lie right behind the bank.
- Likewise around lakes and the sea: ground below the water's level can be dry shore, raised to
  the water at its edge and sloping down away from it (`model::water::at`). It would flood if that
  rim were dug through, or the water rose.
- Rivers carry on for a cell into standing water (`MOUTH_REACH`).
- *Planned:* pools only in chamber floors; karst passages stop short of rivers, and flooded caves
  meet dry ones only through a passage above the water; other caves keep a margin of rock.

**What the planet already stores for it** (`planet::Cell`)

- Discharge, flow direction, distributaries and the river's course, for the steady state.
  Discharge is scaled up (`RIVER_SCALE`), so speeds from it and the channel's cross-section need
  a check for plausibility.
- Lake levels, and whether a lake is closed (it loses its water by evaporation alone: draining or
  feeding one should move its level); rain, temperature and its seasonal swing.

**Terrain and materials**

- Permeability by rock and sediment: gravel, sand, sandstone and limestone let water through; clay,
  shale, granite and rock salt hold it. Decides wells, springs, seeping mines, and whether a
  dug pond holds water.
- Groundwater's height (*planned* with the caves): wells, springs, wet ground in valleys.
- Rock salt: groundwater dissolved it near the surface (`SALT_DISSOLVED`), so water let into a salt
  mine could dissolve it; salt could be won as brine from wells, or by evaporating sea water
  or a closed lake's in pans.
- Gypsum and limestone dissolve too, slowly: at most a matter of how caves look.
- Peat and bog iron need waterlogged ground: draining a bog dries the peat (to burn), and bog iron
  could grow back while it stays wet.
- Placer gold and tin: washing gravel (panning, sluices, hydraulic mining) needs flowing water.
  They lie in river beds, so diverting a river lays them dry.
- Floodplains and deltas (`Soil::Alluvial`, `riverside` ground): seasonal floods, silt, fertility.
- Loose sand and gravel: currents could carry them, and dams silt up.
- Snow, ice and frozen rivers: melt feeds floods in spring (`swing`).
- *Planned:* lava tubes and vents: water meeting lava, hot springs.

**Life**

- *Planned:* vegetation by distance to water (reeds, willows, oases, mangroves), and farming with
  irrigation; salt building up in badly drained fields.

**The engine and client**

- Physics: currents pushing players and loose items; swimming assumes a level surface
  (`physics::liquid`, `physics::item`).
- Light: water absorbs it per block (`light_absorption`), so partly filled blocks need a rule.
- Rendering: sloping surfaces, flow direction, foam, waterfalls.
- Saving: water that differs from the steady state, and how upgrades tell it from
  what players built (they keep every block with its modified bit set, and make the rest afresh).
- Networking: flow must reach clients cheaply (new messages: `PROTOCOL_VERSION`), and
  prediction must cope with water moving under unacknowledged actions.
- Chunk borders: water flowing into chunks that aren't loaded.

**Machines and players' works**

- Water wheels read the steady state's velocity; dams, mill races, locks, aqueducts, canals and
  boats change or use it.
- Pumps and drainage tunnels for mines below the groundwater.
- Long-distance networks (§11): pipes and aqueducts through unloaded chunks.

## 8. Engine runtime

- **Whoever drives the engine owns it** and calls `Engine::tick`: the client's main thread, in
  its frame loop (§9), or the dedicated server's tick loop. The world is accessed without
  locks. The game runs at **60 ticks per second**.
- **Time:** the tick (1/60 s, `lambda_world::time`) is the fixed unit of game time. All durations
  and saved timestamps are in ticks. If 60 Hz proves too expensive, a reduced-rate option
  would step the engine less often and advance several ticks per step, with per-step effects
  scaled, so saved times and rules keep their meaning.
- **A tick:** players move, pick up the items they touch and use their hands (their actions
  are applied at once), tickets follow the players, chunk I/O results are taken in, entities
  move (loose items despawn), new
  columns are lit, game time advances, and autosaving runs when due. The tick returns the
  world's **changes** (`world::Changes`): block changes (each with the old and new state, so
  it can be undone), sections whose blocks or light changed, columns lit and unloaded. The
  interface remeshes from them.
- **Tickets** (a centre and a radius in chunks) express interest: one per player, plus the
  always-loaded spawn area (dedicated server only). Wanted chunks are loaded nearest-first.
  Loaded chunks stay while within the radius + 2, which avoids thrashing at borders.
- **Light** (`world::light`) is part of the world, since it will be a game mechanic.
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
  - A loaded column is usable at once, with its internal sky and block light precomputed on
    the background I/O worker threads. Integrating border light with its lit neighbours runs
    deterministically on the tick thread (`LIGHTS_PER_TICK` columns per tick) so lighting
    doesn't depend on wall-clock speed. Light crosses column borders bidirectionally between
    lit columns.
- **Background I/O** (`io` module):
  - A worker pool loads chunks from the store, or generates them if they're missing.
    Generator panics are caught.
  - One save thread encodes chunks and writes them in batched transactions, retrying on failure.
- **Copy-on-write snapshots:** columns live in `Arc`s. Saving shares the `Arc` with the save
  thread, and a write during the save copies the column (`Arc::make_mut`). Autosaving costs
  almost nothing on the tick.
- **No stale reads:** a chunk queued for saving stays in memory until the write is confirmed.
  Re-requesting it in the meantime returns that copy instead of reading the store.
- Chunks are saved on unload (if dirty), on autosave (every 60 s) and on shutdown (closing the
  client; Ctrl+C or `stop` on the dedicated server).
- Freshly generated chunks are saved: the stored chunks are the explored world that an upgrade
  covers (§7). An unwanted freshly generated chunk is dropped, since generation is
  deterministic.
- When a world from an older generator version is opened, it is upgraded as a whole before the
  engine starts ticking (§7); a world older than `OLDEST_COMPATIBLE` is refused.
- Load failures:
  - A **corrupt** blob is quarantined to `<world>/corrupt/` and the chunk is regenerated.
  - **I/O errors** leave the chunk unavailable (it is never overwritten).
  - A **newer data version** stops the engine (`tick` returns the error).
- `WorldMeta` (seed, shape, game time) is owned by the engine and written on every save.
- Chunk loading is independent of simulation. Future network simulation (§11) must not keep
  chunks loaded.
- **Administrative commands** (`engine::Command`: status, save, get/set a block, give items):
  from the dedicated server's console, or the client's `--give`.

### Players and loose items

- Players join by name (`Engine::join`): as they were saved, or, the first time, at the
  generator's spawn point (for now the land cell nearest the origin; real spawn selection
  comes in milestone 6e). A name can be in the game only once. A corrupt
  saved player starts afresh (the blob is quarantined); any other failure to read them
  refuses the join, so their save is never overwritten. Each player has a ticket of their load
  radius (at most 36 chunks). A player is controlled either by the engine (`Control::Local`):
  their controls (`PlayerInput`: movement, hand buttons, look direction) are set before each
  tick, and the engine moves them (physics, §9) and runs their hands (§10), which produce
  actions; or by a client (`Control::Remote`, §12), which sends the controls of every tick it
  simulated and the actions it took, for the engine to play back (`Engine::play`) and check.
- Players act through **actions** (`action` module), each stating what it expects to act on:
  break block B at P; place block B at P, replacing B′, with the item in hotbar slot S, aiming
  at a face of T; an inventory action with the stacks it expects to find. Actions are checked
  before they take effect: breaking and placing must be what the player's hands did in their
  last tick (`Refusal::NotByHands` otherwise, so break times and aim are checked by the
  simulation that produced them), the expectation must hold, the block must be in reach and breakable
  or targetable, the held item must place the block, the placement must follow the rules, and
  a solid block must not land in any player's box. Refused actions change nothing.
- Breaking a block next to a liquid (beside or above) fills it with the liquid. This is a stand-in
  until liquids flow; without it, digging by water would leave air pockets in it.
- **Loose items** (`entities::item`) are entities: thrown with Q, or dropped when something
  doesn't fit in the inventory (a broken block's drop, the stack carried when the inventory
  screen closes, `give`). Those are dropped without velocity above the middle of the block the
  player stands on (under their box, nearest their feet), so they land on the player's level
  instead of flying off a ledge. They follow `physics::step_item` (gravity, kinetic
  friction on the ground, drag, slow sinking in liquids, lifted out of blocks placed on them),
  only in loaded columns. A player picks one up when within 1 block horizontally and 0.5
  vertically of their box, 2 s after it was thrown, at the end of the player's own tick (so a
  client predicts it in step with the player's movement); several in reach go in order of id.
  They despawn after 5 minutes. Both times are server ticks in the item's state.
- **Saving players and world state:** every save writes every player in the game plus the
  world state (`game_time` and loose items, by item name) in the same database transaction as
  the dirty chunks (autosave, unloading dirty chunks, a player leaving, shutdown). Saved
  chunks, inventories, and loose items therefore always agree: an item is never both in the
  world and in an inventory, or lost on restart. `world.ron` is updated on clean shutdown.

## 9. Client

- **The frame loop** (`game`): each frame runs as many engine ticks as the time that passed
  calls for (at most 10; after a longer stall the game slows down instead of catching up),
  with the player's controls as they are that frame. The camera follows the player's eyes,
  interpolated between the last two ticks, so movement looks smooth at any frame rate. The
  changes the ticks return go to the renderer.
- **Meshing:**
  - Driven by the engine's changes with a two-tier priority queue: direct block edits jump
    ahead of bulk chunk streaming. Uniform-air sections skip padded snapshots entirely.
  - A section is meshed only when its column and all 8 neighbouring columns are lit.
    Each column is marked exactly once, when it becomes meshable.
  - The main thread copies a padded 34³ snapshot (block and light; liquid depth scans run only
    when liquid is present). Worker threads build quads with per-vertex smooth lighting and
    ambient occlusion.
  - Vertices are packed into 8 bytes. Each records how far below an open liquid surface it is
    (1–62 for 0–61 blocks deep, 63 for roofed underwater surfaces, 0 outside liquids), so
    roofed underwater caves never receive direct sunlight, and block edits affecting liquid or
    opacity remesh the water column below them.
- **Rendering** (wgpu):
  - **Principle:** where it's reasonable, visuals simulate the real physics (light transport,
    optics) with simple models, rather than hand-tuned looks. Constants are physical quantities
    (optical depths, absorption coefficients, refractive indices) near real values, and the
    look follows from them. Examples: sunlight and sky below, and the view under water.
  - Block textures live in a 16×16 texture array with gamma-correct (sRGB↔linear) mipmaps and
    alpha-coverage preservation for binary cutout textures (no atlas bleeding or vanishing
    distant foliage).
  - Terrain vertices are sub-allocated into per-layer GPU vertex arenas with a lazily growing
    shared quad index buffer, drawn per section with a camera-relative origin so the X wrap is
    invisible. Sections are culled against 5 frustum planes (including near) and the horizontal
    view distance.
  - Depth is reversed with an infinite far plane.
  - Each frame draws opaque terrain and models first (with breaking cracks on opaque blocks),
    then the sky at reversed-Z infinity (`z = 0`, `Equal` depth test, so early-Z skips occluded
    sky pixels), then translucent terrain and models (back to front) and the selection outline,
    followed by the held item and the 2D UI.
  - Fog uses horizontal distance. It ends at the view distance and is at most 4 chunks deep.
- **View vs load radius:** the view radius is the distance actually rendered. The player's
  load radius is `view radius + LOAD_MARGIN` (3) chunks. Meshing a column needs its 8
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
- **Player movement** (`lambda_engine::physics`, run by the engine's `player::movement`):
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
  - The body state sets the box block placement and item pickup are checked against.
  - Physics steps at the tick rate. A walking player isn't simulated while their own column
    is unloaded.
  - F toggles free flight (debug). Screenshot mode always flies.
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
- Local column lighting runs on background `WorldIo` worker threads; only border stitching
  across newly lit neighbours runs on the tick thread (capped at `LIGHTS_PER_TICK` columns per
  tick for determinism, §8).

## 10. Player actions: inventory, breaking and placing

The rules are in `lambda_engine` (`inventory`, `interaction`, `raycast`); the player's hands
(`player::hands`) aim and time with exactly the rules that check their actions (§8).

- **Inventory:** a 4 × 9 grid of stacks (64 per stack unless the item says otherwise), numbered
  from the top left; the bottom row is the hotbar. The player holds the selected hotbar slot's
  item, or nothing (key 0). Keys 1–9 and the mouse wheel select. Items picked up or broken go
  onto stacks of the same item first, then into the first empty slot, so the hotbar fills
  last.
- **Inventory screen:** the left button picks up, puts down, merges or swaps stacks; the right
  button picks up half or puts down one. Clicking outside the panel throws the carried stack
  (left) or one of it (right). Closing the screen puts the carried stack back (what doesn't fit
  is dropped at the player's feet).
- Inventory actions carry the stacks they expect to find (`inventory::Expected`), and apply
  at once.
- **Aiming:** a ray from the eyes (Amanatides–Woo grid traversal) finds the first block drawn
  that isn't a liquid, within **4.5 blocks** (`REACH`). An action may act on a block if any point
  of it is in reach of the eyes.
- **Breaking:** hold the left button on a block for its break time, `hardness × 0.75 s`
  bare-handed (granite 1.5 s, dirt 0.4 s; tools later). Looking away restarts it. After breaking a block that
  breaks instantly, the next break waits 0.25 s, so holding the button through plants doesn't
  mow them all; other blocks need no pause. The
  hands time breaking and then break the block (an action); the drop (`Drops`) goes into the
  inventory, or is dropped at the player's feet if it doesn't fit.
- **Placing:** the right button places the held block against the face aimed at, or into the
  block aimed at if that is replaceable (tall grass); repeated every 0.2 s while held. Blocks
  with an `axis` property take the face's axis (logs). Not into a player's box, for solid blocks.
- **Throwing:** Q throws one of the held item, Ctrl+Q the stack: from just below the eyes at
  5 blocks/s along the look direction plus 1.5 upward.
- Break times, aim and repeat rates are checked by simulating the hands: an engine accepts
  breaking and placing only as its own simulation of the player's hands did it (§8, §12).
- Not yet: support for
  blocks that need it (torches, plants stay when the block below goes).

## 11. Long-distance networks (future)

Signal and mechanical-power networks are **compiled into graphs** when the blocks forming them
are placed or changed. The engine simulates the graph directly, without loading the chunks it
passes through. A 5 km telegraph wire therefore costs the same as a 5-block one. Chunk loading and
block-update code must not assume that simulation requires loaded chunks.

**Signal timing.** Circuits are not limited by the world tick:

- Gate and wire delays are measured in logic steps finer than a tick. Within each world tick,
  the network simulation processes signal events in time order. The result is deterministic
  and independent of the order the engine processes things in.
- **World-facing effects** (lamps, pistons, machine inputs) are applied at tick boundaries, so
  at most 60 Hz. A lamp display can therefore animate at 60 fps.
- Long wires (telegraph) can have length-dependent delay, so signals are fast but not
  necessarily instantaneous across the planet.

## 12. Engine, interface and synchronisation (milestone 5)

Multiplayer, on the engine/interface split of §3. Phases 1–5 are done (see the plan at the
end, and "As built" for where the implementation differs from the plan). Goals:

- Single-player has **no synchronisation at all**, so it can't have synchronisation bugs.
- Multiplayer stays smoothly playable at high latency, especially with no other players nearby.

### Components

- **Engine:** the world and everything that happens in it: chunk data and light, the rules,
  player and entity physics, ticking at 60 Hz. It takes **actions** and produces **deltas**.
  The dedicated server runs one engine; every client runs one too.
- **Interface:** what the player interacts with: input, rendering, sound, the inventory
  screen. It reads the engine's world (shared, not copied through messages) and issues actions.
  It interprets nothing it doesn't need to: no physics, no rules.
- **Single-player:** interface + one authoritative engine, in one process. The engine ticks on
  the main thread inside the frame loop (fixed 60 Hz steps; the interface interpolates between
  the last two ticks for drawing). Chunk loading, generation and saving stay on background
  threads. A slow tick drops a frame, which is honest: the game itself is slow.
- **Controls and actions:** the interface sets the player's controls (movement, hand
  buttons, look); the engine's player code turns them into movement and actions, since
  aiming, break times and placement are rules. In multiplayer, the client's engine does this
  for its own player and sends the controls and resulting actions; the server's engine does
  the same with those controls (see Players), and checks the actions against its own state
  of the player.
- **Multiplayer:** the client's engine is a **predicting** engine. It applies the local
  player's actions at once, sends them to the server, and reconciles with what the server
  says. The server's engine is authoritative. The interface can't tell which kind of engine
  it's talking to.
- Lighting belongs to the engine, since light will be a game mechanic. Open issue: light
  crosses column borders, so it depends on which neighbours are loaded, and the server and a
  client can have different columns loaded. Before light affects gameplay, it must not depend
  on load order or the loaded set (or only the server's light may count).

### Actions and deltas

- An **action** is what a player does, with the state they expected to act on, so a stale
  action fails instead of acting on the wrong thing: "break `granite` at XYZ", "place `oak_log`
  from hotbar slot 3 against XYZ's top face, replacing `air`", "click slot 5 holding `dirt` ×4".
  The engine refuses an action whose expectation doesn't hold.
- A **delta** is one change to one object (a block, an inventory, an entity), carrying enough to
  undo it: "XYZ: `granite` → `air`". Every action and every tick produces deltas. The
  interface consumes them for remeshing, sounds and the like, instead of rescanning.
  As built: block changes are deltas (`world::BlockChange`, in each tick's `Changes`, and in
  the replica's pending actions). Inventories and loose items are reconciled without deltas:
  an inventory is the server's copy with the pending actions replayed on top, and an item is
  checked against its recorded recent states (see "As built" below). The interface reads
  inventories and items directly.
- Each object is tracked separately, so independent changes never roll each other back.

### Prediction and reconciliation (multiplayer)

- Player actions are numbered (seq) and stamped with the client tick they happened at. The
  server applies them in order and **acknowledges** them cumulatively ("processed up to N"),
  riding along in its regular messages, with an explicit rejection for each refused action.
- The predicting engine keeps the deltas of unacknowledged actions in a side map by object.
  Ordinary world reads never consult it; only incoming server messages do, which are rare by
  comparison. A server change to an object is as of the actions its update acknowledges, so
  it is compared with the prediction as of those actions. Usually they agree: that confirms
  the prediction and touches nothing. If they disagree, the server's state replaces the
  prediction, with the deltas of actions the server hasn't processed yet kept on top where
  they still fit (the server will refuse the others). An ack covering an action discards its
  deltas without touching the world.
- Server changes to objects with nothing pending simply apply.
- **Inventories** work the same way (`Replica`: the server's copy with pending actions redone). An item
  arriving in the inventory during sorting lands in the server's copy and the pending clicks
  replay on top; a click whose expected contents no longer match is refused by both sides.
- **Predicted simulation** (later: circuits, mobs with the server's RNG state) runs locally
  without sending anything. Its results are compared with the server's tick-stamped changes
  (below); a wrong prediction is replaced by the server's state. What clients predict is
  configurable, with sensible defaults. Clients can't predict what crosses the edge of their
  loaded area (long-distance networks, §11).
- **Entities:** creation by a predicted action gets a provisional id; the server's ack maps
  it to the real one. The client predicts entities whole (an item's motion, its pickup by the
  local player, its despawning) on the server's timeline, recording its predictions by server
  tick, and compares each server state with the prediction for the same tick; a predicted
  pickup or despawn the server didn't make comes back that way. The server sends each
  entity's state on the entity's ticks (10 Hz, spread by id) while it changes, and the client
  simulates it in between. An entity whose state hasn't changed since last sent is left out,
  as compression only: the client knows the schedule, so on an entity's tick it takes the
  missing state to be the last one sent and checks it like any other. (Without that, a
  prediction going wrong while the server's entity lies still would never be corrected.)
  The alternative, sending state only when something disturbs the prediction, was rejected:
  too many things can change an entity's course (a mob's behaviour above all), and every
  missed case would let client and server drift apart silently.

### Time

There is no shared clock. The client's timeline is **ahead** of the server's by the **lead**:
roughly the upload latency plus a margin.

- Each action's ack names the server tick it was applied at (the tick of the update that
  acknowledges it: everything in an update happened in its tick), which gives that action's
  exact lead. Predicted consequences of an action (a mechanism started by a lever) are anchored to
  it: step k of the mechanism is predicted at client tick C + k and happens at server tick
  S + k, so they compare exactly whatever the latency.
- State the server sends is stamped with its tick. The client maps it onto its own timeline
  with the current lead estimate, compares it with the prediction it recorded for that tick
  (keeping about one round trip of history per predicted object), and on a mismatch takes the
  server's state and re-simulates forward to the present.
- The lead the client sees is the upload latency plus how long the server holds its ticks
  before playing them back (Players). The server never plays back faster than real time, so
  the lead (counted in tick numbers) only rises, when playback pauses because a tick hadn't
  arrived, and doesn't fall back by itself after a latency spike.
- **Lead:** exact, not estimated: each played tick reports the server tick it was played at,
  and the lead is the latest such difference. It only rises, at a pause because a tick arrived
  late: the server never plays a tick before the lead so far makes it due, so a client
  skipping ticks after a stall (as at startup) doesn't lower it. The client learns of a change
  a round trip later and predicts with the old lead until then, so changes should be rare; it
  then brings the predicted objects forward by the change.
- **Pace** (as in Overwatch's input-buffer control): the client keeps the time its ticks
  wait at the server short but enough for jitter, by running its clock slightly faster or
  slower than real time. Faster while the delay to the server rises, so its ticks set out
  sooner and playback doesn't pause; slower after the delay fell, so they don't wait longer
  than needed. A sudden rise larger than the margin still pauses playback once: the server
  can't play a tick it hasn't received, and it doesn't extrapolate. The server's reports are a
  round trip old, so the client corrects them by how much its pace has moved its clock since
  it sent that tick (otherwise the control overshoots and oscillates).
- The delay from the server to the client doesn't affect the lead or the pace (both are
  measured at the server); it only delays what the client sees of the server's state.
- Game time (day/night) uses the server's clock through the same mapping.
- **Playout:** what the client doesn't predict (other players, circuits, blocks others change)
  is shown in the past, as the server sent it; the client can't extrapolate it. Shown as
  updates arrive, it would inherit the jitter of the way back and every change in its delay (a
  lamp flashing at a steady rate would flash unevenly). So the client holds the server's
  updates in a jitter buffer and applies them at an even pace, a margin behind the latest
  arrival of the last couple of seconds; changes in the delay are followed by playing out
  slightly faster or slower than real time (large ones are jumped). Whole updates are held,
  not parts: everything unpredicted is shown as of one server tick, so a player pressing a
  button and the lamp it lights are seen together, and every piece of server state still comes
  with its acknowledgement. Corrections of predictions arrive the margin later, which only
  shows when a prediction was wrong. The delay from the client to the server doesn't affect
  it.

### Players

Players are their own category, not entities: they're driven by human input, which no one
else can predict.

- **Inputs, not poses:** a client sends its player's controls (movement, look, hand buttons,
  and mode switches such as flight) for every tick it simulates, stamped with that tick, in
  order on a reliable stream, together with its actions. A tick whose controls didn't change
  is sent as a short "same as before", so the server always knows exactly which ticks are
  confirmed. The client's clock skipping ahead after a stall is sent as an event too ("skipped
  to tick X"), since the client didn't simulate those ticks either. Bandwidth is a few dozen
  bytes per tick, batched into packets.
- **The server simulates the player** with the same engine code, on the client's timeline. It
  plays each client's inputs back at real-time rate (at most one tick per server tick), a
  little behind their arrival. Normally an input arrives before it is needed. When one hasn't
  arrived (a lost packet waiting to be resent), that player's playback **pauses** until it
  has, plus a small margin for jitter: no extrapolation and no re-simulation, so nothing that
  already happened is rewritten. Others see that player stand still for the moment, and the
  buffer delay grows after a loss spike; the client's pace brings it back down (Time).
  An action is applied when playback reaches the tick it was taken at.
- **Validation needs no rules of its own:** the server's simulation *is* the rules. A client
  whose clock runs fast only lengthens its queue (playback never runs faster than real time).
  Flight is an input the server accepts or ignores. Break times are counted in played-back
  ticks, exact for an honest client, with no tolerance. The eye's glide after a change of eye
  height is part of the simulated state, not reported. Breaking and placing are accepted only
  if the server's simulation of the hands, at that tick, did exactly the same; that covers
  reach from its eye, aim, the breaking state and how long the button was held, and the held
  item. What the hands do doesn't depend on whether their actions were accepted, so the two
  simulations stay in step even when the server refuses one. Actions are then checked against
  the world as any others are.
- **Reconciling the own player:** the server's state of the player at client tick C can
  differ from the client's prediction, because the server simulates tick C in its world as it
  is when playback reaches C. That world is newer, by about a round trip, than the one the
  client predicted C in (another player's block placed or removed, later pushes). The server
  sends the player's whole movement state (body, velocity, ground contact, jump wait, eye lag,
  hands, mode) as of the last tick it played back. The client compares it with what it
  recorded for that tick: agreement (the usual case) changes nothing; on a mismatch it takes
  the server's state and re-simulates its inputs since. This is the rule used for blocks:
  server state is compared with the prediction as of what the server has seen.
  The ticks after the last one played are predictions of what the server *will* compute, in
  its world as it is when playback gets there. So when an update changes the world where it
  could affect them (another player places a block where this one is walking), the client
  re-simulates them at once from the server's state at the last played tick, as the server
  will. Otherwise it would learn of the correction only a round trip later, when the server
  has played those ticks; this way it is corrected as soon as it learns of the change, and the
  server's states then confirm it.
  A delayed message still can't walk the player off a cliff (the reason for the earlier plan
  of making the client the source of truth for its movement): inputs are played back by their
  tick, so a delay changes when the server simulates a tick, not what happens in it.
- **Teleports, pushes, knockback** (server-side changes to the player: admin moves, later
  spawning, knockback) are made at the current playback tick and reach the client as a
  reconciliation like any other: it re-simulates its later inputs on top. They need no
  numbering or acknowledgement. Fall damage (later) comes from the server's simulation.
- **Determinism:** agreement is checked exactly (as it already is for loose items), so the
  client and server must compute bit-identical results from the same inputs and world. Basic
  floating-point arithmetic and `sqrt` are exact under IEEE 754; transcendental functions
  (`exp`, `sin_cos`, …) come from the platform's maths library and can differ between
  platforms. The engine uses the `libm` crate (a pure-Rust port of musl's libm, the same on
  every platform) instead, enforced with clippy's `disallowed_methods`
  (`crates/engine/clippy.toml`); glam's `libm` feature does the same for glam.
- **Other players:** the server broadcasts every tick what others need to draw them:
  position, look, body state, held item (from the server's inventory, so it can't be faked),
  swinging and breaking. They are shown as the server simulated them, through the playout
  (Time), so in step with the world around them. A player whose inputs reached the server late
  is seen to stop for the moment playback paused there, as they did in the server's world.
- **Identity:** players are known by name. An optional server password may come later.
  Player data (pose, inventory) is saved by name.

### Transport

- **QUIC** (`quinn`): encrypted, congestion-controlled, with several reliable ordered streams
  plus unreliable datagrams.
- Anything that must stay in order relative to something else goes on the same stream
  (a column and the changes to it; a client's inputs and its actions). A client's inputs and
  actions never wait behind column data: they have the client-to-server direction of the
  stream to themselves.
- **No unreliable messages for game state.** Data that seems latest-value-wins (poses) still
  opened whole classes of subtle bugs when sent unreliably: reordering against the reliable
  messages it depends on, and gaps the receiver must guess across. The messages are small, so
  the gain was little. Datagrams are left for later, if a measured need appears.
- Stream flow control gives backpressure: chunks are sent only as the stream has room.
- **Handshake:** name, protocol version, and the content's registries (or a hash), since
  messages carry runtime ids.
- Block changes from one tick go in one message, grouped by column (no added latency).

### As built (phases 3–5)

- **Crates:** the predicting engine is `lambda_engine::Replica`; `lambda_net` holds the
  protocol (`protocol`), links (`link`, `quic`), the server's side (`host::Host`, driving an
  `Engine` with players whose `Control` is `Remote`, and `playback`) and the client's
  (`remote::Remote`, driving a `Replica`). The client's `session` picks single-player or a
  server.
- **Messages** (postcard): on QUIC, the control stream begins with an unversioned 8-byte wire
  header (`LSUR` + `PROTOCOL_VERSION`) and ALPN (`lambda-survival/1`) so version mismatches
  always produce a clean refusal even if message schemas change. After that, the client sends
  `Hello` (protocol version, content fingerprint, name, load radius), then `Input` messages
  (one per tick: `Tick(controls)`, `Same`, `Skip(n)`, `Action { seq, action }`),
  `ReceivedColumns` acknowledgements for chunks received on the bulk stream, and `Bye` on clean
  disconnect. Ticks are numbered implicitly from the server tick in the welcome; an action's
  place in the list says which tick it followed. The server answers `Welcome` (world shape,
  server tick, runtime `WelcomePlayer` state and inventory) or `Refused`, sends `Kicked` on
  post-join disconnect/shutdown, sends one `Update` per tick on the high-priority control
  stream (unloaded columns, block changes, `InventoryDelta` for changed slots/selection/cursor,
  entity changes, rejected actions, last acknowledged action, `Played`, and other players), and
  streams new chunk columns (`BulkColumn`, compact runtime-id binary + bounded LZ4, no save-file
  names or modified masks) over a separate lower-priority unidirectional bulk stream so chunk
  transfers never block tick updates.
- **Protocol version:** released versions count up from 1; between releases, every commit
  that changes the messages picks a new number from 2³¹ up (development builds), so builds
  from different commits refuse each other instead of misreading messages.
- **Content check:** `Content::fingerprint` (canonical hash of the parsed block and item
  registries, independent of RON comments and whitespace) must match.
- **Server:** before each tick, `Host::receive` plays back each client's next tick and the
  actions after it, and `Host::send` reports `changes.tick` after it: an update's tick is the
  one everything in it happened in (playback, acknowledgements; states are as of its end), so
  an action's server tick is its acknowledging update's. Columns are encoded once per tick and
  shared across clients, dispatched up to 16 columns / 512 KiB per tick per client (with at
  most 64 in flight and none while > 1 MB is backlogged); block edits to in-flight columns are
  buffered and flushed as soon as `ReceivedColumns` arrives. Entities' states go out at once
  when new to the client, otherwise every 6 ticks (10 Hz, spread over the ticks by id) if
  they changed since last sent.
- **Client:** the replica records each accepted action's block changes and provisional items
  (ids from 2⁶³ up). Server state reaches it only as whole updates (`Replica::receive` with a
  `ServerUpdate`, which carries the acknowledgement; the playout lets it through when due and
  `replica::server` applies the parts in order), so no server state can be applied without knowing which actions it includes. A
  server block state is as of the actions up to the update's
  acknowledgement, so it is compared with the prediction as of those actions, not with what
  the client shows (which may include later actions): usually they agree, which confirms the
  prediction and changes nothing. (Comparing with what the client shows would make a block
  placed and broken again before the server confirmed the place reappear for a round trip.)
  If they disagree, the server's state replaces the prediction, and later pending actions'
  changes to the block are kept where they still fit (the server will refuse the others).
  A rejection undoes the action (each block it changed is predicted again from before it,
  with later pending changes kept where they fit); an acknowledgement drops it and its
  provisional items (the server's real items arrive in the same update). The inventory is the
  server's (as of the update's acknowledgement) with the pending actions it doesn't include
  redone on top (`action::redo_on_inventory`).
- **Playback** (`lambda_net::playback`): each server tick plays back the client's next tick if
  it has arrived (`Engine::play`: the player simulated with its controls), then the actions
  after it, up to the next tick. When the next tick hasn't arrived, playback pauses, and
  resumes once that tick has waited 2 ticks (`PLAYBACK_MARGIN`). No tick is played before the
  lead so far makes it due (the client's tick number plus the last played tick's server tick
  less its client tick), so the lead never falls. Each played tick's
  `wait` is how long it waited between arriving and being played. A client more than 600 ticks ahead of
  playback is disconnected.
- **Hands checked by simulation:** `Player::simulate` (movement, then hands) is the one way a
  player's tick is simulated, on every engine. The breaking and placing the hands did are kept
  until the next tick, and `Player::act` accepts only those (`Refusal::NotByHands`). A client
  can't break or place directly (`Replica::act` is private); tests drive the hands.
- **Reconciling the own player** (`replica::own`): the replica records each tick's controls,
  held block and resulting `PlayerState` (movement and hands; up to 600 ticks). A `Played`
  state equal to the recorded one confirms it; otherwise the player takes the server's state
  and the recorded ticks since are simulated again (their actions aren't redone).
  `Replica::corrected_player` counts corrections. A server-side change while playback waits
  (a teleport) is sent with the same tick and a new state, which corrects like any mismatch.
  The recorded ticks are also simulated again (without counting a correction) when an update
  changes blocks, or brings columns, within reach plus the player's height (along each axis)
  of where the player was in any of them.
- **Pace** (`replica::timing`): the replica remembers, for each tick it sends, how far pacing
  has moved its clock from real time (`drift`). Each `Played` then gives a sample of the delay
  to the server without the drift (arrival tick − client tick − drift then). The next tick's
  wait is predicted as lead − drift now − the largest delay of the last 2 s; the clock runs at
  1 − 2% of the difference from a 2-tick target per tick, within ±5%, and at real time within
  half a tick of it (`Replica::pace`, which `Remote` and the interface's tick accumulator
  follow).
- **Controls** take effect from the next tick on every engine (on the replica too, though it
  could apply them at once: the server gets them with that tick, so an action before it, such
  as throwing an item, must see the last tick's look). They are sanitised when set (`PlayerInput::sanitized`: axes within ±1, the look
  finite, the pitch within ±90°), on every engine, so a client's prediction sees what the
  server sees. Flight is a control (`MoveInput::fly`, level-triggered: the mode switches at
  the start of the next tick), so it is predicted and played back like movement. Placing the
  player (`--pos`) only works on an engine of our own; on a server, teleports are the
  server's (`Player::place_eye` on its engine).
- **Lead:** the latest `Played`'s server tick less its client tick. The client's game time
  is its tick plus the lead, and its entities follow it (when the lead rises, they are
  simulated forward by the rise, at most 60 ticks per tick).
- **Entities** (`lambda_engine::entities`): an `Entity` enum with a variant per kind (only
  `Item` so far), each with an `EntityState`: what the server sends and the client's
  prediction is checked against. It holds all the entity's simulation depends on (an item's
  stack, body, and the server ticks from which it can be picked up and at which it despawns:
  times, not countdowns, so the state of an entity at rest doesn't change). `Entity::step`
  simulates it, the same on every engine. `Entities::now` is the server tick under way;
  actions spawn entities in it and `Entities::step` ends it. Players pick up items at the end
  of their tick (`Entities::pick_up`). A new kind adds a variant; sending, prediction and
  correction (`replica::entities`) work for it unchanged.
- **Predicted entities** (`replica::entities`): the replica's entities run on the server's
  timeline: at the start of each client tick C they are brought to the end of server tick
  C + lead − 1, as on the server, which plays C after its entities' tick C + lead − 1; then
  the local player moves and picks up items as they are. Each entity's predicted states are
  recorded by server tick (when they change, gone ones as `None`), and kept until the server
  has reported a later tick, whatever the latency (its updates come in order, so it won't ask
  about earlier ones; a fixed window made dropped items picked up quickly at 2 s latency
  reappear, their predictions forgotten before the server's report came). A server state at
  the end of tick T is compared with the prediction for T: equal changes nothing; otherwise
  the entity takes it and is simulated from T all the way to the present.
  On an entity's ticks (`replica::state_due`, shared with the server), an entity the update
  doesn't mention is checked against the state last sent. `Removed` simply removes.
- **Unconfirmed actions and pickups** (`replica::unconfirmed`): the server's state is as of
  the actions it acknowledged and the ticks it played; the local player's pending actions and
  their pickups in unplayed ticks are redone on top, in the server's order (tick C, its
  pickups, then the actions after it). Pickups are never stored: every tick and after every
  update they are derived from the player's recorded state in each unplayed tick C, the
  predicted items at the end of server tick C + lead − 1, and the inventory so far, with the
  same rule as the server (`entities::picks_up`, in order of id). So they follow whatever
  changes (the player or an item corrected, the lead, a refused action, an item someone else
  took) without bookkeeping that could go stale, and the predicted items stay as the server
  will have them before it plays the pickups, so its states of them compare equal. Items taken
  whole are hidden (`Replica::items`); what was taken goes into the inventory. (Two earlier
  designs stored pickups when predicted: corrections of the player or the items, or a lead
  change, left them stale, and items reappeared for a round trip at high latency.)
- **Predicted entities are kept:** the server tells the client which of its actions spawned an
  entity (`cause` in `EntityChange::State`); the entity the client predicted for that action
  takes the server's id and keeps its state and history, so the server's state of it is
  checked like any other. How an entity looks (an item's animation phase) comes from a seed
  fixed when it first appears in an engine (`Entity::seed`), not from its id, so it survives
  the rename.
- **Clock:** the client's clock keeps pace with real time (at the pace above), as the
  server's does: if it falls more than 3 ticks behind (a stall, or ticks dropped to catch up)
  it skips ahead, telling the server (`Skip`), so the lead stays put. Animations run on this
  steady clock, not on the game time (which follows the lead estimate).
- **Transport:** QUIC via `quinn` on a single-threaded Tokio runtime; one high-priority
  bidirectional control stream and one lower-priority server→client unidirectional bulk stream
  (frames: `u32` length + message, read incrementally with asymmetric size limits and bounded
  queues). No datagrams. The server persists its self-signed certificate and key in the world
  directory and both sides log its fingerprint. Binds dual-stack `[::]:24600` (falling back to
  IPv4) by default.
- **Links** can delay what they send and receive (`--simulate-latency`, or one direction with
  `--simulate-upload-latency`/`--simulate-download-latency`; the multiplayer tests run over
  in-memory links with 50 ms each way). The delay can change over time (`net::latency`):
  steps (`50,200@3`) and ramps (`50~200~50@10`), cycling. Messages stay in order when the
  delay falls, as on a stream.
- **Poses** (`player::Pose`) are what others see of a player's body and hands: the body, eyes
  and look, the block being broken and for how many ticks the button has been held on it
  (`Breaking`), and how far through a swing the arm is. Since the server simulates every
  player, it takes them from its own simulation.
- **Other players:** what others see of a player is their `Appearance`: the pose, and the
  held item from the server's copy of their inventory. The server sends each client the
  players in its view (`PlayerChange` in each `Update`: entered with their name, seen, left),
  an appearance only when it changed. A player is shown once a tick of theirs has been played.
- **Playout** (`replica::playout`): every update's arrival is a sample of `server tick −
  real time`, where real time is the client's clock plus the drift its pacing caused (so the
  pace doesn't disturb the playout). An update is applied at the first client tick by which
  real time + offset has reached its tick; the offset heads for the smallest sample of the last
  2 s (the latest arrival) minus 1 tick, slewing at up to 5% of real time and jumping changes
  over 30 ticks.
- **Other players** (`replica::others`) keep their appearance from before and after the last
  update applied, and are drawn between the two as real time moves through the following
  tick (so a tick behind the playout). Positions, look and swing are interpolated; the rest is
  the nearer one's. A player not mentioned in an update looks as before. The replica counts
  other players' poses when checking that a placed block doesn't land in someone.
- **Drawing** (client `render::figures`): box figures with Minecraft's proportions, textured
  with a 64×64 skin in Minecraft's layout (classic arms, no overlay layers), so existing skins
  can be used later. A figure is 32 of its pixels tall and as tall as the player's box, so its
  pixels are 0.9 of a block's. Skins live in their own texture array (`skin/` textures). The
  figure faces the look's yaw, the head tilted to its pitch, lying face down while swimming or crawling. Legs
  and arms swing with the distance walked; the right arm is raised while holding something
  and swings with the pose's swing. The held item is in the right hand. Cracks are drawn on
  every block being broken, by anyone.
- **Not yet:**
  - The rate of entity updates isn't configurable (per kind), and one tick's block changes
    aren't grouped by column.
  - The server sends at the full tick rate (no separate network rate), and encodes columns
    on its tick thread.
  - A correction of the own player moves the camera at once; it should glide.
  - Re-simulating the own player runs in the world as it is now, so blocks the client's later
    pending actions changed are already there for earlier ticks (rarely matters; the next
    comparison corrects it).
  - Flight is accepted from anyone (permissions come with milestone 8).
  - The player's state goes out every tick it changes (about 150 bytes); it could go less
    often while the client's prediction keeps being confirmed.
  - Figures jump between poses (standing, lying, the arm raised to hold); they should
    transition. Everyone wears the default skin.
  - No name tags yet; players don't collide with each other.
  - Clients can't run admin commands.

### Plan

1. ~~**Single-player on the new architecture:** the engine (world, light, rules, player and
   item physics, actions and deltas) and the interface on top of it, with no in-process
   protocol.~~ Done. The old in-process protocol is in the git history.
2. ~~**Player persistence:** pose and inventory saved by name.~~ Done.
3. ~~**Networking:** serialisation, QUIC transport, handshake, the dedicated server accepting
   connections; the predicting engine with acks, rollback, tick stamps and lead.~~ Done.
4. ~~**Other players:** per-tick poses, appearance broadcast (with the held item and what
   they're breaking, which the pose has to carry first), jitter buffer.~~ Done.
5. ~~**Server-simulated players:** inputs instead of poses, on their own reliable stream; input
   playback with pausing; the client reconciling its own player; `libm` for simulated maths
   (see Players).~~ Done. A first attempt, discarded, kept per-tick poses sent unreliably and checked
   them against physical bounds (speed, a ballistic rise since the last support, axis-by-axis
   paths between poses), since lost poses rule out re-simulating. It needed tolerances that
   favoured cheaters (breaks up to 0.1 s early), had to hold poses until the actions before
   them arrived, and still corrected honest players: a landing hidden among lost poses, support
   removed by someone else at more than about 0.28 s round trip (a jump's time to its apex),
   and a stall draining the clock budget.

## 13. Milestones for v0.1

1. ~~Workspace, registries, chunk storage, save format.~~ Done.
2. ~~Server world container: chunk loading/generation/saving around players, ticking skeleton.~~ Done.
3. ~~Client renderer: window, chunk meshing, textures, lighting (sky and block), fog, day/night.~~ Done.
4. ~~Player: movement and physics, breaking and placing blocks, inventory.~~ Done.
5. ~~Networking: dedicated server plus multiple clients, persistence of players (and their
   inventories), on the engine/interface architecture of §12.~~ Done.
6. World generation (§7): the planet simulation (tectonics, climate, erosion, drainage, soils,
   placers), terrain with river channels (static water), caves, ores, vegetation, world
   upgrades, plus a debug map viewer. ← *next*
   - ~~6a. Framework: chunk passes and cell-placed features, random streams, periodic noise,
     the taller world, regenerate-and-merge upgrades, golden tests, the viewer skeleton.~~
     Done, with placeholders for the planet simulation (noise elevation), the terrain and
     trees.
   - ~~6b. Planet simulation, inspected with the viewer.~~ Done.
   - ~~6c. Terrain and rivers.~~ Done.
   - 6d. Caves, ores, surface and vegetation, with the blocks they need. In order: ~~cross-section
     view; rock formations; rock from its geological history, with faults, and
     erosion by the rock exposed; deposits in the strata, sediment and surface; fissures
     and veins along faults; their side passages, and ore in pockets and lodes~~ (done); karst; volcanic caves; rich tin and copper; surface and vegetation.
     (With the last: bogs should look like bogs. Peat soil covers 2.6 % of the land, but lies
     under grass blocks, so hardly any shows; look at its distribution then, too.)
   - 6e. Spawn selection, tuning, and the first compatible version (`OLDEST_COMPATIBLE`).
7. Basic crafting (moved after world generation, which decides what materials exist). With it,
   **torches** that light the surroundings while held, and are too costly to leave all over a cave, so
   its passages stay dark behind the player. That needs moving light. Marking the way is for items of
   its own, and lighting bases for longer-lasting lights, up to electric ones.
8. Usability: menus, settings, permissions (e.g. who may fly), and whatever else the game
   needs to be comfortable to play.

### After v0.1

- **v0.2: hydrology** (§7, with a list of what it touches): flowing rivers from the generated steady
  state, with local simulation where players disturb the water. Together with climate, weather and seasons,
  which it depends on; and with what playing v0.1 taught.
- **Then survival** (health, hunger, mobs), and torches that burn down.

World generation may break compatibility until survival has come. Only around then does a
long-running world start.

Every major change is followed by a code review and refactoring pass.
