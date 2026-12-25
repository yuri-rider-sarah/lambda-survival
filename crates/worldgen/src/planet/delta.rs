//! Deltas: what rivers have built at their mouths since the sea reached today's level, and
//! the channels their rivers split into across them.
//!
//! A river's sediment settles where it meets the sea: a delta plain that slopes gently from
//! the river's mouth down to the sea, and a steeper delta front below it, down to the sea
//! floor. Its size is what the river brought (the erosion upstream, over the time since the
//! sea's rise), and it grows into lobes rather than a circle. Drowned valleys fill first.

use super::drainage::NO_FLOW;
use super::flow::Flow;
use super::grid::Grid;
use crate::GenParams;
use crate::math::smoothstep;
use crate::noise::Fbm2;
use crate::rng::Stream;
use std::collections::VecDeque;

/// Rivers carry the sediment of catchments this many times larger than their own. Less than
/// the water they carry is scaled by (`RIVER_SCALE`): a delta covers a small share of its
/// catchment (the Mississippi's, 1 %), and the land it would come from isn't larger.
const SEDIMENT_SCALE: f64 = 100.0;
/// Years since the sea reached today's level (the end of the last ice age).
const HOLOCENE: f64 = 7000.0;
/// Share of a river's sediment that stays in its delta (the rest is carried out to sea).
const TRAPPED: f64 = 0.5;
/// Highest the delta plain stands at the river's mouth, above the sea, in metres (no higher
/// than the river's mouth itself: the river runs down it).
const PLAIN_HEIGHT: f64 = 1.5;
/// Slope of the delta front, from the shore down to the sea floor (rise over run).
const FRONT_SLOPE: f64 = 0.03;
/// Furthest a delta's shore reaches from its river's mouth (as its shape counts distance), in
/// blocks.
const REACH: f64 = 600.0;
/// Its front reaches this much further (as a share of [`REACH`]).
const FRONT_REACH: f64 = 0.5;
/// The thinnest a delta lies over the sea floor, in metres (bounds how far a delta can reach).
const MIN_FILL: f64 = 1.0;
/// Deltas smaller than this (m³) aren't built.
const MIN_VOLUME: f64 = 1.0e4;
/// How much a delta's edge wanders in and out, as a share of its radius.
const LOBES: f64 = 0.5;
/// Wavelength of a delta's lobes, in blocks.
const LOBE_WAVELENGTH: f64 = 200.0;
/// Deltas reach further ahead (along the river) than to the side, by this share.
const AHEAD: f64 = 0.3;
/// Rivers with at least this discharge (m³/s) split into distributaries on their deltas.
const DISTRIBUTARY_DISCHARGE: f64 = 1.5;
/// Most distributaries a river splits into on its delta, besides its main channel.
const DISTRIBUTARIES: usize = 2;
/// Distributaries leave the apex at least this far apart (as the cosine of the angle between
/// their directions: at least 60°).
const DISTRIBUTARY_SPREAD: f32 = 0.5;
/// Steps of the search for a delta's size.
const SEARCH_STEPS: usize = 24;

