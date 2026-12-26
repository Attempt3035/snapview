use crate::{
    config::Config,
    library::Track,
    music::{Key, Weights},
};
use eframe::egui::{Vec2, lerp, vec2};
use std::collections::BTreeMap;

/// Signed compatibility distance. A change of mode costs one additional step.
pub fn steps(key: Key, active: Key) -> i8 {
    let sign = match key.direction(active) {
        0 if key.1 => 1,
        0 => -1,
        d => d.signum(),
    };
    sign * key.distance(active)
}

// Use the uncompressed wheel: a sign change through zero is not a wrap.
fn wrap(key: Key, old: Key, new: Key) -> f32 {
    if key.0 == old.0 || key.0 == new.0 {
        return 0.;
    }
    let unrolled = key.direction(old) - new.direction(old);
    ((key.direction(new) - unrolled) / 12) as f32
}

#[derive(Default, Clone)]
pub struct Node {
    pub pos: Vec2,
    pub target: Vec2,
    pub sim: f32,
    pub missing: bool,
    pub factor: f32,
    pub band: usize,
    pub radius: f32,
    pub opacity: f32,
    pub label_offset: f32,
    start_offset: f32,
    start: Vec2,
    start_radius: f32,
    start_opacity: f32,
    wrap: f32,
}

pub struct Band {
    pub step: i8,
    pub y: f32,
    pub height: f32,
    pub width: f32,
    pub radius: f32,
    pub font: f32,
    pub lines: usize,
}
impl Band {
    fn label_offset(&self) -> f32 {
        self.lines as f32 * (self.font + 1.) / 2.
    }
}

fn bands(cfg: &Config, height: f32) -> Vec<Band> {
    let outer = cfg.separate_steps.min(3) as i8 + 1;
    let (width, _, radius, font) = cfg.size.dims();
    let scale = |step: i8| 1. - 0.55 * step.abs() as f32 / outer as f32;
    let unit = height / (-outer..=outer).map(scale).sum::<f32>();
    let mut edge = -height / 2.;
    (-outer..=outer)
        .rev()
        .map(|step| {
            let s = scale(step);
            let h = unit * s;
            let y = edge + h / 2.;
            edge += h;
            let radius = radius.min(unit * 0.27) * s;
            let font = (font * s.sqrt()).max(10.);
            let spare = h - 2. * radius;
            let lines = if spare >= 2. * font + 20. {
                2
            } else if spare >= font + 16. {
                1
            } else {
                0
            };
            let width = if lines == 0 {
                2. * radius + 19.
            } else {
                (width * s.sqrt()).max(68.)
            };
            Band {
                step,
                height: h,
                y: if step == 0 { 0. } else { y },
                width,
                radius,
                font,
                lines,
            }
        })
        .collect()
}

