use super::protocol::*;
use crate::library::{Library, Track};
use crate::music::{Genres, Key};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::{Read, Write};

#[derive(Clone)]
pub struct SnapshotPayload {
    pub gz: Vec<u8>,
    pub fingerprint: String,
    pub uncompressed_len: u64,
    pub track_count: usize,
}

fn sha256_hex(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

pub fn library_to_wire(library: &Library, folder_label: Option<String>) -> WireLibrary {
    WireLibrary {
        folder_label,
        tracks: library
            .tracks
            .iter()
            .map(|t| WireTrack {
                id: t.id,
                title: t.title.clone(),
                artist: t.artist.clone(),
                bpm: t.bpm,
                key: WireKey {
                    wheel: t.key.0,
                    minor: t.key.1,
                },
                genres: t.genres.iter().cloned().collect(),
            })
            .collect(),
        excluded: library
            .excluded
            .iter()
            .map(|(p, reason)| WireExcluded {
                name: p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| p.display().to_string()),
                reason: reason.clone(),
            })
            .collect(),
    }
}

fn check_str(s: &str, what: &str) -> Result<(), String> {
    if s.len() > 2000 {
        return Err(format!("{what} too long"));
    }
    Ok(())
}

pub fn validate_wire(wire: &WireLibrary) -> Result<(), String> {
    if wire.tracks.len() > MAX_TRACKS {
        return Err("too many tracks".into());
    }
    if wire.excluded.len() > MAX_TRACKS {
        return Err("too many excluded entries".into());
    }
    if let Some(label) = &wire.folder_label {
        check_str(label, "folder label")?;
    }
    let mut seen = HashSet::new();
    for t in &wire.tracks {
        check_str(&t.title, "title")?;
        check_str(&t.artist, "artist")?;
        if !t.bpm.is_finite() || t.bpm <= 0. || t.bpm > 1000. {
            return Err("invalid bpm".into());
        }
        if t.key.wheel > 11 {
            return Err("invalid key wheel".into());
        }
        if t.genres.len() > 32 || t.genres.iter().any(|g| g.len() > 200) {
            return Err("invalid genres".into());
        }
        if !seen.insert(t.id) {
            return Err("duplicate track id".into());
        }
    }
    for e in &wire.excluded {
        check_str(&e.name, "excluded name")?;
        check_str(&e.reason, "excluded reason")?;
    }
    Ok(())
}

pub fn library_from_wire(wire: WireLibrary) -> Result<Library, String> {
    validate_wire(&wire)?;
    let mut lib = Library::default();
    lib.folder_label = wire.folder_label;
    for wt in wire.tracks {
        let genres: Genres = wt.genres.into_iter().collect();
        for g in &genres {
            *lib.counts.entry(g.clone()).or_default() += 1;
        }
        lib.tracks.push(Track {
            id: wt.id,
            path: Default::default(),
            title: wt.title,
            artist: wt.artist,
            bpm: wt.bpm,
            key: Key(wt.key.wheel, wt.key.minor),
            genres,
        });
    }
    lib.excluded = wire
        .excluded
        .into_iter()
        .map(|e| (std::path::PathBuf::from(e.name), e.reason))
        .collect();
    lib.rebuild_index();
    Ok(lib)
}

pub fn build_snapshot(
    library: &Library,
    folder_label: Option<String>,
) -> Result<SnapshotPayload, String> {
    let wire = library_to_wire(library, folder_label);
    validate_wire(&wire)?;
    let json = serde_json::to_vec(&wire).map_err(|e| e.to_string())?;
    if json.len() > MAX_SNAPSHOT_UNCOMPRESSED {
        return Err("snapshot too large".into());
    }
    let fingerprint = sha256_hex(&json);
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&json).map_err(|e| e.to_string())?;
    let gz = encoder.finish().map_err(|e| e.to_string())?;
    if gz.len() > MAX_SNAPSHOT_COMPRESSED {
        return Err("compressed snapshot too large".into());
    }
    Ok(SnapshotPayload {
        track_count: wire.tracks.len(),
        uncompressed_len: json.len() as u64,
        fingerprint,
        gz,
    })
}

fn decompress_limited(gz: &[u8]) -> Result<Vec<u8>, String> {
    let decoder = GzDecoder::new(gz);
    let mut out = Vec::new();
    decoder
        .take((MAX_SNAPSHOT_UNCOMPRESSED + 1) as u64)
        .read_to_end(&mut out)
        .map_err(|e| e.to_string())?;
    if out.len() > MAX_SNAPSHOT_UNCOMPRESSED {
        return Err("uncompressed snapshot too large".into());
    }
    Ok(out)
}

pub fn parse_snapshot(gz: &[u8], header: &SnapshotHeader) -> Result<Library, String> {
    if gz.len() > MAX_SNAPSHOT_COMPRESSED {
        return Err("compressed snapshot too large".into());
    }
    let json = decompress_limited(gz)?;
    if json.len() as u64 != header.uncompressed_len {
        return Err("snapshot length mismatch".into());
    }
    if header.fingerprint.is_empty() || sha256_hex(&json) != header.fingerprint {
        return Err("snapshot fingerprint mismatch".into());
    }
    let wire: WireLibrary = serde_json::from_slice(&json).map_err(|e| e.to_string())?;
    if wire.tracks.len() != header.track_count {
        return Err("snapshot track count mismatch".into());
    }
    library_from_wire(wire)
}