/// Builds the deltas on the ground `h` (m) of the cells, recording what was laid down in
/// `sediment` (m). `flow` is the drainage tree of the ground; `erosion` the rate at which each
/// cell's ground erodes (m/yr), whose sediment goes down the tree.
pub(super) fn build(params: GenParams, grid: &Grid, flow: &Flow, erosion: &[f32], h: &mut [f64], sediment: &mut [f64]) {
    // Sediment load leaving each cell, in m³/yr: rivers carry the sediment of larger
    // catchments.
    let mut load: Vec<f64> = erosion.iter().map(|&e| e as f64 * grid.area() * SEDIMENT_SCALE).collect();
    let mut mouths = Vec::new();
    for &i in flow.order.iter().rev() {
        let i = i as usize;
        let r = flow.receiver[i] as usize;
        if r == i {
            continue;
        }
        if flow.ocean[r] {
            mouths.push((i, r));
        } else {
            load[r] += load[i];
        }
    }
    mouths.sort_by(|a, b| load[b.0].total_cmp(&load[a.0]).then(a.0.cmp(&b.0)));
    let lobes = Fbm2::new(Stream::new(params.seed, "planet/deltas"), params.shape, LOBE_WAVELENGTH, 3, 0.5);
    let mut seen = vec![u32::MAX; grid.len()];
    let mut built = 0;
    let mut above = 0;
    for (k, &(land, sea)) in mouths.iter().enumerate() {
        let volume = load[land] * HOLOCENE * TRAPPED;
        if volume < MIN_VOLUME {
            break;
        }
        // No further than a plain as thin as at its edge could reach (a half disc).
        let reach = libm::sqrt(2.0 * volume / (std::f64::consts::PI * MIN_FILL)).min(REACH);
        let fan = Fan::new(grid, land, sea, h[land] - flow.sea_level, reach);
        let cells = fan.cells(grid, flow, h, &lobes, k as u32, &mut seen);
        // The radius of the shore that holds the volume.
        let (mut lo, mut hi) = (-fan.reach, fan.reach);
        for _ in 0..SEARCH_STEPS {
            let mid = 0.5 * (lo + hi);
            if fan.volume(grid, &cells, h, mid) < volume { lo = mid } else { hi = mid }
        }
        for &(i, r) in &cells {
            let fill = fan.fill(r, lo, h[i]);
            h[i] += fill;
            sediment[i] += fill;
        }
        built += 1;
        above += (lo > 0.0) as usize;
    }
    if let Some(&(i, _)) = mouths.first() {
        let (x, y) = grid.center(i);
        log::debug!(
            "deltas: {built} built, {} above the sea; the largest ({:.1e} m³) at {x:.0}, {y:.0}",
            above,
            load[i] * HOLOCENE * TRAPPED
        );
    }
}

/// A delta's shape around its river's mouth.
struct Fan {
    /// The mouth, in blocks, and the river's direction there (a unit vector).
    apex: (f64, f64),
    ahead: (f64, f64),
    /// Height of the plain at the mouth, above the sea, in metres.
    top: f64,
    /// Furthest its shore can reach, as its shape counts distance (blocks).
    reach: f64,
}

impl Fan {
    fn new(grid: &Grid, land: usize, sea: usize, mouth_height: f64, reach: f64) -> Self {
        let (dx, dy) = grid.delta(land, sea);
        let len = libm::sqrt((dx * dx + dy * dy) as f64);
        let (x, y) = grid.center(land);
        let half = 0.5 * grid.cell;
        Fan {
            apex: (x + dx as f64 * half, y + dy as f64 * half),
            ahead: (dx as f64 / len, dy as f64 / len),
            top: mouth_height.clamp(0.0, PLAIN_HEIGHT),
            reach,
        }
    }

    /// The sea cells the delta can fill (those reached through the sea from its mouth within
    /// its reach), each with its distance from the mouth as the delta's shape counts it.
    fn cells(
        &self,
        grid: &Grid,
        flow: &Flow,
        h: &[f64],
        lobes: &Fbm2,
        mark: u32,
        seen: &mut [u32],
    ) -> Vec<(usize, f64)> {
        let start = grid.at(self.apex);
        let mut out = Vec::new();
        let mut queue = VecDeque::new();
        for (_, n) in grid.neighbours(start).chain([(0, start)]) {
            if flow.ocean[n] && seen[n] != mark {
                seen[n] = mark;
                queue.push_back(n);
            }
        }
        while let Some(i) = queue.pop_front() {
            let (x, y) = grid.center(i);
            let dx = grid.shape.delta_x_f64(self.apex.0, x);
            let dy = y - self.apex.1;
            let d = libm::sqrt(dx * dx + dy * dy);
            // Further ahead counts as nearer, and the edge wanders into lobes.
            let along = if d > 0.0 { (dx * self.ahead.0 + dy * self.ahead.1) / d } else { 0.0 };
            let r = d * (1.0 - AHEAD * along) * (1.0 + LOBES * lobes.get(x, y));
            if r > self.reach * (1.0 + FRONT_REACH) {
                continue;
            }
            out.push((i, r));
            for (_, n) in grid.neighbours(i) {
                if flow.ocean[n] && h[n] < flow.sea_level && seen[n] != mark {
                    seen[n] = mark;
                    queue.push_back(n);
                }
            }
        }
        out
    }

