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
pub use crate::serato_macos::{Integration, Watcher, handoff_background};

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

    pub struct Watcher {
        pub latest: Option<(PathBuf, i64)>,
        pub played: HashSet<PathBuf>,
    }
    impl Watcher {
        pub fn spawn(_ctx: &Context) -> Self {
            Self {
                latest: None,
                played: Default::default(),
            }
        }
        pub fn refresh(&mut self) -> (bool, bool) {
            (false, false)
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub use stub::{Integration, Watcher, handoff_background};
