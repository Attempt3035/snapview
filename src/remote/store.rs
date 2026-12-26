use super::protocol::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PairedClient {
    pub id: String,
    pub name: String,
    pub token: String,
    pub paired_at: u64,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RemoteIdentity {
    pub remote_id: String,
    pub name: String,
    #[serde(default)]
    pub paired: Vec<PairedClient>,
    #[serde(default)]
    pub last_client_id: Option<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ClientCacheState {
    #[serde(default)]
    pub view: Option<ViewState>,
    #[serde(default)]
    pub selected: Option<TrackId>,
    #[serde(default)]
    pub active: Option<TrackId>,
    #[serde(default)]
    pub played: Vec<TrackId>,
    #[serde(default)]
    pub last_seen: u64,
    #[serde(default)]
    pub client_name: String,
    #[serde(default)]
    pub track_count: usize,
    #[serde(default)]
    pub fingerprint: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PairedRemote {
    pub name: String,
    pub token: String,
    pub last_addr: String,
    pub paired_at: u64,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct ClientIdentityFile {
    client_id: String,
}

#[derive(Clone)]
pub struct Store {
    pub root: PathBuf,
    paired_lock: std::sync::Arc<std::sync::Mutex<()>>,
}
impl Store {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            paired_lock: std::sync::Arc::new(std::sync::Mutex::new(())),
        }
    }
    pub fn default_root() -> Self {
        let dir = directories::ProjectDirs::from("", "", "snapview")
            .map(|d| d.data_dir().to_path_buf())
            .unwrap_or_else(|| std::env::temp_dir().join("snapview-data"));
        Self::new(dir)
    }
    fn remote_dir(&self) -> PathBuf {
        self.root.join("remote")
    }
    fn client_dir(&self) -> PathBuf {
        self.root.join("client")
    }
    fn clients_dir(&self) -> PathBuf {
        self.remote_dir().join("clients")
    }
    fn client_cache_dir(&self, client_id: &str) -> Option<PathBuf> {
        if !is_hex_id(client_id) {
            return None;
        }
        Some(self.clients_dir().join(client_id))
    }
    pub fn cover_path(&self, client_id: &str, track_id: TrackId) -> Option<PathBuf> {
        let dir = self.client_cache_dir(client_id)?;
        Some(
            dir.join("covers")
                .join(format!("{}.jpg", track_id.to_hex())),
        )
    }

    fn atomic_write(path: &Path, bytes: &[u8], secret: bool) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let tmp = path.with_extension(format!("tmp{}", rand::random::<u64>()));
        let result = (|| -> std::io::Result<()> {
            use std::io::Write;
            let mut f = if secret {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(&tmp)?
                }
                #[cfg(not(unix))]
                {
                    fs::File::create_new(&tmp)?
                }
            } else {
                fs::File::create_new(&tmp)?
            };
            f.write_all(bytes)?;
            f.sync_all()?;
            drop(f);
            fs::rename(&tmp, path)
        })();
        if result.is_ok()
            && let Some(parent) = path.parent()
            && let Ok(dir) = fs::File::open(parent)
        {
            // Make the rename itself crash-durable.
            let _ = dir.sync_all();
        }
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result.map_err(|e| format!("Cannot write {}: {e}", path.display()))
    }
    fn write_json<T: Serialize>(path: &Path, value: &T, secret: bool) -> Result<(), String> {
        let data = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
        Self::atomic_write(path, &data, secret)
    }
    fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
        let data = fs::read(path).ok()?;
        serde_json::from_slice(&data).ok()
    }

    pub fn ensure_remote_identity(&self) -> RemoteIdentity {
        let path = self.remote_dir().join("identity.json");
        if let Some(mut id) = Self::read_json::<RemoteIdentity>(&path)
            && is_hex_id(&id.remote_id)
        {
            if id.name.is_empty() {
                id.name = hostname_or("snapview remote");
            }
            return id;
        }
        let identity = RemoteIdentity {
            remote_id: random_id(),
            name: hostname_or("snapview remote"),
            paired: Vec::new(),
            last_client_id: None,
        };
        let _ = self.save_remote_identity(&identity);
        identity
    }
    pub fn save_remote_identity(&self, identity: &RemoteIdentity) -> Result<(), String> {
        Self::write_json(&self.remote_dir().join("identity.json"), identity, true)
    }
    pub fn ensure_client_id(&self) -> String {
        let path = self.client_dir().join("identity.json");
        if let Some(file) = Self::read_json::<ClientIdentityFile>(&path)
            && is_hex_id(&file.client_id)
        {
            return file.client_id;
        }
        let client_id = random_id();
        let _ = Self::write_json(
            &path,
            &ClientIdentityFile {
                client_id: client_id.clone(),
            },
            true,
        );
        client_id
    }
    pub fn load_paired_remote(&self, remote_id: &str) -> Option<PairedRemote> {
        self.load_paired_remotes().get(remote_id).cloned()
    }
    pub fn load_paired_remotes(&self) -> BTreeMap<String, PairedRemote> {
        Self::read_json(&self.client_dir().join("paired.json")).unwrap_or_default()
    }
    pub fn save_paired_remote(&self, remote_id: &str, info: PairedRemote) -> Result<(), String> {
        if !is_hex_id(remote_id) {
            return Err("invalid remote id".into());
        }
        let _guard = self.paired_lock.lock().unwrap();
        let mut all = self.load_paired_remotes();
        all.insert(remote_id.to_owned(), info);
        Self::write_json(&self.client_dir().join("paired.json"), &all, true)
    }
    pub fn remove_paired_remote(&self, remote_id: &str) {
        let _guard = self.paired_lock.lock().unwrap();
        let mut all = self.load_paired_remotes();
        if all.remove(remote_id).is_some() {
            let _ = Self::write_json(&self.client_dir().join("paired.json"), &all, true);
        }
    }

    pub fn load_library_gz(&self, client_id: &str) -> Option<Vec<u8>> {
        use std::io::Read;
        let dir = self.client_cache_dir(client_id)?;
        let f = fs::File::open(dir.join("library.gz")).ok()?;
        let mut buf = Vec::new();
        f.take((super::protocol::MAX_SNAPSHOT_COMPRESSED + 1) as u64)
            .read_to_end(&mut buf)
            .ok()?;
        if buf.len() > super::protocol::MAX_SNAPSHOT_COMPRESSED {
            return None;
        }
        Some(buf)
    }
    pub fn save_library_gz(&self, client_id: &str, bytes: &[u8]) -> Result<(), String> {
        let dir = self
            .client_cache_dir(client_id)
            .ok_or("invalid client id")?;
        Self::atomic_write(&dir.join("library.gz"), bytes, false)
    }
    pub fn load_state(&self, client_id: &str) -> Option<ClientCacheState> {
        let dir = self.client_cache_dir(client_id)?;
        Self::read_json(&dir.join("state.json"))
    }
    pub fn save_state(&self, client_id: &str, state: &ClientCacheState) -> Result<(), String> {
        let dir = self
            .client_cache_dir(client_id)
            .ok_or("invalid client id")?;
        Self::write_json(&dir.join("state.json"), state, false)
    }
    pub fn save_cover(
        &self,
        client_id: &str,
        track_id: TrackId,
        bytes: &[u8],
    ) -> Result<(), String> {
        let path = self
            .cover_path(client_id, track_id)
            .ok_or("invalid client id")?;
        Self::atomic_write(&path, bytes, false)
    }
    pub fn load_cover(&self, client_id: &str, track_id: TrackId) -> Option<Vec<u8>> {
        let path = self.cover_path(client_id, track_id)?;
        fs::read(path).ok()
    }
    pub fn delete_cover(&self, client_id: &str, track_id: TrackId) -> Result<(), String> {
        let path = self
            .cover_path(client_id, track_id)
            .ok_or("invalid client id")?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
    pub fn delete_client_cache(&self, client_id: &str) -> Result<(), String> {
        let dir = self
            .client_cache_dir(client_id)
            .ok_or("invalid client id")?;
        if dir.exists() {
            fs::remove_dir_all(&dir).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store() -> Store {
        let root = std::env::temp_dir().join(format!("snapview-remote-{}", rand::random::<u64>()));
        Store::new(root)
    }

    #[test]
    fn identity_roundtrip_and_cache() {
        let store = temp_store();
        let identity = store.ensure_remote_identity();
        assert!(is_hex_id(&identity.remote_id));
        assert_eq!(store.ensure_remote_identity().remote_id, identity.remote_id);
        let client_id = store.ensure_client_id();
        assert!(is_hex_id(&client_id));
        assert_eq!(store.ensure_client_id(), client_id);

        store.save_library_gz(&client_id, b"gz-bytes").unwrap();
        assert_eq!(store.load_library_gz(&client_id).unwrap(), b"gz-bytes");
        assert!(store.load_library_gz("../escape").is_none());
        assert!(store.save_library_gz("../escape", b"x").is_err());

        let state = ClientCacheState {
            last_seen: 42,
            client_name: "test".into(),
            track_count: 3,
            ..Default::default()
        };
        store.save_state(&client_id, &state).unwrap();
        assert_eq!(store.load_state(&client_id).unwrap().track_count, 3);

        store
            .save_paired_remote(
                &identity.remote_id,
                PairedRemote {
                    name: "remote".into(),
                    token: "tok".into(),
                    last_addr: "127.0.0.1:1".into(),
                    paired_at: 1,
                },
            )
            .unwrap();
        assert!(store.load_paired_remote(&identity.remote_id).is_some());
        store.remove_paired_remote(&identity.remote_id);
        assert!(store.load_paired_remote(&identity.remote_id).is_none());

        store.delete_client_cache(&client_id).unwrap();
        assert!(store.load_library_gz(&client_id).is_none());
        let _ = fs::remove_dir_all(&store.root);
    }
}

#[cfg(test)]
mod extra_tests {
    use super::*;
    use crate::remote::protocol::TrackId;
    use std::path::Path;

    fn temp_store(tag: &str) -> Store {
        let root =
            std::env::temp_dir().join(format!("snapview-remote-{tag}-{}", rand::random::<u64>()));
        Store::new(root)
    }

    #[test]
    fn corrupt_identity_regenerates_and_covers_roundtrip() {
        let store = temp_store("extra");
        let first = store.ensure_remote_identity();
        // Corrupt the identity file: a fresh id must be generated, not a panic.
        let path = store.root.join("remote/identity.json");
        std::fs::write(&path, b"{not json").unwrap();
        let second = store.ensure_remote_identity();
        assert!(is_hex_id(&second.remote_id));
        assert_ne!(first.remote_id, second.remote_id);

        let client_id = store.ensure_client_id();
        let track = TrackId::from_path(Path::new("/music/a.flac"));
        store.save_cover(&client_id, track, b"jpegdata").unwrap();
        assert_eq!(store.load_cover(&client_id, track).unwrap(), b"jpegdata");
        store.delete_cover(&client_id, track).unwrap();
        assert_eq!(store.load_cover(&client_id, track), None);
        // Deleting an already-absent cover is fine; invalid ids are not.
        store.delete_cover(&client_id, track).unwrap();
        assert!(store.delete_cover("../escape", track).is_err());
        // Invalid ids are rejected for state/covers too.
        assert!(
            store
                .save_state("../escape", &ClientCacheState::default())
                .is_err()
        );
        assert!(store.load_cover("../escape", track).is_none());
        assert!(store.delete_client_cache("../escape").is_err());
        assert!(
            store
                .save_paired_remote(
                    "../escape",
                    PairedRemote {
                        name: "x".into(),
                        token: "t".into(),
                        last_addr: "a".into(),
                        paired_at: 0,
                    },
                )
                .is_err()
        );
        let _ = std::fs::remove_dir_all(&store.root);
    }

    #[cfg(unix)]
    #[test]
    fn secret_files_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let store = temp_store("perm");
        let _ = store.ensure_remote_identity();
        let mode = std::fs::metadata(store.root.join("remote/identity.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        let _ = store.ensure_client_id();
        let mode = std::fs::metadata(store.root.join("client/identity.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(&store.root);
    }
}
