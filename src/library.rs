use crate::music::{self, Genres, Key};
use crate::remote::protocol::TrackId;
use lofty::{config::ParseOptions, prelude::*, probe::Probe};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};

#[derive(Clone)]
pub struct Track {
    pub id: TrackId,
    pub path: PathBuf,
    pub title: String,
    pub artist: String,
    pub bpm: f32,
    pub key: Key,
    pub genres: Genres,
}
#[derive(Clone, Default)]
pub struct Library {
    pub tracks: Vec<Track>,
    pub excluded: Vec<(PathBuf, String)>,
    pub counts: BTreeMap<String, usize>,
    /// Display label supplied by a remote client snapshot; local libraries
    /// use `Config::folder` instead.
    pub folder_label: Option<String>,
    index: HashMap<TrackId, usize>,
}
impl Library {
    pub fn rebuild_index(&mut self) {
        self.index = self
            .tracks
            .iter()
            .enumerate()
            .map(|(i, t)| (t.id, i))
            .collect();
    }
    pub fn index_of(&self, id: TrackId) -> Option<usize> {
        self.index
            .get(&id)
            .copied()
            .or_else(|| self.tracks.iter().position(|t| t.id == id))
    }
    pub fn id_of_path(&self, path: &Path) -> Option<TrackId> {
        self.tracks.iter().find(|t| t.path == path).map(|t| t.id)
    }
}
fn mp4_tempo(path: &Path) -> Option<String> {
    use lofty::mp4::{AtomData, AtomIdent, Mp4File};
    if !path.extension()?.eq_ignore_ascii_case("m4a") {
        return None;
    }
    let file = Mp4File::read_from(
        &mut std::fs::File::open(path).ok()?,
        ParseOptions::new()
            .read_properties(false)
            .read_cover_art(false),
    )
    .ok()?;
    match file
        .ilst()?
        .get(&AtomIdent::Fourcc(*b"tmpo"))?
        .data()
        .next()?
    {
        AtomData::SignedInteger(i) => Some(i.to_string()),
        AtomData::UnsignedInteger(i) => Some(i.to_string()),
        _ => None,
    }
}
pub(crate) fn track(path: &Path) -> Result<Track, String> {
    use id3::TagLike;
    match lofty_track(path) {
        Err(e)
            if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("wav")) =>
        {
            let tag = id3::Tag::read_from_path(path).map_err(|_| e)?;
            let text = |name| {
                tag.get(name)
                    .and_then(|f| f.content().text())
                    .map(String::from)
            };
            make(
                path,
                text("TIT2"),
                text("TPE1"),
                text("TBPM"),
                text("TKEY"),
                music::genres(tag.genre().unwrap_or_default()),
            )
        }
        result => result,
    }
}
fn lofty_track(path: &Path) -> Result<Track, String> {
    let file = Probe::open(path)
        .map_err(|e| e.to_string())?
        .options(
            ParseOptions::new()
                .read_properties(false)
                .read_cover_art(false),
        )
        .read()
        .map_err(|e| e.to_string())?;
    let tags = file
        .primary_tag()
        .into_iter()
        .chain(file.tags())
        .collect::<Vec<_>>();
    let field = |keys: &[ItemKey]| {
        tags.iter().find_map(|tag| {
            keys.iter().find_map(|k| {
                tag.get_strings(*k)
                    .map(str::trim)
                    .find(|s| !s.is_empty())
                    .map(String::from)
            })
        })
    };
    let genres = file
        .tags()
        .iter()
        .flat_map(|t| t.get_strings(ItemKey::Genre))
        .flat_map(music::genres)
        .collect();
    make(
        path,
        field(&[ItemKey::TrackTitle]),
        field(&[ItemKey::TrackArtist]),
        field(&[ItemKey::Bpm, ItemKey::IntegerBpm]).or_else(|| mp4_tempo(path)),
        field(&[ItemKey::InitialKey]).or_else(|| {
            let tag = file.tag(lofty::tag::TagType::VorbisComments)?;
            let comments = lofty::ogg::tag::VorbisComments::from(tag.clone());
            comments
                .get("INITIAL_KEY")
                .or_else(|| comments.get("Initial Key"))
                .map(String::from)
        }),
        genres,
    )
}
fn make(
    path: &Path,
    title: Option<String>,
    artist: Option<String>,
    bpm: Option<String>,
    key: Option<String>,
    genres: Genres,
) -> Result<Track, String> {
    let mut issues = vec![];
    let tempo = bpm
        .as_deref()
        .and_then(|s| s.parse::<f32>().ok())
        .filter(|n| n.is_finite() && *n > 0.);
    if tempo.is_none() {
        issues.push(bpm.map_or("Missing BPM".into(), |v| format!("Invalid BPM: {v}")));
    }
    let parsed = key.as_deref().and_then(Key::parse);
    if parsed.is_none() {
        issues.push(key.map_or("Missing key".into(), |v| format!("Unknown key: {v}")));
    }
    let (Some(bpm), Some(key)) = (tempo, parsed) else {
        return Err(issues.join(", "));
    };
    Ok(Track {
        id: TrackId::from_path(path),
        path: path.into(),
        title: title.unwrap_or_else(|| {
            path.file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into()
        }),
        artist: artist.unwrap_or_else(|| "Unknown".into()),
        bpm,
        key,
        genres,
    })
}
fn visible_entry(entry: &walkdir::DirEntry) -> bool {
    if entry.depth() == 0 {
        return true;
    }
    if entry.file_name().to_string_lossy().starts_with('.') {
        return false;
    }
    #[cfg(windows)]
    {
        use walkdir::os::windows::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SYSTEM,
        };
        if let Ok(meta) = entry.metadata() {
            let flags = meta.file_attributes();
            // Avoid recursing through directory junctions when scanning a drive.
            return flags & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) == 0
                && !(meta.is_dir() && flags & FILE_ATTRIBUTE_REPARSE_POINT != 0);
        }
    }
    true
}
pub fn scan(root: &Path) -> Library {
    let mut lib = Library::default();
    for entry in walkdir::WalkDir::new(root)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(visible_entry)
    {
        let e = match entry {
            Ok(e) => e,
            Err(e) => {
                lib.excluded
                    .push((e.path().unwrap_or(root).into(), e.to_string()));
                continue;
            }
        };
        let p = e.path();
        if !e.file_type().is_file()
            || !matches!(
                p.extension()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_lowercase()
                    .as_str(),
                "flac" | "mp3" | "wav" | "m4a" | "ogg" | "aif" | "aiff" | "opus"
            )
        {
            continue;
        }
        match track(p) {
            Ok(t) => {
                for g in &t.genres {
                    *lib.counts.entry(g.clone()).or_default() += 1;
                }
                lib.tracks.push(t)
            }
            Err(reason) => lib.excluded.push((p.into(), reason)),
        }
    }
    lib.rebuild_index();
    lib
}
pub fn cover(path: &Path) -> Option<Vec<u8>> {
    let decode = |data: &[u8]| {
        Some(
            image::load_from_memory(data)
                .ok()?
                .resize_to_fill(256, 256, image::imageops::FilterType::Triangle)
                .into_rgba8()
                .into_raw(),
        )
    };
    match Probe::open(path)
        .ok()?
        .options(ParseOptions::new().read_properties(false))
        .read()
    {
        Ok(file) => {
            let pic = file
                .tags()
                .iter()
                .flat_map(|t| t.pictures())
                .min_by_key(|p| p.pic_type() != lofty::picture::PictureType::CoverFront)?;
            decode(pic.data())
        }
        Err(_) if path.extension()?.eq_ignore_ascii_case("wav") => {
            let tag = id3::Tag::read_from_path(path).ok()?;
            let pic = tag
                .pictures()
                .min_by_key(|p| p.picture_type != id3::frame::PictureType::CoverFront)?;
            decode(&pic.data)
        }
        _ => None,
    }
}