    /// The delta's surface at a distance `r` from the mouth, for a shore at `shore` blocks
    /// (negative: a delta still below the sea).
    fn surface(&self, r: f64, shore: f64) -> f64 {
        if r < shore { self.top * (1.0 - r / shore) } else { -FRONT_SLOPE * (r - shore) }
    }

    /// How thick the delta with its shore at `shore` lies at a distance `r` over ground at
    /// `ground` (m): its front thins out to nothing at the edge of its reach.
    fn fill(&self, r: f64, shore: f64, ground: f64) -> f64 {
        let edge = self.reach * (1.0 + FRONT_REACH);
        let from = shore.clamp(0.0, edge);
        let t = (r - from) / (edge - from).max(1.0);
        (self.surface(r, shore) - ground).max(0.0) * (1.0 - smoothstep(t))
    }

    /// The volume (m³) a delta with its shore at `shore` fills.
    fn volume(&self, grid: &Grid, cells: &[(usize, f64)], h: &[f64], shore: f64) -> f64 {
        cells.iter().map(|&(i, r)| self.fill(r, shore, h[i])).sum::<f64>() * grid.area()
    }
}

/// Splits rivers on their deltas into distributaries: from a delta's apex (where the river
/// first reaches it), the river crosses the delta in a few channels, each down the
/// steepest way to the sea and each taking a share of its discharge. Returns, per cell, the
/// direction of the apex a distributary leaves into it from; `flow_dir` is changed to follow
/// the channels.
pub(super) fn distributaries(
    grid: &Grid,
    flow: &Flow,
    channels_of: Channels,
    delta: &[f64],
    discharge: &mut [f64],
    main_donor: &mut [u32],
) -> Vec<u8> {
    let Channels { ground, water, flow_dir } = channels_of;
    let mut source = vec![NO_FLOW; grid.len()];
    let mut taken = vec![false; grid.len()];
    let mut count = 0;
    let unit = |(x, y): (f32, f32)| {
        let len = libm::sqrtf(x * x + y * y);
        (x / len, y / len)
    };
    let code = |from: usize, to: usize| grid.neighbours(from).find(|&(_, n)| n == to).map_or(NO_FLOW, |(d, _)| d as u8);
    let is_lake: Vec<bool> = water.iter().zip(ground.iter()).map(|(&w, &g)| w > g).collect();
    let on_delta = |i: usize| delta[i] > 0.0 && !flow.ocean[i] && !is_lake[i];
    // Rivers from their sources down: the first cell of each beside its delta is the apex.
    let mut passed = vec![false; grid.len()];
    for &apex in flow.order.iter().rev() {
        let apex = apex as usize;
        let q = discharge[apex];
        if passed[apex]
            || taken[apex]
            || on_delta(apex)
            || q < DISTRIBUTARY_DISCHARGE
            || flow_dir[apex] == NO_FLOW
            || !grid.neighbours(apex).any(|(_, n)| on_delta(n))
        {
            continue;
        }
        // Further down this river, no other apex.
        let mut at = apex;
        while !flow.ocean[at] && !passed[at] && flow.receiver[at] as usize != at {
            passed[at] = true;
            at = flow.receiver[at] as usize;
        }
        // The river turns into the delta (the way it came, as far as it can), and splits
        // there.
        let ahead = match main_donor[apex] {
            u32::MAX => unit(grid.delta(apex, flow.receiver[apex] as usize)),
            donor => unit(grid.delta(donor as usize, apex)),
        };
        let most_ahead = |from: usize, ahead: (f32, f32)| {
            let mut cells: Vec<(f32, usize, (f32, f32))> = grid
                .neighbours(from)
                .filter(|&(_, n)| on_delta(n) && !taken[n] && n != apex)
                .map(|(_, n)| {
                    let d = unit(grid.delta(from, n));
                    (-(d.0 * ahead.0 + d.1 * ahead.1), n, d)
                })
                .collect();
            cells.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            cells
        };
        let Some(&(_, entry, ahead)) = most_ahead(apex, ahead).first() else { continue };
        let starts = most_ahead(entry, ahead);
        // Each channel's way to the sea, down the steepest way, apart from the others.
        let mut channels: Vec<(Vec<usize>, (f32, f32))> = Vec::new();
        for (_, start, dir) in starts {
            if channels.len() > DISTRIBUTARIES
                || channels.iter().any(|(_, t)| t.0 * dir.0 + t.1 * dir.1 > DISTRIBUTARY_SPREAD)
            {
                continue;
            }
            let mut way = vec![start];
            let mut at = start;
            while !flow.ocean[at] {
                let next = grid
                    .neighbours(at)
                    .map(|(_, n)| n)
                    .filter(|&n| {
                        ground[n] < ground[at]
                            && (flow.ocean[n] || !is_lake[n])
                            && !taken[n]
                            && n != entry
                            && !way.contains(&n)
                    })
                    .filter(|&n| channels.iter().all(|(c, _)| !c.contains(&n)))
                    .min_by(|&a, &b| ground[a].total_cmp(&ground[b]).then(a.cmp(&b)));
                match next {
                    Some(n) => {
                        way.push(n);
                        at = n;
                    }
                    None => break,
                }
            }
            if flow.ocean[at] {
                channels.push((way, dir));
            }
        }
        if channels.len() < 2 {
            continue;
        }
        // The river leaves its old way for the channels: follow `flow_dir` and clear stale
        // `main_donor` links pointing from the abandoned path.
        let mut at = apex;
        while flow_dir[at] != NO_FLOW && !flow.ocean[at] {
            let Some(next) = grid.neighbour(at, flow_dir[at] as usize) else { break };
            if !flow.ocean[next] {
                discharge[next] = (discharge[next] - q).max(0.0);
                if main_donor[next] == at as u32 {
                    main_donor[next] = u32::MAX;
                }
            }
            at = next;
        }
        flow_dir[apex] = code(apex, entry);
        main_donor[entry] = apex as u32;
        discharge[entry] += q;
        taken[entry] = true;
        let mut level = ground[apex].min(ground[entry]);
        (ground[entry], water[entry]) = (level, level);
        let share = q / channels.len() as f64;
        for (k, (way, _)) in channels.iter().enumerate() {
            // The channel is cut into the plain: its bed never rises on the way down.
            level = ground[entry];
            for &c in &way[..way.len() - 1] {
                level = level.min(ground[c]);
                ground[c] = level;
                water[c] = level;
            }
            for w in way.windows(2) {
                flow_dir[w[0]] = code(w[0], w[1]);
            }
            for &c in &way[..way.len() - 1] {
                discharge[c] += share;
                taken[c] = true;
            }
            let start = way[0];
            main_donor[start] = entry as u32;
            if k == 0 {
                flow_dir[entry] = code(entry, start);
            } else {
                source[start] = code(start, entry);
                count += 1;
            }
        }
        discharge[apex] = q;
        taken[apex] = true;
    }
    log::debug!("drainage: {count} distributaries");
    source
}

/// What the delta's channels change: the ground (m), the water's surface (m) and the flow
/// directions.
pub(super) struct Channels<'a> {
    pub ground: &'a mut [f32],
    pub water: &'a mut [f32],
    pub flow_dir: &'a mut [u8],
}
