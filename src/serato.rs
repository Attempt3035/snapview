//! Serato integration is macOS-only (it drives Serato DJ Pro via a bundled
//! Swift bridge). Other platforms get a no-op stub with the same API so the
//! rest of the app (including remote mode) compiles and runs without it.
#[cfg(not(target_os = "macos"))]
use eframe::egui::Context;
#[cfg(not(target_os = "macos"))]
use std::collections::HashSet;
#[cfg(not(target_os = "macos"))]
use std::path::PathBuf;

pub const SUPPORTED: bool = cfg!(target_os = "macos");

#[cfg(target_os = "macos")]
pub use crate::serato_macos::{Integration, Snapshot, Watcher, handoff_background};

#[cfg(not(target_os = "macos"))]
mod stub {
    use super::*;

    pub type Outcome = Result<&'static str, String>;

    #[derive(Default)]
    pub struct Integration {
        pub status: Option<Outcome>,
    }
    impl Integration {
        pub fn clear(&mut self) {
            self.status = None;
        }
        pub fn request(&mut self, _path: Option<PathBuf>, _ctx: &Context) {
            self.status = Some(Err("Serato integration is available on macOS only".into()));
        }
        pub fn refresh(&mut self) {}
    }

    pub fn handoff_background(
        _path: PathBuf,
        done: impl FnOnce(Result<&'static str, String>) + Send + 'static,
    ) {
        done(Err("Serato integration is available on macOS only".into()));
    }

    #[derive(Clone, Default, PartialEq)]
    pub struct Snapshot {
        pub latest: Option<(PathBuf, i64)>,
        pub played: HashSet<PathBuf>,
    }

    pub struct Watcher {
        pub latest: Option<(PathBuf, i64)>,
        pub played: HashSet<PathBuf>,
        listeners: std::sync::Arc<std::sync::Mutex<Vec<std::sync::mpsc::Sender<Snapshot>>>>,
    }
    impl Watcher {
        pub fn spawn(_ctx: &Context) -> Self {
            Self {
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

#[cfg(not(target_os = "macos"))]
pub use stub::{Integration, Snapshot, Watcher, handoff_background};
