//! Decides which chunks should be loaded.
//!
//! Interest in an area is expressed by [`Ticket`]s (one per player, plus e.g. the spawn area).
//! A chunk is *wanted* if it lies within a ticket's radius and is *kept* while it lies within the
//! radius plus [`UNLOAD_MARGIN`], so moving back and forth across a chunk border doesn't cause
//! repeated loading and unloading.

use crate::engine::MAX_LOAD_RADIUS;
use lambda_world::{ChunkPos, WorldShape};
use rustc_hash::{FxHashMap, FxHashSet};

/// Extra radius, in chunks, within which loaded chunks are kept.
pub const UNLOAD_MARGIN: i32 = 2;

/// A circular area of interest, in chunk units.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Ticket {
    pub center: ChunkPos,
    pub radius: i32,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct TicketId(u64);

pub(crate) struct Streamer {
    shape: WorldShape,
    tickets: FxHashMap<TicketId, Ticket>,
    next_id: u64,
    /// Wanted chunks not yet known to be loaded, nearest first.
    wanted: Vec<ChunkPos>,
    keep: FxHashSet<ChunkPos>,
    /// Tickets changed since the last [`take_changed`](Self::take_changed).
    changed: bool,
}

impl Streamer {
    pub fn new(shape: WorldShape) -> Self {
        Self {
            shape,
            tickets: FxHashMap::default(),
            next_id: 0,
            wanted: Vec::new(),
            keep: FxHashSet::default(),
            changed: false,
        }
    }

    pub fn add_ticket(&mut self, ticket: Ticket) -> TicketId {
        let id = TicketId(self.next_id);
        self.next_id += 1;
        self.tickets.insert(id, self.canonical(ticket));
        self.recompute();
        id
    }

    /// Moves or resizes a ticket. Cheap if nothing changed.
    pub fn update_ticket(&mut self, id: TicketId, ticket: Ticket) {
        let ticket = self.canonical(ticket);
        if let Some(t) = self.tickets.get_mut(&id)
            && *t != ticket
        {
            *t = ticket;
            self.recompute();
        }
    }

    pub fn remove_ticket(&mut self, id: TicketId) {
        if self.tickets.remove(&id).is_some() {
            self.recompute();
        }
    }

    /// Whether a loaded chunk at `pos` should stay loaded.
    pub fn should_keep(&self, pos: ChunkPos) -> bool {
        self.keep.contains(&pos)
    }

    /// Returns whether tickets changed since the last call (i.e. unloading should be checked).
    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    /// Up to `max` chunks to request, nearest first. `loaded` reports chunks that are already
    /// loaded (dropped from the wanted list); `skip` reports chunks to pass over for now
    /// (e.g. already requested).
    pub fn next_to_load(
        &mut self,
        max: usize,
        loaded: impl Fn(ChunkPos) -> bool,
        skip: impl Fn(ChunkPos) -> bool,
    ) -> Vec<ChunkPos> {
        self.wanted.retain(|&p| !loaded(p));
        self.wanted.iter().copied().filter(|&p| !skip(p)).take(max).collect()
    }

    /// Whether every wanted chunk has been loaded. Never true while a wanted chunk has failed
    /// to load.
    pub fn is_settled(&self) -> bool {
        self.wanted.is_empty()
    }

    fn canonical(&self, t: Ticket) -> Ticket {
        Ticket { center: self.shape.canonical_chunk(t.center), radius: t.radius.clamp(0, MAX_LOAD_RADIUS) }
    }

    fn recompute(&mut self) {
        self.changed = true;
        let mut dist: FxHashMap<ChunkPos, i32> = FxHashMap::default();
        self.keep.clear();
        for t in self.tickets.values() {
            let keep_r = t.radius + UNLOAD_MARGIN;
            let keep_r2 = keep_r * keep_r;
            let r2 = t.radius * t.radius;
            for dy in -keep_r..=keep_r {
                let y = t.center.y + dy;
                if y < self.shape.min_chunk_y() || y >= self.shape.max_chunk_y() {
                    continue;
                }
                let dy2 = dy * dy;
                for dx in -keep_r..=keep_r {
                    let d2 = dx * dx + dy2;
                    if d2 > keep_r2 {
                        continue;
                    }
                    let p = self.shape.canonical_chunk(ChunkPos::new(t.center.x + dx, y));
                    self.keep.insert(p);
                    if d2 <= r2 {
                        dist.entry(p).and_modify(|d| *d = (*d).min(d2)).or_insert(d2);
                    }
                }
            }
        }
        let mut wanted: Vec<_> = dist.into_iter().collect();
        wanted.sort_unstable_by_key(|&(p, d)| (d, p));
        self.wanted = wanted.into_iter().map(|(p, _)| p).collect();
    }
}

/// The column containing horizontal position `(x, y)`.
pub fn chunk_at(shape: WorldShape, x: f64, y: f64) -> ChunkPos {
    shape.chunk_at(x, y)
}

/// Whether `p` lies within `radius` chunks of `center`, around the cylinder.
pub fn in_disc(shape: WorldShape, center: ChunkPos, p: ChunkPos, radius: i32) -> bool {
    let dx = shape.delta_chunk_x(center.x, p.x);
    let dy = p.y - center.y;
    dx * dx + dy * dy <= radius * radius
}

/// Chunk offsets within a disc of `radius`, nearest first.
pub fn disc_offsets(radius: i32) -> Vec<(i32, i32)> {
    let mut v: Vec<_> = (-radius..=radius)
        .flat_map(|dy| (-radius..=radius).map(move |dx| (dx, dy)))
        .filter(|&(dx, dy)| dx * dx + dy * dy <= radius * radius)
        .collect();
    v.sort_by_key(|&(dx, dy)| (dx * dx + dy * dy, dy, dx));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape() -> WorldShape {
        WorldShape::new(16, 16).unwrap()
    }

    #[test]
    fn nearest_first_and_wrapping() {
        let mut s = Streamer::new(shape());
        s.add_ticket(Ticket { center: ChunkPos::new(0, 0), radius: 2 });
        let all = s.next_to_load(usize::MAX, |_| false, |_| false);
        assert_eq!(all[0], ChunkPos::new(0, 0));
        assert_eq!(all.len(), 13); // radius-2 disc
        assert!(all.contains(&ChunkPos::new(15, 0)), "wraps around X");
        assert!(s.should_keep(ChunkPos::new(0, 4)));
        assert!(!s.should_keep(ChunkPos::new(0, 5)));
    }

    #[test]
    fn clipped_at_poles_and_settles() {
        let mut s = Streamer::new(shape());
        let id = s.add_ticket(Ticket { center: ChunkPos::new(0, 7), radius: 3 });
        assert!(s.take_changed());
        let all = s.next_to_load(usize::MAX, |_| false, |_| false);
        assert!(all.iter().all(|p| p.y < 8));
        let loaded: FxHashSet<_> = all.iter().copied().collect();
        assert!(s.next_to_load(10, |p| loaded.contains(&p), |_| false).is_empty());
        assert!(s.is_settled());

        s.update_ticket(id, Ticket { center: ChunkPos::new(0, 7), radius: 3 });
        assert!(!s.take_changed(), "no-op update");
        s.remove_ticket(id);
        assert!(s.take_changed());
        assert!(!s.should_keep(ChunkPos::new(0, 7)));
    }
}
