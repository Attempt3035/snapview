//! Desktop Serato integration, with a no-op backend for Linux and Android.
pub const SUPPORTED: bool = cfg!(any(target_os = "macos", windows));

/// Chosen locally on the computer running Serato, never by a LAN peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handoff {
    Verified,
    #[cfg(target_os = "macos")]
    SearchOnly,
}

pub fn handoff_mode(cfg: &crate::config::Config) -> Option<Handoff> {
    if !SUPPORTED || !cfg.serato {
        return None;
    }
    #[cfg(target_os = "macos")]
    if cfg.serato_search_only {
        return Some(Handoff::SearchOnly);
    }
    Some(Handoff::Verified)
}

#[cfg(any(target_os = "macos", windows))]
mod desktop;
#[cfg(any(target_os = "macos", windows))]
pub use desktop::{Integration, Snapshot, Watcher, handoff_background};

#[cfg(not(any(target_os = "macos", windows)))]
mod stub {
    use eframe::egui::Context;
    use std::{collections::HashSet, path::PathBuf};

    pub type Outcome = Result<&'static str, String>;

    #[derive(Default)]
    pub struct Integration {
        pub status: Option<Outcome>,
    }
    impl Integration {
        pub fn clear(&mut self) {
            self.status = None;
        }
        pub fn request(
            &mut self,
            _path: Option<PathBuf>,
            _cfg: &crate::config::Config,
            _ctx: &Context,
        ) {
            self.status = Some(Err("Serato integration requires macOS or Windows".into()));
        }
        pub fn refresh(&mut self) {}
    }

    pub fn handoff_background(
        _path: PathBuf,
        _mode: super::Handoff,
        done: impl FnOnce(Result<&'static str, String>) + Send + 'static,
    ) -> std::sync::mpsc::Sender<()> {
        done(Err("Serato integration requires macOS or Windows".into()));
        std::sync::mpsc::channel().0
    }

    #[derive(Clone, Default, PartialEq)]
    pub struct Snapshot {
        pub latest: Option<(PathBuf, i64)>,
        pub played: HashSet<PathBuf>,
    }

    pub struct Watcher {
        pub live: std::sync::Arc<std::sync::Mutex<Option<PathBuf>>>,
        pub latest: Option<(PathBuf, i64)>,
        pub played: HashSet<PathBuf>,
        listeners: std::sync::Arc<std::sync::Mutex<Vec<std::sync::mpsc::Sender<Snapshot>>>>,
    }
    impl Watcher {
        pub fn spawn(_ctx: &Context, _cfg: &crate::config::Config) -> Self {
            Self {
                live: Default::default(),
                latest: None,
                played: Default::default(),
                listeners: Default::default(),
            }
        }
        pub fn subscribe(&self) -> std::sync::mpsc::Receiver<Snapshot> {
            let (tx, rx) = std::sync::mpsc::channel();
            self.listeners.lock().unwrap().push(tx);
            rx
        }
        pub fn refresh(&mut self) -> (bool, bool) {
            (false, false)
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
pub use stub::{Integration, Snapshot, Watcher, handoff_background};
