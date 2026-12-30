//! What walking through caves is like, measured: how often they fork, how tight they are, and how far
//! it is from one sight of ore to the next.

use std::collections::VecDeque;

/// Places to look from are about this far apart, in blocks walked.
const SPACING: u32 = 8;
/// What leads on from a place is counted this far from it, in blocks walked.
const AROUND: u32 = 14;
/// Pieces of the way on smaller than this (blocks of floor) are only corners.
const LEAST_WAY: usize = 2;
/// Ore this high over the floor, and this far to a side, is in sight of who stands there.
const SIGHT: (i32, i32) = (5, 3);
/// Room a body needs to stand, in blocks.
const STANDING: i32 = 2;
/// Places with more floor around them than this (blocks) are chambers, not passages.
const NARROW: usize = 170;
const NONE: u32 = u32::MAX;

/// Measured over some areas.
#[derive(Default)]
pub struct Walks {
    /// Blocks of floor, and those with room only to crawl.
    floor: usize,
    crawl: usize,
    /// Places by how many ways lead on from them: none, one, two, more; and chambers.
    ways: [usize; 5],
    /// Those places' distances to the nearest sight of ore, in blocks walked (none: no way there).
    to_ore: Vec<u32>,
    /// Blocks of floor in pieces that hold a place to look from, and of these the ones in the same
    /// piece still if nobody could crawl.
    joined: usize,
    joined_upright: usize,
}

/// The floor of an area's caves.
struct Floor {
    size: i32,
    /// Each block of it, its height, and the room over it.
    at: Vec<(i32, i32, i32, i32)>,
    /// The first block of each column in `at`, and the end.
    columns: Vec<u32>,
}

impl Floor {
    /// The blocks of floor one steps to from one.
    fn beside(&self, k: u32) -> impl Iterator<Item = u32> + '_ {
        let (x, y, z, room) = self.at[k as usize];
        [(1, 0), (-1, 0), (0, 1), (0, -1)].into_iter().flat_map(move |(dx, dy)| {
            let (x, y) = (x + dx, y + dy);
            let inside = (0..self.size).contains(&x) && (0..self.size).contains(&y);
            let c = if inside { (y * self.size + x) as usize } else { 0 };
            let range = if inside { self.columns[c]..self.columns[c + 1] } else { 0..0 };
            range.filter(move |&n| {
                let (.., to, over) = self.at[n as usize];
                // Level, or a jump up (or back down it): from where there is room for it, to stand.
                let (low, high) = if to > z { (room, over) } else { (over, room) };
                to == z || (to - z).abs() == 1 && low > STANDING && high >= STANDING
            })
        })
    }

    /// How far every block of floor is from the nearest of `from`, up to `most`, by `allowed` ones.
    fn distances(&self, from: impl Iterator<Item = u32>, allowed: impl Fn(u32) -> bool) -> Vec<u32> {
        let mut distance = vec![NONE; self.at.len()];
        let mut queue: VecDeque<u32> = from.collect();
        queue.iter().for_each(|&k| distance[k as usize] = 0);
        while let Some(k) = queue.pop_front() {
            for n in self.beside(k) {
                if distance[n as usize] == NONE && allowed(n) {
                    distance[n as usize] = distance[k as usize] + 1;
                    queue.push_back(n);
                }
            }
        }
        distance
    }

    /// The blocks nearer than `most` to one, with their distances, nearest first.
    fn near(&self, from: u32, most: u32, seen: &mut [u32]) -> Vec<(u32, u32)> {
        let mut found = vec![(from, 0)];
        seen[from as usize] = from;
        let mut next = 0;
        while let Some(&(k, d)) = found.get(next) {
            next += 1;
            if d == most {
                break;
            }
            for n in self.beside(k) {
                if seen[n as usize] != from {
                    seen[n as usize] = from;
                    found.push((n, d + 1));
                }
            }
        }
        found
    }

    /// The largest joined piece's blocks.
    fn largest(&self, allowed: impl Fn(u32) -> bool) -> usize {
        let mut seen = vec![false; self.at.len()];
        let mut largest = 0;
        for start in 0..self.at.len() as u32 {
            if seen[start as usize] || !allowed(start) {
                continue;
            }
            seen[start as usize] = true;
            let (mut stack, mut n) = (vec![start], 0);
            while let Some(k) = stack.pop() {
                n += 1;
                for m in self.beside(k) {
                    if !seen[m as usize] && allowed(m) {
                        seen[m as usize] = true;
                        stack.push(m);
                    }
                }
            }
            largest = largest.max(n);
        }
        largest
    }
}

