//! The water around the camera, which the shaders need to draw the view from under water
//! (see `shaders/water.wgsl`).

use glam::DVec3;
use lambda_engine::World;
use lambda_engine::physics::BlockSource;
use lambda_engine::world::MAX_LIGHT;
use lambda_world::BlockPos;

/// How far up the surface is looked for (blocks). Water deeper than this is treated as roofed
/// over, which only matters for the light reaching the camera and the view of the sky.
const MAX_SURFACE_SEARCH: i32 = 64;

/// What the camera is immersed in.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct WaterView {
    /// Whether the camera is in a liquid.
    pub in_water: bool,
    /// Depth of the camera below the surface of the liquid, if the surface is open to the air
    /// (not under a roof or out of reach).
    pub surface_depth: Option<f32>,
    /// Sky light (in steps, up to [`MAX_LIGHT`]) where daylight enters the liquid: just above an
    /// open surface, else at the camera.
    pub sky_light: u8,
    /// Block light (in steps) at the camera.
    pub block_light: u8,
}

impl WaterView {
    /// The view from a camera at `eye`.
    pub fn at(world: &World, eye: DVec3) -> Self {
        let blocks = world.blocks();
        let is_liquid = |p: BlockPos| world.block_at(p).is_some_and(|s| blocks.is_liquid(s));
        let cell = BlockPos::new(eye.x.floor() as i32, eye.y.floor() as i32, eye.z.floor() as i32);
        if !is_liquid(cell) {
            return Self::default();
        }
        let packed = world.light(cell);
        let mut view =
            Self { in_water: true, surface_depth: None, sky_light: (packed >> 8) as u8, block_light: packed as u8 };
        let Some(above) = (1..=MAX_SURFACE_SEARCH).map(|dz| cell.offset(0, 0, dz)).find(|&p| !is_liquid(p)) else {
            return view;
        };
        if world.block_at(above).is_some_and(|s| !blocks.is_opaque(s)) {
            view.surface_depth = Some((above.z as f64 - eye.z) as f32);
            view.sky_light = (world.light(above) >> 8) as u8;
        }
        view
    }

    /// `Globals::water` (see `shaders/common.wgsl`).
    pub fn globals(&self) -> [f32; 4] {
        let flag = |b: bool| if b { 1.0 } else { 0.0 };
        [flag(self.in_water), self.surface_depth.unwrap_or(0.0), flag(self.surface_depth.is_some()), 0.0]
    }

    /// `Globals::water_light`, with `absorption` the light levels water absorbs per block.
    pub fn light_globals(&self, absorption: f32) -> [f32; 4] {
        let max = MAX_LIGHT as f32;
        [self.sky_light as f32 / max, self.block_light as f32 / max, absorption, 0.0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_world::{ChunkColumn, ChunkPos, Content, LocalPos, WorldShape};
    use std::sync::Arc;

    /// A pool of water over z = 0..=4 (surface at 5), on stone, with a stone roof over
    /// x < 8 at z = 5.
    fn pool() -> World {
        let content = Content::load_default().unwrap();
        let blocks = &content.blocks;
        let (stone, water) = (blocks.default_state_of("granite"), blocks.default_state_of("water"));
        let mut world = World::new(WorldShape::new(8, 8).unwrap(), blocks.clone());
        let mut c = ChunkColumn::empty(ChunkPos::new(0, 0));
        for x in 0..32 {
            for y in 0..32 {
                c.set_natural(LocalPos::new(x, y, -1), stone);
                for z in 0..=4 {
                    c.set_natural(LocalPos::new(x, y, z), water);
                }
                if x < 8 {
                    c.set_natural(LocalPos::new(x, y, 5), stone);
                }
            }
        }
        world.insert_lit(Arc::new(c));
        world
    }

    #[test]
    fn camera_in_open_and_roofed_water() {
        let world = pool();
        assert!(!WaterView::at(&world, DVec3::new(20.5, 10.5, 5.5)).in_water, "in the air above");
        let open = WaterView::at(&world, DVec3::new(20.5, 10.5, 3.25));
        assert!(open.in_water);
        assert_eq!(open.surface_depth, Some(1.75));
        assert_eq!(open.sky_light, MAX_LIGHT, "daylight is taken above the surface");
        let roofed = WaterView::at(&world, DVec3::new(2.5, 10.5, 3.25));
        assert!(roofed.in_water);
        assert_eq!(roofed.surface_depth, None);
        assert!(roofed.sky_light < MAX_LIGHT, "under the roof, light is taken at the camera");
    }
}
