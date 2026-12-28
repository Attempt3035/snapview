use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Notation {
    #[default]
    Camelot,
    OpenKey,
    Classical,
}

// Zero-based wheel position; major and minor share their wheel position.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Key(pub u8, pub bool);
const MINOR: [&str; 12] = [
    "Ab", "Eb", "Bb", "F", "C", "G", "D", "A", "E", "B", "F#", "C#",
];
const MAJOR: [&str; 12] = [
    "B", "F#", "Db", "Ab", "Eb", "Bb", "F", "C", "G", "D", "A", "E",
];
impl Key {
    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim().replace('♭', "b").replace('♯', "#");
        let part = s.split([' ', '-', '/', '(']).next()?;
        if part.starts_with(|c: char| c.is_ascii_digit()) {
            let n = part.trim_end_matches(|c: char| c.is_ascii_alphabetic());
            let v = n.parse::<u8>().ok()?;
            if !(1..=12).contains(&v) {
                return None;
            }
            return match &part[n.len()..].to_ascii_lowercase()[..] {
                "a" | "b" => Some(Self(v - 1, part.ends_with(['b', 'B']))),
                "m" | "d" => Some(Self((v + 6) % 12, part.ends_with(['d', 'D']))),
                _ => None,
            };
        }
        let mut chars = s.chars();
        let mut pitch = match chars.next()?.to_ascii_uppercase() {
            'C' => 0i32,
            'D' => 2,
            'E' => 4,
            'F' => 5,
            'G' => 7,
            'A' => 9,
            'B' => 11,
            _ => return None,
        };
        let mut suffix = chars.as_str().trim();
        if let Some(r) = suffix.strip_prefix('#') {
            pitch += 1;
            suffix = r
        } else if let Some(r) = suffix.strip_prefix('b') {
            pitch -= 1;
            suffix = r
        }
        let suffix = suffix.trim();
        let major = suffix == "M"
            || match suffix.to_lowercase().as_str() {
                "" | "maj" | "major" => true,
                "m" | "min" | "minor" => false,
                _ => return None,
            };
        // C major and A minor are both at wheel position 7.
        Some(Self(
            ((pitch - if major { 0 } else { 9 }) * 7 + 7).rem_euclid(12) as u8,
            major,
        ))
    }
    pub fn label(self, mode: Notation) -> String {
        match mode {
            Notation::Camelot => format!("{}{}", self.0 + 1, if self.1 { "B" } else { "A" }),
            Notation::OpenKey => format!(
                "{}{}",
                (self.0 + 5) % 12 + 1,
                if self.1 { "d" } else { "m" }
            ),
            Notation::Classical => {
                if self.1 {
                    MAJOR[self.0 as usize].into()
                } else {
                    format!("{}m", MINOR[self.0 as usize])
                }
            }
        }
    }
    pub fn direction(self, active: Self) -> i8 {
        (self.0 as i8 - active.0 as i8 + 18) % 12 - 6
    }
    pub fn distance(self, active: Self) -> i8 {
        self.direction(active).abs() + i8::from(self.1 != active.1)
    }
}

pub type Genres = BTreeSet<String>;
pub fn genres(raw: &str) -> Genres {
    raw.split([',', ';', '|', '/'])
        .map(|s| {
            let s = s.to_lowercase().replace(" & ", " and ");
            s.split(|c: char| !c.is_alphanumeric() && c != '&')
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|s| !s.is_empty())
        .collect()
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Weights {
    pub version: u32,
    pub influence: f32,
    pub weights: BTreeMap<String, f32>,
}
impl Default for Weights {
    fn default() -> Self {
        Self {
            version: 1,
            influence: 0.30,
            weights: BTreeMap::new(),
        }
    }
}
impl Weights {
    pub fn weight(&self, g: &str) -> f32 {
        self.weights.get(g).copied().unwrap_or(1.)
    }
    pub fn usable(&self, a: &Genres) -> bool {
        a.iter().any(|g| self.weight(g) > 0.)
    }
    pub fn similarity(&self, a: &Genres, b: &Genres) -> f32 {
        if !self.usable(a) || !self.usable(b) {
            return 0.5;
        }
        a.intersection(b).map(|g| self.weight(g)).sum::<f32>()
            / a.union(b).map(|g| self.weight(g)).sum::<f32>()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keys() {
        for i in 0..12 {
            for m in [false, true] {
                let k = Key(i, m);
                for mode in [Notation::Camelot, Notation::OpenKey, Notation::Classical] {
                    assert_eq!(Key::parse(&k.label(mode)), Some(k));
                }
            }
        }
        for s in ["8a", "1m", "Am", "A minor", "8A - Am"] {
            assert_eq!(Key::parse(s), Some(Key(7, false)))
        }
        assert_eq!(Key::parse("G♯m"), Key::parse("Ab minor"));
        assert_eq!(Key(0, true).distance(Key(11, false)), 2);
        assert_eq!(Key::parse("0A"), None);
    }
    #[test]
    fn weighting() {
        let mut w = Weights::default();
        let a = genres("Hip-Hop, R&B");
        let b = genres("Hip hop;Dj");
        assert_eq!(w.similarity(&a, &b), 1. / 3.);
        w.weights.insert("dj".into(), 0.);
        w.weights.insert("r&b".into(), 2.);
        assert_eq!(w.similarity(&a, &b), 1. / 3.);
        assert_eq!(w.similarity(&a, &genres("dj")), 0.5);
    }
}