impl Walks {
    /// Of an area of `size` × `size` columns, `height` blocks high each, that are open where `state`
    /// (column by column, from the bottom) isn't 0.
    pub fn new(state: &[u8], size: i32, height: i32, is_ore: impl Fn(i32, i32, i32) -> bool) -> Self {
        let mut floor = Floor { size, at: Vec::new(), columns: vec![0] };
        for (c, column) in state.chunks_exact(height as usize).enumerate() {
            let (x, y) = (c as i32 % size, c as i32 / size);
            let mut z = 1;
            while z < column.len() {
                let room = column[z..].iter().take_while(|&&s| s != 0).count();
                if room > 0 {
                    floor.at.push((x, y, z as i32, room as i32));
                }
                z += room + 1;
            }
            floor.columns.push(floor.at.len() as u32);
        }
        let mut walks = Walks { floor: floor.at.len(), ..Walks::default() };
        walks.crawl = floor.at.iter().filter(|f| f.3 == 1).count();
        walks.joined = floor.largest(|_| true);
        walks.joined_upright = floor.largest(|k| floor.at[k as usize].3 > 1);

        let sees_ore = |&k: &u32| {
            let (x, y, z, room) = floor.at[k as usize];
            [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|&(dx, dy)| {
                // (Level with the eyes and around, to the first wall each way.)
                (0..room.min(SIGHT.0)).any(|up| {
                    for far in 1..=SIGHT.1 {
                        let (x, y) = (x + far * dx, y + far * dy);
                        if !(0..size).contains(&x) || !(0..size).contains(&y) {
                            return false;
                        }
                        if state[((y * size + x) * height + z + up) as usize] == 0 {
                            return is_ore(x, y, z + up);
                        }
                    }
                    false
                })
            })
        };
        let all = || 0..floor.at.len() as u32;
        let to_ore = floor.distances(all().filter(sees_ore), |_| true);
        let (mut taken, mut seen) = (vec![false; floor.at.len()], vec![NONE; floor.at.len()]);
        for k in all() {
            if taken[k as usize] {
                continue;
            }
            let near = floor.near(k, AROUND, &mut seen);
            near.iter().filter(|n| n.1 < SPACING).for_each(|n| taken[n.0 as usize] = true);
            // (Holes too small to walk in aside.)
            if near.len() < 2 * AROUND as usize {
                continue;
            }
            // The ways on: joined pieces of what lies this far.
            let mut edge: Vec<u32> = near.iter().filter(|n| n.1 + 2 >= AROUND).map(|n| n.0).collect();
            let mut ways = 0;
            while let Some(first) = edge.pop() {
                let (mut piece, mut next) = (vec![first], 0);
                while next < piece.len() {
                    for n in floor.beside(piece[next]) {
                        if let Some(at) = edge.iter().position(|&e| e == n) {
                            piece.push(edge.swap_remove(at));
                        }
                    }
                    next += 1;
                }
                ways += (piece.len() >= LEAST_WAY) as usize;
            }
            // (In a chamber, pillars and boulders would count as forks.)
            let kind = if near.len() > NARROW && ways > 2 { 4 } else { ways.min(3) };
            walks.ways[kind] += 1;
            walks.to_ore.push(to_ore[k as usize]);
        }
        walks
    }

    pub fn add(&mut self, other: Walks) {
        self.floor += other.floor;
        self.crawl += other.crawl;
        self.joined += other.joined;
        self.joined_upright += other.joined_upright;
        self.ways.iter_mut().zip(other.ways).for_each(|(a, b)| *a += b);
        self.to_ore.extend(other.to_ore);
    }

    pub fn print(mut self) {
        let share = |n: usize, of: usize| 100.0 * n as f64 / of.max(1) as f64;
        println!(
            "{} blocks of floor: {:.1} % only to crawl; {:.0} % in each area's largest piece ({:.0} % upright)",
            self.floor,
            share(self.crawl, self.floor),
            share(self.joined, self.floor),
            share(self.joined_upright, self.floor)
        );
        let places: usize = self.ways.iter().sum();
        println!(
            "{places} places {SPACING} blocks apart: {:.0} % shut in, {:.0} % dead ends, {:.0} % passages, {:.0} % forks, {:.0} % chambers",
            share(self.ways[0], places),
            share(self.ways[1], places),
            share(self.ways[2], places),
            share(self.ways[3], places),
            share(self.ways[4], places)
        );
        self.to_ore.sort_unstable();
        let at = |part: usize| self.to_ore.get(self.to_ore.len() * part / 100).copied().unwrap_or(NONE);
        let blocks = |d: u32| if d == NONE { "out of reach".to_owned() } else { format!("{d} blocks") };
        println!("to the nearest sight of ore: {} (half), {} (three quarters)", blocks(at(50)), blocks(at(75)));
    }
}
