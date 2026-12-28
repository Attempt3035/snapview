use crate::{
    config::Config,
    library::Track,
    music::{Key, Weights},
};
use eframe::egui::{Vec2, lerp, vec2};
use std::collections::{BTreeMap, HashSet};

/// Signed compatibility distance. A change of mode costs one additional step.
pub fn steps(key: Key, active: Key) -> i8 {
    let sign = match key.direction(active) {
        0 if key.1 => 1,
        0 => -1,
        d => d.signum(),
    };
    sign * key.distance(active)
}

pub fn band_index(key: Key, active: Key, bands: &[Band]) -> usize {
    let outer = (bands.len() / 2) as i8;
    (outer - steps(key, active).clamp(-outer, outer)) as usize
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
    pub track: usize,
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
    pub rows: usize,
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
    let rows = |step: i8| if step.abs() == outer { 2 } else { 1 };
    let unit = height
        / (-outer..=outer)
            .map(|step| scale(step) * rows(step) as f32)
            .sum::<f32>();
    let mut edge = -height / 2.;
    (-outer..=outer)
        .rev()
        .map(|step| {
            let s = scale(step);
            let h = unit * s * rows(step) as f32;
            let y = edge + h / 2.;
            edge += h;
            let radius = radius.min(unit * 0.25) * s;
            let font = (font * s.sqrt()).max(10.);
            let spare = unit * s - 2. * radius;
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
                rows: rows(step),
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
    pub active_node: usize,
    key: Option<Key>,
    progress: f32,
    camera_motion: Option<(f32, f32)>,
}
fn appearances(tracks: &[Track], fold: bool, hidden: &HashSet<usize>) -> Vec<(usize, f32)> {
    // Native nodes come first; tempo copies follow. Hidden tracks are absent.
    let mut result: Vec<_> = (0..tracks.len())
        .filter(|i| !hidden.contains(i))
        .map(|i| (i, 1.))
        .collect();
    if fold {
        // Column existence is a property of the whole library, so hidden
        // tracks still count towards the native BPM bins.
        let bins: std::collections::HashSet<_> =
            tracks.iter().map(|t| t.bpm.round() as i32).collect();
        for (i, t) in tracks.iter().enumerate() {
            if hidden.contains(&i) {
                continue;
            }
            let native = t.bpm.round() as i32;
            for factor in [0.5, 2.] {
                let group = (t.bpm * factor).round() as i32;
                if group != native && bins.contains(&group) {
                    result.push((i, factor));
                }
            }
        }
    }
    result
}

impl Graph {
    /// The first node showing this track, which is always its native tempo.
    pub fn node_for_track(&self, track: usize) -> Option<usize> {
        self.nodes.iter().position(|n| n.track == track)
    }
    pub fn rebuild(
        &mut self,
        tracks: &[Track],
        active_track: usize,
        hidden: &HashSet<usize>,
        cfg: &Config,
        w: &Weights,
        height: f32,
    ) {
        if tracks.is_empty() || active_track >= tracks.len() || hidden.contains(&active_track) {
            return;
        }
        let copies = appearances(tracks, cfg.fold, hidden);
        let count = copies.len();
        let active = copies
            .iter()
            .position(|&(t, _)| t == active_track)
            .expect("the active track always keeps its native node");
        let a = &tracks[active_track];
        self.active_node = active;
        let fresh = self.nodes.len() != count || self.height != height;
        self.height = height;
        self.bands = bands(cfg, height);
        let old_key = self.key.replace(a.key).unwrap_or(a.key);
        let old = std::mem::take(&mut self.columns);
        self.nodes.resize(count, Node::default());
        // Copies share the genre readings of their native node, which always
        // precedes them in the node list.
        let mut native_of = vec![usize::MAX; tracks.len()];
        for (i, &(track, _)) in copies.iter().enumerate() {
            if native_of[track] == usize::MAX {
                native_of[track] = i;
            }
        }
        let mut groups = BTreeMap::new();
        for (i, (track, factor)) in copies.into_iter().enumerate() {
            let t = &tracks[track];
            let native = native_of[track];
            let (sim, missing) = if i == native {
                (w.similarity(&t.genres, &a.genres), !w.usable(&t.genres))
            } else {
                (self.nodes[native].sim, self.nodes[native].missing)
            };
            let n = &mut self.nodes[i];
            n.track = track;
            n.factor = factor;
            n.sim = sim;
            n.missing = missing;
            n.start = n.pos;
            n.start_radius = n.radius;
            n.start_offset = n.label_offset;
            n.start_opacity = n.opacity;
            n.wrap = wrap(t.key, old_key, a.key);
            n.band = band_index(t.key, a.key, &self.bands);
            let bpm = (t.bpm * n.factor).round() as i32;
            groups
                .entry(bpm)
                .or_insert_with(|| vec![Vec::new(); self.bands.len()])[n.band]
                .push(i);
        }
        let mut left = 0.;
        let mut prev = None;
        let active_bin = (a.bpm * self.nodes[active].factor).round() as i32;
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
                .map(|(row, b)| slots(row).div_ceil(b.rows) as f32 * b.width)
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
                let count = slots(&row).div_ceil(b.rows);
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
                let mut last = [0_f32; 2];
                for (index, i) in row.into_iter().enumerate() {
                    let j = index / b.rows;
                    let lane = index % b.rows;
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
                    let mut offset = lerp(rank..=ideal, pull.abs()).max(last[lane]);
                    if pinned && j < count / 2 {
                        offset = offset.min(0.5);
                    }
                    if i == active {
                        offset = 0.5;
                    }
                    last[lane] = offset;
                    let x = mid
                        + (j as f32 - (count - 1) as f32 / 2.) * b.width
                        + (offset - 0.5) * slack;
                    let y = b.y + ((lane as f32 + 0.5) / b.rows as f32 - 0.5) * b.height;
                    n.target = vec2(x, y);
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
            id: crate::remote::protocol::TrackId::from_path(std::path::Path::new("track")),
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
        let tracks = [track(Key(0, false), 70.), track(Key(4, true), 140.)];
        let none = HashSet::<usize>::new();
        let mut g = Graph::default();
        let mut cfg = Config {
            fold: true,
            ..Default::default()
        };
        for active in [0, 1] {
            g.rebuild(&tracks, active, &none, &cfg, &Weights::default(), 720.);
            assert_eq!(g.nodes.len(), 4);
            assert_eq!(g.columns.len(), 2);
            for (i, factor) in [1., 1., 2., 0.5].into_iter().enumerate() {
                assert_eq!(g.nodes[i].factor, factor);
                assert_eq!(g.nodes[i].track, i % 2);
            }
            assert_eq!(g.nodes[g.active_node].track, active);
            assert_eq!(g.focus, g.nodes[g.active_node].target.x);
            assert_eq!(g.nodes[g.active_node].target.y, 0.);
        }
        cfg.fold = false;
        g.rebuild(&tracks, 0, &none, &cfg, &Weights::default(), 720.);
        assert_eq!(g.nodes.len(), 2);
        assert!(g.nodes.iter().all(|n| n.factor == 1.));
    }

    #[test]
    fn copies_require_native_columns() {
        let tracks = [60., 120., 240., 127., 140.2, 70.].map(|bpm| track(Key(0, false), bpm));
        let none = HashSet::<usize>::new();
        let copies = appearances(&tracks, true, &none);
        assert_eq!(
            &copies[tracks.len()..],
            &[(0, 2.), (1, 0.5), (1, 2.), (2, 0.5), (4, 0.5), (5, 2.)]
        );
        let mut g = Graph::default();
        let cfg = Config {
            fold: true,
            ..Default::default()
        };
        g.rebuild(&tracks, 1, &none, &cfg, &Weights::default(), 720.);
        assert_eq!(g.nodes[g.active_node].track, 1);
        assert_eq!(g.columns.len(), tracks.len());
        let col = g.columns.iter().find(|c| c.bpm == 120).unwrap();
        assert_eq!(g.camera, (col.left + col.right) / 2.);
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
        let rows = bands(&Config::default(), 720.);
        for key in [
            a,
            Key(0, false),
            Key(1, false),
            Key(10, false),
            Key(5, true),
        ] {
            let band = &rows[band_index(key, a, &rows)];
            assert_eq!(band.step, steps(key, a).clamp(-4, 4));
        }
    }

    #[test]
    fn dense() {
        let tracks = (0..100)
            .map(|i| track(Key(i % 12, false), if i < 82 { 128. } else { 134. }))
            .collect::<Vec<_>>();
        let mut g = Graph::default();
        let none = HashSet::<usize>::new();
        g.rebuild(
            &tracks,
            3,
            &none,
            &Config::default(),
            &Weights::default(),
            720.,
        );
        assert_eq!(g.columns[1].gap, 5);
        assert_eq!(g.nodes[g.active_node].pos, vec2(g.camera, 0.));
        assert_eq!(g.bands.len(), 9);
        assert_eq!(g.nodes[7].band, g.nodes[8].band);
        assert_eq!(g.nodes[9].band, g.nodes[10].band);
        for band in [0, 8] {
            let mut ys: Vec<_> = g
                .nodes
                .iter()
                .filter(|n| n.band == band)
                .map(|n| n.pos.y)
                .collect();
            ys.sort_by(f32::total_cmp);
            ys.dedup();
            assert_eq!(ys.len(), 2);
        }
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
                let none = HashSet::<usize>::new();
                for height in [350., 692., 940.] {
                    for active in [1, 0, 3] {
                        g.rebuild(&tracks, active, &none, &cfg, &Weights::default(), height);
                        for _ in 0..35 {
                            g.advance(1. / 60.);
                        }
                        assert_eq!(g.bands.len(), 3 + 2 * separate_steps as usize);
                        assert_eq!(g.nodes[g.active_node].pos, vec2(g.camera, 0.));
                        for (i, n) in g.nodes.iter().enumerate() {
                            let band = &g.bands[n.band];
                            assert!(
                                (n.pos.y - band.y).abs() + n.radius <= band.height / 2. + 0.001
                            );
                            assert!(n.pos.y.abs() + n.radius <= height / 2.);
                            let col = g
                                .columns
                                .iter()
                                .find(|c| c.left <= n.pos.x && n.pos.x < c.right)
                                .unwrap();
                            assert_eq!(col.bpm, (tracks[n.track].bpm * n.factor).round() as i32);
                            for other in &g.nodes[..i] {
                                if other.pos.y == n.pos.y {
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
        let none = HashSet::<usize>::new();
        let activate = |g: &mut Graph, i| {
            g.rebuild(
                &tracks,
                i,
                &none,
                &Config::default(),
                &Weights::default(),
                720.,
            )
        };
        activate(&mut g, 0);
        for (next, sign) in [(2, 1.), (0, -1.)] {
            activate(&mut g, next);
            assert_eq!(g.nodes[1].wrap, 0.);
            assert_eq!(g.nodes[6].wrap, sign);
            for frame in 1..=20 {
                g.advance(0.023);
                let n = &g.nodes[6];
                let outer = &g.bands[0];
                assert!(n.pos.y.abs() >= outer.y.abs() - outer.height / 2.);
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

    #[test]
    fn hides_played_but_keeps_active() {
        let tracks = (0..40)
            .map(|i| track(Key(i % 12, false), 120.))
            .collect::<Vec<_>>();
        let mut g = Graph::default();
        // The app never hides the active track; mirror that invariant here.
        let hidden: HashSet<_> = [1, 5].into_iter().collect();
        g.rebuild(
            &tracks,
            2,
            &hidden,
            &Config::default(),
            &Weights::default(),
            720.,
        );
        assert_eq!(g.nodes.len(), tracks.len() - hidden.len());
        assert!(g.nodes.iter().all(|n| !hidden.contains(&n.track)));
        assert_eq!(g.nodes[g.active_node].track, 2);
        assert_eq!(g.nodes[g.active_node].pos, vec2(g.camera, 0.));
        assert_eq!(g.node_for_track(2), Some(g.active_node));
        assert_eq!(g.node_for_track(1), None);
        assert_eq!(g.node_for_track(5), None);
    }
}