pub struct Column {
    pub bpm: i32,
    pub left: f32,
    pub right: f32,
    pub gap: i32,
    start: Vec2,
    end: Vec2,
}
#[derive(Default)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub columns: Vec<Column>,
    pub bands: Vec<Band>,
    pub camera: f32,
    pub focus: f32,
    pub height: f32,
    key: Option<Key>,
    progress: f32,
    camera_motion: Option<(f32, f32)>,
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
        let fresh = self.nodes.len() != tracks.len() || self.height != height;
        self.height = height;
        self.bands = bands(cfg, height);
        let outer = (self.bands.len() / 2) as i8;
        let old_key = self.key.replace(a.key).unwrap_or(a.key);
        let old = std::mem::take(&mut self.columns);
        self.nodes.resize(tracks.len(), Node::default());
        let mut groups = BTreeMap::new();
        for (i, t) in tracks.iter().enumerate() {
            let n = &mut self.nodes[i];
            n.factor = factor(t.bpm, a.bpm, cfg.fold);
            n.sim = w.similarity(&t.genres, &a.genres);
            n.missing = !w.usable(&t.genres);
            n.start = n.pos;
            n.start_radius = n.radius;
            n.start_offset = n.label_offset;
            n.start_opacity = n.opacity;
            n.wrap = wrap(t.key, old_key, a.key);
            n.band = (outer - steps(t.key, a.key).clamp(-outer, outer)) as usize;
            let bpm = (t.bpm * n.factor).round() as i32;
            groups
                .entry(bpm)
                .or_insert_with(|| vec![Vec::new(); self.bands.len()])[n.band]
                .push(i);
        }
        let mut left = 0.;
        let mut prev = None;
        let active_bin = a.bpm.round() as i32;
        for (bpm, rows) in groups {
            let gap = prev.map_or(0, |p: i32| bpm - p - 1);
            if gap > 0 {
                left += 48.;
            }
            prev = Some(bpm);
            // Allow an odd number of positions in the pinned row so its middle
            // slot always coincides with the geometric center of the column.
            let slots = |row: &[usize]| {
                row.len() + usize::from(row.contains(&active) && row.len().is_multiple_of(2))
            };
            let width = rows
                .iter()
                .zip(&self.bands)
                .map(|(row, b)| slots(row) as f32 * b.width)
                .fold(76., f32::max);
            let right = left + width + 16.;
            let mid = (left + right) / 2.;
            let end = vec2(left, right);
            let start = old
                .binary_search_by_key(&bpm, |c| c.bpm)
                .ok()
                .filter(|_| !fresh)
                .map_or(end, |j| vec2(old[j].left, old[j].right));
            self.columns.push(Column {
                bpm,
                left: start.x,
                right: start.y,
                gap,
                start,
                end,
            });
            for (mut row, b) in rows.into_iter().zip(&self.bands) {
                if row.is_empty() {
                    continue;
                }
                let pinned = row.contains(&active);
                let count = slots(&row);
                let side = (active_bin - bpm).signum() as f32;
                // Preserve left-to-right order when groups merge and split.
                // On first load, give compatible genres the nearer positions.
                if !fresh {
                    row.sort_by(|&i, &j| self.nodes[i].target.x.total_cmp(&self.nodes[j].target.x));
                } else if w.influence > 0. {
                    row.sort_by(|&i, &j| {
                        (side * self.nodes[i].sim).total_cmp(&(side * self.nodes[j].sim))
                    });
                }
                if pinned {
                    let idx = row.iter().position(|&i| i == active).unwrap();
                    row.remove(idx);
                    row.insert(count / 2, active);
                }
                let slack = (width - count as f32 * b.width).max(0.);
                let mut last = 0_f32;
                for (j, i) in row.into_iter().enumerate() {
                    let n = &mut self.nodes[i];
                    let rank = (j + 1) as f32 / (count + 1) as f32;
                    let near = if side == 0. { 0.5 } else { (1. + side) / 2. };
                    let pull = (2. * n.sim - 1.) * w.influence;
                    // Use only free space for genre attraction. Monotone offsets
                    // enforce separation without reordering neighbors.
                    let ideal = if pull >= 0. {
                        near
                    } else if side == 0. {
                        rank.round()
                    } else {
                        1. - near
                    };
                    let mut offset = lerp(rank..=ideal, pull.abs()).max(last);
                    if pinned && j < count / 2 {
                        offset = offset.min(0.5);
                    }
                    if i == active {
                        offset = 0.5;
                    }
                    last = offset;
                    let x = mid
                        + (j as f32 - (count - 1) as f32 / 2.) * b.width
                        + (offset - 0.5) * slack;
                    n.target = vec2(x, b.y);
                    if fresh {
                        n.pos = n.target;
                        n.radius = b.radius;
                        n.label_offset = b.label_offset();
                        n.opacity = 1.;
                    }
                }
            }
            left = right;
        }
        self.focus = self.nodes[active].target.x;
        self.progress = if fresh { 1. } else { 0. };
        self.camera_motion = (!fresh).then_some((self.camera, self.focus));
        if fresh {
            self.camera = self.focus;
        }
    }

    pub fn advance(&mut self, dt: f32) -> bool {
        let dt = dt.clamp(0.001, 0.05);
        if self.camera_motion.is_some_and(|(_, end)| end != self.focus) {
            self.camera_motion = None;
        }
        if self.camera_motion.is_none() {
            let delta = self.focus - self.camera;
            if delta.abs() > 0.1 {
                self.camera += delta * (1. - (-13. * dt).exp());
            } else {
                self.camera = self.focus;
            }
        }
        if self.progress >= 1. {
            return self.camera != self.focus;
        }
        self.progress = (self.progress + dt / 0.46).min(1.);
        let t = self.progress;
        let u = t * t * (3. - 2. * t);
        if let Some((start, end)) = self.camera_motion {
            self.camera = lerp(start..=end, u);
            if t >= 1. {
                self.camera_motion = None;
            }
        }
        for c in &mut self.columns {
            let bounds = c.start + (c.end - c.start) * u;
            c.left = bounds.x;
            c.right = bounds.y;
        }
        for n in &mut self.nodes {
            let radius = self.bands[n.band].radius;
            n.pos = n.start + (n.target - n.start) * u;
            n.radius = lerp(n.start_radius..=radius, u);
            n.label_offset = lerp(n.start_offset..=self.bands[n.band].label_offset(), u);
            n.opacity = lerp(n.start_opacity..=1., u);
            if n.wrap != 0. {
                let edge = n.wrap * (self.height / 2. + n.radius);
                if u < 0.5 {
                    n.pos.y = lerp(n.start.y..=edge, 2. * u);
                    n.opacity = n.start_opacity * (1. - 2. * u);
                } else {
                    n.pos.y = lerp(-edge..=n.target.y, 2. * u - 1.);
                    n.opacity = 2. * u - 1.;
                }
            }
            if t >= 1. {
                n.pos = n.target;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Size;
    fn track(key: Key, bpm: f32) -> Track {
        Track {
            path: Default::default(),
            title: String::new(),
            artist: String::new(),
            genres: Default::default(),
            bpm,
            key,
        }
    }

    #[test]
    fn tempo() {
        assert_eq!(factor(170., 85., true), 0.5);
        assert_eq!(factor(85., 170., true), 2.);
        assert_eq!(factor(85., 170., false), 1.);
    }

    #[test]
    fn signed_steps() {
        let a = Key(11, false);
        assert_eq!(steps(a, a), 0);
        assert_eq!(steps(Key(0, false), a), 1);
        assert_eq!(steps(Key(11, true), a), 1);
        assert_eq!(steps(a, Key(11, true)), -1);
        assert_eq!(steps(Key(10, true), a), -2);
        assert_eq!(steps(Key(1, true), a), 3);
    }

    #[test]
    fn dense() {
        let tracks = (0..100)
            .map(|i| track(Key(i % 12, false), if i < 82 { 128. } else { 134. }))
            .collect::<Vec<_>>();
        let mut g = Graph::default();
        g.rebuild(&tracks, 3, &Config::default(), &Weights::default(), 720.);
        assert_eq!(g.columns[1].gap, 5);
        assert_eq!(g.nodes[3].pos, vec2(g.camera, 0.));
        assert_eq!(g.bands.len(), 9);
        assert_eq!(g.nodes[7].band, g.nodes[8].band);
        assert_eq!(g.nodes[9].band, g.nodes[10].band);
        for pair in g.bands[..=4].windows(2) {
            assert!(pair[0].radius < pair[1].radius);
        }
    }

    #[test]
    fn reactivation() {
        let tracks = (0..120)
            .map(|i| {
                track(
                    Key((i % 12) as u8, i % 7 == 0),
                    [85., 170., 168., 167.5, 84.][i % 5],
                )
            })
            .collect::<Vec<_>>();
        for size in [Size::Compact, Size::Medium, Size::Large] {
            for separate_steps in 0..=3 {
                let cfg = Config {
                    size,
                    separate_steps,
                    fold: true,
                    ..Default::default()
                };
                let mut g = Graph::default();
                for height in [350., 692., 940.] {
                    for active in [1, 0, 3] {
                        g.rebuild(&tracks, active, &cfg, &Weights::default(), height);
                        for _ in 0..35 {
                            g.advance(1. / 60.);
                        }
                        assert_eq!(g.bands.len(), 3 + 2 * separate_steps as usize);
                        assert_eq!(g.nodes[active].pos, vec2(g.camera, 0.));
                        for (i, n) in g.nodes.iter().enumerate() {
                            let band = &g.bands[n.band];
                            assert_eq!(n.pos.y, band.y);
                            assert!(n.pos.y.abs() + n.radius <= height / 2.);
                            let col = g
                                .columns
                                .iter()
                                .find(|c| c.left <= n.pos.x && n.pos.x < c.right)
                                .unwrap();
                            assert_eq!(col.bpm, (tracks[i].bpm * n.factor).round() as i32);
                            for other in &g.nodes[..i] {
                                if other.band == n.band {
                                    assert!((other.pos.x - n.pos.x).abs() >= band.width - 0.01);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn wraps_at_the_seam_only() {
        let tracks = (0..12)
            .map(|i| track(Key(i, false), 120.))
            .collect::<Vec<_>>();
        let mut g = Graph::default();
        let activate =
            |g: &mut Graph, i| g.rebuild(&tracks, i, &Config::default(), &Weights::default(), 720.);
        activate(&mut g, 0);
        for (next, sign) in [(2, 1.), (0, -1.)] {
            activate(&mut g, next);
            assert_eq!(g.nodes[1].wrap, 0.);
            assert_eq!(g.nodes[6].wrap, sign);
            for frame in 1..=20 {
                g.advance(0.023);
                let n = &g.nodes[6];
                assert!(n.pos.y.abs() > 300.);
                if frame == 10 {
                    assert!(n.opacity < 0.001);
                    assert!(g.nodes[1].pos.y.abs() < 0.01);
                    assert_eq!(g.nodes[1].opacity, 1.);
                }
            }
            assert!(g.nodes[6].opacity > 0.99);
            assert!(g.nodes[6].pos.y * sign < 0.);
        }
    }
}
