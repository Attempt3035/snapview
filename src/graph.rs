use crate::{config::Config, library::Track, music::Weights};
use eframe::egui::{Vec2, vec2};
use std::collections::BTreeMap;

#[derive(Default, Clone)]
pub struct Node {
    pub pos: Vec2,
    pub target: Vec2,
    pub sim: f32,
    pub missing: bool,
    pub factor: f32,
    velocity: Vec2,
    score: f32,
    direction: i8,
}
pub struct Column {
    pub bpm: i32,
    pub left: f32,
    pub right: f32,
    pub gap: i32,
}
#[derive(Default)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub columns: Vec<Column>,
    pub camera: f32,
    pub focus: f32,
    pub height: f32,
}
fn factor(bpm: f32, active: f32, fold: bool) -> f32 {
    if !fold {
        return 1.;
    }
    [1., 0.5, 2.]
        .into_iter()
        .min_by(|a, b| {
            (bpm * a - active)
                .abs()
                .total_cmp(&(bpm * b - active).abs())
        })
        .unwrap()
}
impl Graph {
    pub fn rebuild(
        &mut self,
        tracks: &[Track],
        active: usize,
        cfg: &Config,
        w: &Weights,
        height: f32,
    ) {
        let a = &tracks[active];
        let (width, h, _, _) = cfg.size.dims();
        let fresh = self.nodes.len() != tracks.len() || self.height != height;
        self.height = height;
        self.columns.clear();
        self.nodes.resize(tracks.len(), Node::default());
        let mut groups = BTreeMap::<i32, Vec<usize>>::new();
        for (i, t) in tracks.iter().enumerate() {
            let n = &mut self.nodes[i];
            n.velocity = Vec2::ZERO;
            n.factor = factor(t.bpm, a.bpm, cfg.fold);
            groups
                .entry((t.bpm * n.factor).round() as i32)
                .or_default()
                .push(i);
            n.sim = w.similarity(&t.genres, &a.genres);
            n.missing = !w.usable(&t.genres);
            n.direction = t.key.direction(a.key);
            n.score =
                (t.key.distance(a.key) as f32 / 7. + w.influence * (1. - 2. * n.sim)).clamp(0., 1.);
        }
        let mut left = 0.;
        let mut prev = None;
        let active_bin = a.bpm.round() as i32;
        for (bpm, mut ids) in groups {
            let gap = prev.map_or(0, |p: i32| bpm - p - 1);
            if gap > 0 {
                left += 48.;
            }
            prev = Some(bpm);
            let center = bpm == active_bin;
            let mut rows = ((height / h) as usize).max(1);
            let capacity = rows;
            if center && rows.is_multiple_of(2) {
                rows -= 1;
            }
            let mut lanes = (ids.len() + capacity - rows).div_ceil(capacity);
            if center && lanes.is_multiple_of(2) {
                lanes += 1;
            }
            let right = left + lanes as f32 * width + 16.;
            let mid = (left + right) / 2.;
            self.columns.push(Column {
                bpm,
                left,
                right,
                gap,
            });
            // Reserve non-overlapping cells. The best matches get first choice of
            // the cells closest to the active track on their side of the wheel.
            ids.sort_by(|&i, &j| {
                (i != active)
                    .cmp(&(j != active))
                    .then(self.nodes[i].score.total_cmp(&self.nodes[j].score))
            });
            let mut slots = Vec::new();
            for x in 0..lanes {
                let count = if center && x == lanes / 2 {
                    rows
                } else {
                    capacity
                };
                let step = height / count as f32;
                for y in 0..count {
                    slots.push((
                        x,
                        vec2(
                            (x as f32 - (lanes - 1) as f32 / 2.) * width,
                            (y as f32 - (count - 1) as f32 / 2.) * step,
                        ),
                    ));
                }
            }
            let mut packed = vec![Vec::new(); lanes];
            for i in ids {
                let n = &mut self.nodes[i];
                let side = match n.direction {
                    1..=5 => -1.,
                    -5..=-1 => 1.,
                    _ => 0.,
                };
                let radius = (height - h) * 0.5;
                let ideal_y = side * n.score * radius;
                let ideal_x = (active_bin - bpm).signum() as f32
                    * (0.5 - n.score)
                    * (lanes - 1) as f32
                    * width;
                let cost = |p: Vec2| {
                    if i == active {
                        return p.length_sq();
                    }
                    let dy = if side == 0. {
                        p.y.abs() - n.score * radius
                    } else {
                        p.y - ideal_y
                    };
                    (p.x - ideal_x).powi(2)
                        + dy * dy
                        + if p.y * side < 0. { h * h * 2. } else { 0. }
                };
                let k = slots
                    .iter()
                    .enumerate()
                    .min_by(|(_, p), (_, q)| cost(p.1).total_cmp(&cost(q.1)))
                    .unwrap()
                    .0;
                let (lane, cell) = slots.swap_remove(k);
                // Attraction operates in both axes; the packing fixes ordering only.
                let phase = (i as f32 + 1.) * 17.17;
                let y = if side == 0. {
                    cell.y.signum() * radius * n.score
                } else {
                    ideal_y
                };
                let x = cell.x + ((ideal_x - cell.x) * 0.15 + phase.sin() * 7.).clamp(-7., 7.);
                n.target = vec2(mid, 0.)
                    + if i == active {
                        Vec2::ZERO
                    } else {
                        vec2(
                            x,
                            (0.75 * y + 0.25 * cell.y + phase.cos() * 9.).clamp(-radius, radius),
                        )
                    };
                packed[lane].push((cell.y, i));
            }
            // Project the vertical targets onto the set of collision-free positions.
            // Treat each side of the pinned track as its own bounded interval.
            for lane in &mut packed {
                lane.sort_by(|a, b| a.0.total_cmp(&b.0));
                let edge = (height - h) * 0.5;
                let separation = h - 4.;
                if let Some(pin) = lane.iter().position(|&(_, i)| i == active) {
                    self.relax(&lane[..pin], -edge, -separation, separation);
                    self.relax(&lane[pin + 1..], separation, edge, separation);
                } else {
                    self.relax(lane, -edge, edge, separation);
                }
                for &(_, i) in lane.iter() {
                    if fresh || i == active {
                        self.nodes[i].pos = self.nodes[i].target;
                    } else {
                        // A different active tempo can move the column itself.
                        let inset = width / 2.;
                        self.nodes[i].pos.x =
                            self.nodes[i].pos.x.clamp(left + inset, right - inset);
                    }
                }
            }
            left = right;
        }
        self.focus = self.nodes[active].target.x;
        if fresh {
            self.camera = self.focus;
        }
    }
    fn relax(&mut self, lane: &[(f32, usize)], min: f32, max: f32, gap: f32) {
        // Isotonic regression of y - index * gap minimizes spring energy.
        let mut blocks: Vec<(f32, usize)> = Vec::new();
        for (j, &(_, i)) in lane.iter().enumerate() {
            let mut sum = self.nodes[i].target.y - j as f32 * gap;
            let mut count = 1;
            while let Some(&(s, n)) = blocks.last() {
                if s / n as f32 <= sum / count as f32 {
                    break;
                }
                blocks.pop();
                sum += s;
                count += n;
            }
            blocks.push((sum, count));
        }
        let upper = max - lane.len().saturating_sub(1) as f32 * gap;
        let mut j = 0;
        for (sum, count) in blocks {
            let base = (sum / count as f32).clamp(min, upper.max(min));
            for _ in 0..count {
                self.nodes[lane[j].1].target.y = base + j as f32 * gap;
                j += 1;
            }
        }
    }
    pub fn advance(&mut self, dt: f32) -> bool {
        let mut moving = false;
        let dt = dt.clamp(0.001, 0.05);
        let delta = self.focus - self.camera;
        if delta.abs() > 0.1 {
            self.camera += delta * (1. - (-13. * dt).exp());
            moving = true
        } else {
            self.camera = self.focus
        }
        // Exact critically damped spring step; stable even on slow frames.
        for n in &mut self.nodes {
            let d = n.pos - n.target;
            if d.length_sq() < 0.01 {
                n.pos = n.target;
                n.velocity = Vec2::ZERO;
                continue;
            }
            let impulse = n.velocity + d * 18.;
            let decay = (-18. * dt).exp();
            n.pos = n.target + (d + impulse * dt) * decay;
            n.velocity = (n.velocity - impulse * (18. * dt)) * decay;
            moving = true;
        }
        moving
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tempo() {
        assert_eq!(factor(170., 85., true), 0.5);
        assert_eq!(factor(85., 170., true), 2.);
        assert_eq!(factor(85., 170., false), 1.);
    }
    #[test]
    fn dense() {
        let tracks = (0..100)
            .map(|i| Track {
                path: Default::default(),
                title: String::new(),
                artist: String::new(),
                genres: Default::default(),
                bpm: if i < 82 { 128. } else { 134. },
                key: crate::music::Key(i % 12, false),
            })
            .collect::<Vec<_>>();
        let mut g = Graph::default();
        g.rebuild(&tracks, 3, &Config::default(), &Weights::default(), 720.);
        assert_eq!(g.columns[1].gap, 5);
        assert_eq!(g.nodes[3].pos, vec2(g.camera, 0.));
        for (i, n) in g.nodes.iter().enumerate() {
            assert!(n.pos.y.abs() < 310.);
            for other in &g.nodes[..i] {
                let d = n.pos - other.pos;
                assert!(d.x.abs() >= 102. || d.y.abs() >= 111.);
            }
        }
    }
    #[test]
    fn reactivation() {
        let tracks = (0..120)
            .map(|i| Track {
                path: Default::default(),
                title: String::new(),
                artist: String::new(),
                genres: Default::default(),
                bpm: [85., 170., 168., 167.5, 84.][i % 5],
                key: crate::music::Key((i % 12) as u8, false),
            })
            .collect::<Vec<_>>();
        for size in [
            crate::config::Size::Compact,
            crate::config::Size::Medium,
            crate::config::Size::Large,
        ] {
            let cfg = Config {
                size,
                fold: true,
                ..Default::default()
            };
            let mut g = Graph::default();
            let (w, h, _, _) = size.dims();
            for height in [350., 692., 940.] {
                for active in [1, 0, 3] {
                    g.rebuild(&tracks, active, &cfg, &Weights::default(), height);
                    for _ in 0..150 {
                        g.advance(1. / 60.);
                    }
                    assert_eq!(g.nodes[active].pos, vec2(g.camera, 0.));
                    for (i, n) in g.nodes.iter().enumerate() {
                        assert!(n.pos.y.abs() <= (height - h) / 2. + 0.01);
                        let col = g
                            .columns
                            .iter()
                            .find(|c| c.left <= n.pos.x && n.pos.x < c.right)
                            .unwrap();
                        assert_eq!(col.bpm, (tracks[i].bpm * n.factor).round() as i32);
                        for other in &g.nodes[..i] {
                            let d = n.pos - other.pos;
                            assert!(d.x.abs() >= w - 14.1 || d.y.abs() >= h - 4.1);
                        }
                    }
                }
            }
        }
    }
}
