//! Casting rays through the block grid (what the player is looking at).

use glam::DVec3;
use lambda_world::coords::{BlockPos, Face};

/// The first block a ray hits.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct RayHit {
    /// The block hit. X is not canonicalised.
    pub pos: BlockPos,
    /// The face the ray entered it through (the face looking back at the ray's origin). For a
    /// ray starting inside a block, the face it would have entered through.
    pub face: Face,
    /// Distance from the origin to where the ray entered the block.
    pub distance: f64,
}

/// Walks the cells a ray from `origin` in direction `dir` passes through, in order, up to
/// `max_distance`, and returns the first for which `hits` is true. `dir` need not be normalised.
///
/// This is the grid traversal of Amanatides and Woo: each step crosses the nearest cell boundary,
/// so no cell is skipped however the ray is angled.
pub fn raycast(origin: DVec3, dir: DVec3, max_distance: f64, mut hits: impl FnMut(BlockPos) -> bool) -> Option<RayHit> {
    if !origin.is_finite() || !max_distance.is_finite() || max_distance < 0.0 {
        return None;
    }
    let dir = dir.try_normalize()?;
    let mut cell = origin.floor().as_ivec3();
    let step = dir.signum().as_ivec3();
    // Distance along the ray between boundary crossings on each axis, and to the next one.
    let delta = dir.recip().abs();
    let next_boundary = |axis: usize| {
        let o = origin[axis];
        let boundary = if dir[axis] > 0.0 { o.floor() + 1.0 } else { o.floor() };
        if dir[axis] == 0.0 { f64::INFINITY } else { (boundary - o) / dir[axis] }
    };
    let mut t_max = DVec3::new(next_boundary(0), next_boundary(1), next_boundary(2));
    // A ray starting inside a block "entered" it through the face it points away from most.
    let main_axis = dir.abs().max_position();
    let mut face = Face::from_axis(main_axis, dir[main_axis] < 0.0);
    let mut distance = 0.0;
    loop {
        let pos = BlockPos::new(cell.x, cell.y, cell.z);
        if hits(pos) {
            return Some(RayHit { pos, face, distance });
        }
        let axis = t_max.min_position();
        distance = t_max[axis];
        if !distance.is_finite() || distance > max_distance {
            return None;
        }
        cell[axis] += step[axis];
        t_max[axis] += delta[axis];
        face = Face::from_axis(axis, dir[axis] < 0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hits_the_first_block_and_its_near_face() {
        let target = BlockPos::new(3, 0, 0);
        let hit = raycast(DVec3::new(0.5, 0.5, 0.5), DVec3::X, 10.0, |p| p == target).unwrap();
        assert_eq!(hit.pos, target);
        assert_eq!(hit.face, Face::West);
        assert!((hit.distance - 2.5).abs() < 1e-9);

        let below = BlockPos::new(0, 0, -2);
        let hit = raycast(DVec3::new(0.5, 0.5, 1.7), DVec3::new(0.0, 0.01, -1.0), 10.0, |p| p == below).unwrap();
        assert_eq!((hit.pos, hit.face), (below, Face::Up));
    }

    #[test]
    fn respects_the_maximum_distance() {
        let target = BlockPos::new(5, 0, 0);
        assert!(raycast(DVec3::new(0.5, 0.5, 0.5), DVec3::X, 4.4, |p| p == target).is_none());
        assert!(raycast(DVec3::new(0.5, 0.5, 0.5), DVec3::X, 4.6, |p| p == target).is_some());
    }

    #[test]
    fn diagonal_rays_visit_every_cell_they_cross() {
        // A ray at a shallow angle crosses into y = 1 between x = 2 and x = 3; it must visit
        // (2, 1) or (3, 0) on the way, never jumping diagonally.
        let mut visited = Vec::new();
        raycast(DVec3::new(0.5, 0.5, 0.5), DVec3::new(1.0, 0.2, 0.0), 6.0, |p| {
            visited.push((p.x, p.y));
            false
        });
        for w in visited.windows(2) {
            let (a, b) = (w[0], w[1]);
            assert_eq!((b.0 - a.0).abs() + (b.1 - a.1).abs(), 1, "{visited:?}");
        }
    }

    #[test]
    fn negative_coordinates() {
        let target = BlockPos::new(-3, -1, 0);
        let hit = raycast(DVec3::new(-0.5, -0.5, 0.5), DVec3::new(-1.0, -0.2, 0.0), 10.0, |p| p == target).unwrap();
        assert_eq!(hit.pos, target);
        assert_eq!(hit.face, Face::East);
    }
}