/// Load a cached gzipped snapshot without an expected fingerprint.
pub fn decompress_to_library(gz: &[u8]) -> Result<Library, String> {
    if gz.len() > MAX_SNAPSHOT_COMPRESSED {
        return Err("compressed snapshot too large".into());
    }
    let json = decompress_limited(gz)?;
    let wire: WireLibrary = serde_json::from_slice(&json).map_err(|e| e.to_string())?;
    library_from_wire(wire)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::music::Key;
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    fn sample() -> Library {
        let mut lib = Library::default();
        lib.tracks.push(Track {
            id: TrackId::from_path(std::path::Path::new("/music/a.flac")),
            path: PathBuf::from("/music/a.flac"),
            title: "Song".into(),
            artist: "Artist".into(),
            bpm: 128.,
            key: Key(7, false),
            genres: ["house".to_string()].into_iter().collect::<BTreeSet<_>>(),
        });
        lib.counts.insert("house".into(), 1);
        lib.rebuild_index();
        lib
    }

    #[test]
    fn roundtrip() {
        let lib = sample();
        let payload = build_snapshot(&lib, Some("music".into())).unwrap();
        let header = SnapshotHeader {
            fingerprint: payload.fingerprint.clone(),
            uncompressed_len: payload.uncompressed_len,
            track_count: payload.track_count,
        };
        let back = parse_snapshot(&payload.gz, &header).unwrap();
        assert_eq!(back.tracks.len(), 1);
        assert_eq!(back.tracks[0].title, "Song");
        assert_eq!(back.folder_label.as_deref(), Some("music"));
        assert_eq!(back.counts.get("house"), Some(&1));
        assert_eq!(back.index_of(lib.tracks[0].id), Some(0));
    }

    #[test]
    fn rejects_bad_wire() {
        let mut lib = sample();
        lib.tracks[0].bpm = f32::NAN;
        assert!(build_snapshot(&lib, None).is_err());
    }

    #[test]
    fn fingerprint_mismatch_detected() {
        let lib = sample();
        let payload = build_snapshot(&lib, None).unwrap();
        let header = SnapshotHeader {
            fingerprint: "00".repeat(32),
            uncompressed_len: payload.uncompressed_len,
            track_count: 1,
        };
        assert!(parse_snapshot(&payload.gz, &header).is_err());
    }
}

#[cfg(test)]
mod extra_tests {
    use super::*;
    use crate::music::Key;
    use std::path::PathBuf;

    fn wire_track(id_seed: &str, bpm: f32, wheel: u8) -> WireTrack {
        WireTrack {
            id: TrackId::from_path(std::path::Path::new(id_seed)),
            title: "T".into(),
            artist: "A".into(),
            bpm,
            key: WireKey {
                wheel,
                minor: false,
            },
            genres: vec!["house".into()],
        }
    }

    #[test]
    fn validation_matrix() {
        let dup = WireLibrary {
            folder_label: None,
            tracks: vec![
                wire_track("/a.flac", 128., 3),
                wire_track("/a.flac", 128., 3),
            ],
            excluded: vec![],
        };
        assert!(library_from_wire(dup).is_err(), "duplicate ids");
        let bad_wheel = WireLibrary {
            folder_label: None,
            tracks: vec![wire_track("/a.flac", 128., 12)],
            excluded: vec![],
        };
        assert!(library_from_wire(bad_wheel).is_err(), "wheel 12");
        for bpm in [0., -1., f32::NAN, f32::INFINITY, 1001.] {
            let w = WireLibrary {
                folder_label: None,
                tracks: vec![wire_track("/a.flac", bpm, 3)],
                excluded: vec![],
            };
            assert!(library_from_wire(w).is_err(), "bpm {bpm}");
        }
        let mut long = wire_track("/a.flac", 128., 3);
        long.title = "x".repeat(2001);
        let w = WireLibrary {
            folder_label: None,
            tracks: vec![long],
            excluded: vec![],
        };
        assert!(library_from_wire(w).is_err(), "title too long");
        let mut many_genres = wire_track("/a.flac", 128., 3);
        many_genres.genres = (0..33).map(|i| format!("g{i}")).collect();
        let w = WireLibrary {
            folder_label: None,
            tracks: vec![many_genres],
            excluded: vec![],
        };
        assert!(library_from_wire(w).is_err(), "too many genres");
    }

    #[test]
    fn empty_and_excluded_roundtrip() {
        let mut lib = Library::default();
        lib.excluded
            .push((PathBuf::from("/music/bad.mp3"), "Missing BPM".into()));
        let payload = build_snapshot(&lib, Some("empty-folder".into())).unwrap();
        let header = SnapshotHeader {
            fingerprint: payload.fingerprint.clone(),
            uncompressed_len: payload.uncompressed_len,
            track_count: 0,
        };
        let back = parse_snapshot(&payload.gz, &header).unwrap();
        assert!(back.tracks.is_empty());
        assert_eq!(back.excluded.len(), 1);
        assert_eq!(back.excluded[0].1, "Missing BPM");
        assert_eq!(back.folder_label.as_deref(), Some("empty-folder"));
        // Fingerprint is stable across rebuilds of identical input.
        let again = build_snapshot(&back, Some("empty-folder".into())).unwrap();
        assert_eq!(again.fingerprint, payload.fingerprint);
    }

    #[test]
    fn duplicate_genres_do_not_inflate_counts() {
        let mut t = wire_track("/a.flac", 128., 3);
        t.genres = vec!["house".into(), "house".into(), "house".into()];
        let w = WireLibrary {
            folder_label: None,
            tracks: vec![t],
            excluded: vec![],
        };
        let lib = library_from_wire(w).unwrap();
        assert_eq!(lib.counts.get("house"), Some(&1));
        assert_eq!(lib.tracks[0].genres.len(), 1);
        let _ = Key(0, false);
    }
}
