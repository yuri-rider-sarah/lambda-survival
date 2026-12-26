# Lambda Survival

A multiplayer voxel survival game in Rust (custom wgpu engine). The full design is in
`docs/design.md`. Read it before making architectural changes, and update it when decisions change.

## Conventions

- Workspace crates live in `crates/`. A crate depends only on the public APIs of lower crates
  (see the architecture diagram in the design doc). Keep internals private, and expose small,
  documented APIs.
- Performance beats abstract purity in hot paths (meshing, lighting, chunk access, worldgen
  inner loops). Document why when a shortcut crosses a boundary.
- Axes: x = east, y = north, **z = up**. Chunks are `CHUNK_SIZE` (32) wide; never hard-code
  the chunk size.
- World X coordinates wrap. Always canonicalise and compute offsets through `WorldShape`. Never
  subtract raw X coordinates.
- Never persist runtime ids (`BlockState`, `BlockTypeId`, `ItemId`). Persist string names.
- Changes to the save format require bumping the relevant version and adding a migration.
- Changes to the network messages require a new `PROTOCOL_VERSION` in the development range
  (see `crates/net/src/protocol.rs`); a release sets the next released number.
- World generation passes must be pure, order-independent functions of seed + stored planet
  data + position. Any change to their output bumps `GENERATOR_VERSION`; a change to the planet
  simulation, or to terrain beyond a few blocks where nobody is likely to have built, also
  sets `OLDEST_COMPATIBLE` (design doc §7).
- Engine and worldgen maths must give bit-identical results on every platform (predictions and
  generated chunks are compared exactly): use `libm` for transcendental functions, never
  `f64::exp`, `f32::sin_cos`, etc. (enforced by `crates/engine/clippy.toml` and
  `crates/worldgen/clippy.toml`).
- Adding a block: add an entry to `assets/content/blocks.ron` plus its 16×16 PNG texture(s)
  under `assets/textures/block/` (picked up automatically at build time). Adding a non-block
  item: an entry in `assets/content/items.ron` plus a texture under `assets/textures/item/`.
- Entity models (players, later mobs) use pixels about the size of blocks' (1/16 block; a
  small scale to fit a body's box is fine). Players have Minecraft's proportions and skin
  layout, so existing skins work.
- Visuals simulate real-world physics (optics, light transport) with simple models wherever
  that's reasonable, with constants near real physical values, instead of hand-tuned looks.
- If work on one system keeps fighting another (its limits, rules or data model), consider
  that the other system may be what's wrong. Prefer improving it so the two integrate, even if
  that changes its established design, over a workaround. (Example: underwater lighting was
  fixed by giving the light engine fractional levels and physical water absorption, not by
  recomputing brightness in the shader.)
- World generation matches the Earth's proportions: how common each rock, biome, climate,
  landform and so on is should come near its real share of the Earth's surface (look the numbers
  up, with a source), unless the design doc gives a reason to differ. Tune against a measured
  report over several worlds, not by eye (e.g. `exposed_rocks` in
  `crates/worldgen/src/reports.rs`), and prefer changing how things form over adding quotas.
- When a feature depends on water or could interact with it, add it to "What hydrology touches"
  in the design doc (§7), so that the hydrology milestone needn't search for it.
- Give tunable values named constants (with a doc comment and units) instead of inline
  literals, especially gameplay-relevant ones, in Rust and in shaders.
- Keep items private unless another module needs them; don't make helpers `pub` just because
  a public function uses them.
- Modularity applies at every level: crates, modules, submodules. Each should be modifiable
  without knowing other modules' implementation details.
- Be proactive about maintainability: don't hesitate to make major reorganisations, during
  reviews or otherwise.
- After each major change, run a code review and refactoring pass. Look for (non-exhaustive):
  - large modules that could be split (keep files under ~1000 lines unless a split would be
    forced);
  - modules or functions that no longer serve a purpose and could be folded into others;
  - code repeated across modules that should be factored out;
  - types that encode redundant information or data that's no longer needed;
  - **bugs that the structure made easy**: when a bug was found (in review or by the user),
    ask whether the code's shape invited it, and restructure so that kind of mistake is hard
    to make, rather than only fixing the instance. A mistake made more than once is a strong
    sign. (Example: server state reached the multiplayer replica through separate methods
    that each had to be told which actions it included, and three of them got it wrong; now
    it only arrives as whole updates carrying their acknowledgement.)

## Commands

- `cargo build` / `cargo test --workspace`
- `cargo clippy --workspace --all-targets`
- `cargo fmt --all` (config in `rustfmt.toml`)
- `cargo run --release -p lambda_client -- --world <dir>`: single-player (WASD walk, Space
  jump/swim up, Shift crawl/dive, both to drop off a ledge while crawling; F toggles flight
  with Space/Shift up/down and Ctrl fast; click to capture the mouse, Esc to release; hold
  left button to break, right to place; 1–9/wheel select the hotbar slot, 0 empty hand; Q
  throws one item, Ctrl+Q the stack; E inventory)
- `cargo run --release -p lambda_client -- --world <dir> --screenshot out.png --pos x,y,z --look yaw,pitch --time-of-day 0.5 --day-of-year 20`:
  off-screen render, for checking visual changes (`--hud`, `--inventory` and
  `--give item[:count]` show the interface)
- `cargo run -p lambda_server -- --world <dir> [--port 24600]`: dedicated server (console:
  `help`); join with `lambda_client --connect <host[:port]> --name <name>` (add
  `--simulate-latency <profile>` to try prediction at high latency, or
  `--simulate-upload-latency`/`--simulate-download-latency` for one direction; a profile is
  milliseconds, or changing over time: `50,200@3` steps every 3 s, `50~200~50@10` ramps)
- `cargo run --release -p lambda_mapview -- (--world <dir> | --seed <n> [--shape c,s]) [--layer <name>] [--at x,y] [--zoom <blocks per point>]`:
  interactive map of the planet's layers (pin a place to get its `--pos` for the game; zoomed
  in, it shows the generated surface; Shift+drag draws a line to see its cross-section). Add `--out map.png [--layer a,b,…] [--scale <blocks
  per pixel>] [--window x0,y0,x1,y1]` to write PNGs instead, `--out section.png --section
  x0,y0,x1,y1 [--heights z0,z1]` for a vertical cross-section of the generated blocks, or
  `--probe x,y` to print a cell. The `exposed` layer marks where ores show on the surface and how
  common each is (`--only coal,banded_iron` for some), and `caves` where caves are, by depth
  (`--depths 0,60` for some)
  (`--help` lists the layers; a small `--shape` such as `1024,512` simulates in a few seconds)
- `python3 tools/pixelart.py [--sheet sheet.png]`: convert the hand-written pixel art in
  `assets/textures/src/*.txt` to PNGs (the sheet shows each texture tiled 3×3)
- `python3 tools/skinconvert.py <minecraft-skin.png> <out.png> [--slim | --classic]`: convert a
  Minecraft skin (legacy 64×32, or 64×64 with classic or slim arms) to the game's format
  (overlays painted onto the base layer, 4-pixel arms)
