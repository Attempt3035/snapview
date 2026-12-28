use crate::music::{Notation, Weights};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Default, Debug, PartialEq, Clone, Copy, Serialize, Deserialize)]
pub enum Size {
    Compact,
    #[default]
    Medium,
    Large,
}
impl Size {
    pub fn dims(self) -> (f32, f32, f32, f32) {
        match self {
            Self::Compact => (90., 92., 22., 12.),
            Self::Medium => (116., 116., 32., 14.),
            Self::Large => (146., 146., 44., 16.),
        }
    }
}
#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub folder: Option<PathBuf>,
    pub size: Size,
    pub art: bool,
    pub notation: Notation,
    pub fold: bool,
    pub separate_steps: u8,
    pub serato: bool,
    #[cfg(target_os = "macos")]
    pub serato_search_only: bool,
    pub hide_played: bool,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            folder: None,
            size: Size::Medium,
            art: true,
            notation: Notation::Camelot,
            fold: false,
            separate_steps: 3,
            serato: true,
            #[cfg(target_os = "macos")]
            serato_search_only: false,
            hide_played: false,
        }
    }
}
#[cfg(target_os = "android")]
static ANDROID_DATA_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Record the Android app-private data directory (from `AndroidApp`)
/// before the UI starts, so config/caches persist in the right place.
#[cfg(target_os = "android")]
pub fn set_android_data_dir(path: Option<PathBuf>) {
    match path {
        Some(path) => {
            let _ = ANDROID_DATA_DIR.set(path);
        }
        None => eprintln!(
            "snapview: AndroidApp reported no internal/external data path; falling back to temp storage"
        ),
    }
}

/// App data root: Android internal storage when available, otherwise the
/// platform project directories, otherwise a temp fallback.
pub fn data_dir() -> PathBuf {
    #[cfg(target_os = "android")]
    if let Some(path) = ANDROID_DATA_DIR.get() {
        return path.clone();
    }
    directories::ProjectDirs::from("", "", "snapview")
        .map(|d| d.data_dir().to_path_buf())
        .unwrap_or_else(|| std::env::temp_dir().join("snapview-data"))
}

pub fn global() -> PathBuf {
    #[cfg(target_os = "android")]
    if let Some(path) = ANDROID_DATA_DIR.get() {
        return path.join("settings.toml");
    }
    directories::ProjectDirs::from("", "", "snapview")
        .map(|d| d.config_dir().join("settings.toml"))
        .unwrap_or_else(|| std::env::temp_dir().join("snapview/settings.toml"))
}
pub fn load<T: serde::de::DeserializeOwned + Default>(path: &Path) -> Result<T, String> {
    match fs::read_to_string(path) {
        Ok(data) => toml::from_str(&data).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e.to_string()),
    }
}
pub fn weights(root: &Path) -> Result<Weights, String> {
    let w: Weights = load(&root.join(".snapview.toml"))?;
    if w.version != 1
        || !(0.0..=1.).contains(&w.influence)
        || w.weights.values().any(|v| !(0.0..=2.).contains(v))
    {
        return Err("Unsupported or invalid .snapview.toml".into());
    }
    Ok(w)
}
pub fn save(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let data = toml::to_string_pretty(value).map_err(|e| e.to_string())?;
    let tmp = path.with_extension(format!("{}.tmp", rand::random::<u64>()));
    let write = || -> std::io::Result<()> {
        use std::io::Write;
        let mut f = fs::File::create_new(&tmp)?;
        f.write_all(data.as_bytes())?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)
    };
    write().map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("Cannot save {}: {e}", path.display())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn step_preference() {
        let mut cfg: Config = toml::from_str("fold = true").unwrap();
        assert!(cfg.fold);
        assert!(cfg.serato);
        assert!(!cfg.hide_played);
        assert_eq!(cfg.separate_steps, 3);
        cfg.separate_steps = 1;
        assert_eq!(
            toml::from_str::<Config>(&toml::to_string(&cfg).unwrap())
                .unwrap()
                .separate_steps,
            1
        );
    }
    #[test]
    fn folder_round_trip() {
        let root = std::env::temp_dir().join(format!("snapview-{}", rand::random::<u64>()));
        fs::create_dir(&root).unwrap();
        let path = root.join(".snapview.toml");
        let mut w = weights(&root).unwrap();
        w.weights.insert("r&b".into(), 0.);
        save(&path, &w).unwrap();
        w.weights.insert("progressive house".into(), 1.6);
        save(&path, &w).unwrap();
        assert_eq!(weights(&root).unwrap().weights, w.weights);
        fs::write(&path, "version = 2").unwrap();
        assert!(weights(&root).is_err());
        fs::remove_file(path).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
