mod art;
mod canvas;
mod config;
mod graph;
#[cfg(target_os = "android")]
mod immersive;
mod library;
mod music;
mod party;
mod remote;
mod serato;
mod settings;

use config::Config;
use eframe::egui::*;
use library::Library;
use music::Weights;
use remote::protocol::{TrackId, ViewPrefs, ViewState};
use remote::{RemoteController, RemoteEvent};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

const BG: Color32 = Color32::from_rgb(17, 19, 22);
const PANEL: Color32 = Color32::from_rgb(26, 29, 34);
const ACCENT: Color32 = Color32::from_rgb(80, 168, 255);
const MUTED: Color32 = Color32::from_rgb(168, 178, 192);
const TEXT: Color32 = Color32::from_rgb(243, 246, 250);
const WARNING: Color32 = Color32::from_rgb(255, 191, 88);

fn mod_key() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘"
    } else {
        "Ctrl+"
    }
}
fn code_display(code: &str) -> String {
    if code.len() == 8 {
        format!("{} {}", &code[..4], &code[4..])
    } else {
        code.to_owned()
    }
}
struct SavedLocal {
    lib: Library,
    weights: Weights,
    prefs: ViewPrefs,
    active: usize,
    selected: Option<usize>,
    played: HashSet<TrackId>,
    serato: bool,
    weight_error: Option<String>,
}

/// Control messages for the background Serato→remote forwarder. It runs on
/// its own thread because egui frames may not run at all while Serato stays
/// frontmost and snapview is unfocused/occluded.
enum SeratoSyncMsg {
    Follow {
        client: mpsc::Sender<remote::client::ClientCmd>,
        library: Arc<HashMap<PathBuf, TrackId>>,
        latest: Option<(PathBuf, i64)>,
        played: HashSet<PathBuf>,
    },
    Unfollow,
}

/// Map a Serato snapshot onto library tracks. Returns the mapped active
/// track (`None` when the latest deck load is outside the library, meaning
/// "keep current active"), the mapped played set, and whether either
/// Serato-derived signal changed since `last`.
fn serato_sync_from_snapshot(
    snapshot: &serato::Snapshot,
    last_latest: &Option<(PathBuf, i64)>,
    last_played: &HashSet<PathBuf>,
    library: &HashMap<PathBuf, TrackId>,
) -> (Option<TrackId>, Vec<TrackId>, bool) {
    let active = snapshot
        .latest
        .as_ref()
        .and_then(|(path, _)| library.get(path).copied());
    let active_changed = snapshot.latest != *last_latest && active.is_some();
    let played_changed = snapshot.played != *last_played;
    let played = snapshot
        .played
        .iter()
        .filter_map(|path| library.get(path).copied())
        .collect();
    (active, played, active_changed || played_changed)
}

fn spawn_serato_sync_forwarder(
    snapshots: mpsc::Receiver<serato::Snapshot>,
    control: mpsc::Receiver<SeratoSyncMsg>,
) {
    std::thread::spawn(move || {
        let mut client: Option<mpsc::Sender<remote::client::ClientCmd>> = None;
        let mut library: Arc<HashMap<PathBuf, TrackId>> = Arc::new(HashMap::new());
        let mut last_latest: Option<(PathBuf, i64)> = None;
        let mut last_played: HashSet<PathBuf> = HashSet::new();
        loop {
            match control.try_recv() {
                Ok(SeratoSyncMsg::Follow {
                    client: tx,
                    library: lib,
                    latest,
                    played,
                }) => {
                    client = Some(tx);
                    library = lib;
                    last_latest = latest;
                    last_played = played;
                }
                Ok(SeratoSyncMsg::Unfollow) => client = None,
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => return,
            }
            match snapshots.recv_timeout(Duration::from_millis(100)) {
                Ok(snapshot) => {
                    let (active, played, changed) =
                        serato_sync_from_snapshot(&snapshot, &last_latest, &last_played, &library);
                    last_latest = snapshot.latest.clone();
                    last_played = snapshot.played.clone();
                    if changed && let Some(tx) = &client {
                        let _ = tx.send(remote::client::ClientCmd::SeratoSync { active, played });
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    });
}

fn run_with_options(mut options: eframe::NativeOptions, root: Option<PathBuf>) -> eframe::Result {
    options.viewport = ViewportBuilder::default()
        .with_inner_size([1360., 860.])
        .with_min_inner_size([820., 520.]);
    options.renderer = eframe::Renderer::Wgpu;
    #[cfg(target_os = "macos")]
    if !objc2::available!(macos = 13.0) || std::env::var_os("SNAPVIEW_OPENGL").is_some() {
        options.renderer = eframe::Renderer::Glow;
    }
    #[cfg(target_os = "android")]
    let activity = options.android_app.clone().expect("NativeActivity");
    eframe::run_native(
        "snapview",
        options,
        Box::new(move |cc| {
            #[cfg(target_os = "android")]
            immersive::install(&cc.egui_ctx, activity);
            Ok(Box::new(App::new(cc, root)))
        }),
    )
}

pub fn run_desktop() -> eframe::Result {
    // The desktop binary target also gets type-checked for Android, where
    // the real entry point is `android_main` below.
    #[cfg(target_os = "android")]
    {
        Ok(())
    }
    #[cfg(not(target_os = "android"))]
    {
        let root = std::env::args_os().nth(1).map(PathBuf::from);
        run_with_options(eframe::NativeOptions::default(), root)
    }
}

/// Android entry point loaded by `NativeActivity` from `libsnapview.so`.
/// Android runs remote-only: no local library scan and no Serato.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub fn android_main(app: android_activity::AndroidApp) {
    config::set_android_data_dir(
        app.internal_data_path()
            .or_else(|| app.external_data_path()),
    );
    // A DJ remote screen must not sleep mid-set.
    app.set_window_flags(
        android_activity::WindowManagerFlags::KEEP_SCREEN_ON
            | android_activity::WindowManagerFlags::FULLSCREEN,
        android_activity::WindowManagerFlags::FORCE_NOT_FULLSCREEN,
    );
    let options = eframe::NativeOptions {
        android_app: Some(app),
        ..Default::default()
    };
    let _ = run_with_options(options, None);
}

#[derive(Default)]
struct Search {
    query: String,
    index: usize,
    open: bool,
}
struct App {
    cfg: Config,
    lib: Library,
    weights: Weights,
    graph: graph::Graph,
    art: art::Art,
    scan: Option<mpsc::Receiver<Library>>,
    /// Active and selected are stable track indices, not node indices,
    /// because hiding played tracks renumbers the graph's nodes.
    active: usize,
    played: HashSet<TrackId>,
    selected: Option<usize>,
    dirty: bool,
    settings: Option<settings::Tab>,
    genres: settings::Table,
    search: Search,
    serato: serato::Integration,
    watcher: serato::Watcher,
    serato_sync: mpsc::Sender<SeratoSyncMsg>,
    error: Option<String>,
    weight_error: Option<String>,
    save_at: Option<Instant>,
    global_ok: bool,
    remote: RemoteController,
    party: party::Party,
    saved_local: Option<SavedLocal>,
    pending_ids: Option<(Option<TrackId>, Option<TrackId>, HashSet<TrackId>)>,
    cover_asked: HashSet<TrackId>,
    last_remote_view: Option<ViewState>,
    remote_folder_label: Option<String>,
    suppress_next_handoff: bool,
    suppress_handoff_id: Option<TrackId>,
    /// Press position of the pointer currently down on the canvas, for
    /// tap-to-select (touch releases carry no hover position).
    tap_press: Option<Pos2>,
}
impl App {
    fn new(cc: &eframe::CreationContext, root: Option<PathBuf>) -> Self {
        let ctx = &cc.egui_ctx;
        ctx.set_theme(Theme::Dark);
        let font_bytes = [
            "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc",
            "/system/fonts/NotoSansCJK-Regular.ttc",
            "/system/fonts/NotoSansCJK-Regular.otf",
        ]
        .iter()
        .find_map(|path| std::fs::read(path).ok());
        if let Some(bytes) = font_bytes {
            let mut fonts = FontDefinitions::default();
            fonts
                .font_data
                .insert("Hiragino".into(), FontData::from_owned(bytes).into());
            fonts
                .families
                .get_mut(&FontFamily::Proportional)
                .unwrap()
                .push("Hiragino".into());
            ctx.set_fonts(fonts);
        }
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        let mut style = (*ctx.global_style()).clone();
        style.visuals = Visuals::dark();
        style.visuals.panel_fill = PANEL;
        style.visuals.window_fill = PANEL;
        style.visuals.extreme_bg_color = BG;
        style.visuals.widgets.noninteractive.fg_stroke.color = TEXT;
        style.visuals.widgets.inactive.bg_fill = Color32::from_rgb(41, 46, 54);
        style.visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(47, 54, 65);
        style.visuals.widgets.inactive.fg_stroke.color = TEXT;
        style.visuals.widgets.inactive.bg_stroke =
            Stroke::new(1_f32, Color32::from_rgb(84, 95, 110));
        style.visuals.selection.bg_fill = Color32::from_rgb(33, 86, 143);
        style.spacing.button_padding = vec2(12., 7.);
        style.spacing.item_spacing = vec2(9., 8.);
        style
            .text_styles
            .insert(TextStyle::Body, FontId::proportional(14.));
        style
            .text_styles
            .insert(TextStyle::Button, FontId::proportional(14.));
        ctx.set_global_style(style);
        let cfg = config::load::<Config>(&config::global());
        let error = cfg.as_ref().err().cloned();
        let cfg = cfg.unwrap_or_default();
        let watcher = serato::Watcher::spawn(ctx, &cfg);
        let (serato_sync_tx, serato_sync_rx) = mpsc::channel();
        // On unsupported platforms the watcher stub never sends.
        spawn_serato_sync_forwarder(watcher.subscribe(), serato_sync_rx);
        let mut app = Self {
            global_ok: error.is_none(),
            error,
            cfg,
            lib: Default::default(),
            weights: Default::default(),
            graph: Default::default(),
            art: art::Art::new(cc.wgpu_render_state.as_ref(), ctx),
            scan: None,
            active: 0,
            played: Default::default(),
            selected: None,
            dirty: true,
            settings: None,
            genres: Default::default(),
            search: Default::default(),
            serato: Default::default(),
            watcher,
            serato_sync: serato_sync_tx,
            weight_error: None,
            save_at: None,
            remote: RemoteController::new(),
            party: party::Party::default(),
            saved_local: None,
            pending_ids: None,
            cover_asked: Default::default(),
            last_remote_view: None,
            remote_folder_label: None,
            suppress_next_handoff: false,
            suppress_handoff_id: None,
            tap_press: None,
        };
        // Android is remote-only: never auto-open a local library folder.
        #[cfg(target_os = "android")]
        {
            app.cfg.folder = None;
        }
        if cfg!(not(target_os = "android"))
            && let Some(folder) = root.or_else(|| app.cfg.folder.clone())
        {
            app.open(folder, ctx);
        }
        #[cfg(target_os = "android")]
        if config::data_dir().join("serving.flag").exists() {
            app.start_serving(ctx);
        }
        app
    }
    fn save_config(&mut self) {
        if !self.global_ok || self.remote.is_serving() {
            return;
        }
        let path = config::global();
        if let Err(e) = std::fs::create_dir_all(path.parent().unwrap())
            .map_err(|e| e.to_string())
            .and_then(|_| config::save(&path, &self.cfg))
        {
            self.error = Some(e);
        }
    }
    fn flush(&mut self) {
        if self.remote.is_serving() {
            if self.save_at.take().is_some() {
                self.persist_serving();
            }
            return;
        }
        if self.save_at.take().is_some()
            && let Some(root) = &self.cfg.folder
            && let Err(e) = config::save(&root.join(".snapview.toml"), &self.weights)
        {
            self.error = Some(e);
        }
    }
    fn selection_editable(&self) -> bool {
        self.remote.is_local() || self.remote.serving_online()
    }
    fn view_editable(&self) -> bool {
        self.remote.is_local() || self.remote.serving_online()
    }
    fn current_ids(&self) -> (Option<TrackId>, Option<TrackId>, HashSet<TrackId>) {
        let sel = self
            .selected
            .and_then(|i| self.lib.tracks.get(i))
            .map(|t| t.id);
        let act = self.lib.tracks.get(self.active).map(|t| t.id);
        (sel, act, self.played.clone())
    }
    fn apply_ids(
        &mut self,
        selected: Option<TrackId>,
        active: Option<TrackId>,
        played: HashSet<TrackId>,
    ) {
        if !self.lib.tracks.is_empty() {
            self.selected = selected.and_then(|id| self.lib.index_of(id));
            if let Some(a) = active.and_then(|id| self.lib.index_of(id)) {
                self.active = a;
            } else if self.active >= self.lib.tracks.len() {
                self.active = 0;
            }
        } else {
            self.selected = None;
            self.active = 0;
        }
        self.played = played
            .into_iter()
            .filter(|id| self.lib.index_of(*id).is_some())
            .collect();
    }
    fn consume_pending_if_known(&mut self) {
        let Some((sel, act, played)) = self.pending_ids.clone() else {
            return;
        };
        if self.lib.tracks.is_empty() {
            return;
        }
        let known = sel.is_none_or(|id| self.lib.index_of(id).is_some())
            && act.is_none_or(|id| self.lib.index_of(id).is_some())
            && played.iter().all(|id| self.lib.index_of(*id).is_some());
        if known {
            self.pending_ids = None;
            self.apply_ids(sel, act, played);
        }
        // Otherwise keep pending for the incoming fresh snapshot; the
        // LibraryReady handler consumes it unconditionally (filtering).
    }
    fn apply_view_session(&mut self, view: &ViewState) {
        let old_size = self.cfg.size;
        view.prefs.apply_to(&mut self.cfg);
        self.weights = view.weights.clone();
        if old_size != self.cfg.size {
            self.graph.height = 0.;
        }
        self.dirty = true;
        self.last_remote_view = Some(view.clone());
    }
    fn after_selection_changed(&mut self) {
        if self.remote.serving_online() {
            let (sel, active, played) = self.current_ids();
            self.remote.send_selection(sel);
            self.remote.persist_serving(remote::server::SessionPersist {
                view: ViewState::from_app(&self.cfg, &self.weights),
                selected: sel,
                active,
                played: played.into_iter().collect(),
            });
        }
    }
    fn sync_serving_view(&mut self) {
        if !self.remote.is_serving() {
            return;
        }
        let view = ViewState::from_app(&self.cfg, &self.weights);
        if self.last_remote_view.as_ref() != Some(&view) {
            self.last_remote_view = Some(view.clone());
            self.remote.send_view(view);
            self.persist_serving();
        }
    }
    fn persist_serving(&mut self) {
        if !self.remote.is_serving() {
            return;
        }
        let (sel, active, played) = self.current_ids();
        self.remote.persist_serving(remote::server::SessionPersist {
            view: ViewState::from_app(&self.cfg, &self.weights),
            selected: sel,
            active,
            played: played.into_iter().collect(),
        });
    }
    fn request_remote_cover(&mut self, id: TrackId) {
        if self.art.knows(id) || self.cover_asked.contains(&id) {
            return;
        }
        self.cover_asked.insert(id);
        if let Some(cid) = self.remote.active_client_id()
            && let Some(bytes) = self.remote.store.load_cover(&cid, id)
        {
            self.art.enqueue_jpeg(id, bytes);
            return;
        }
        self.art.mark_pending(id);
        if self.remote.serving_online() {
            self.remote.request_cover(id);
        }
    }
    fn follower_state(&self) -> remote::client::FollowerState {
        let (sel, active, played) = self.current_ids();
        remote::client::FollowerState {
            live: self.watcher.live.clone(),
            serato: serato::handoff_mode(&self.cfg),
            view: ViewState::from_app(&self.cfg, &self.weights),
            selected: sel,
            active,
            played: played.into_iter().collect(),
        }
    }
    fn push_follower_state(&mut self) {
        if self.remote.is_following() || self.remote.is_connecting() {
            let state = self.follower_state();
            self.remote.sync_follower(state);
        }
    }
    /// Point the background Serato forwarder at the client worker so deck
    /// loads and played changes reach the remote even when no UI frames run.
    fn follow_serato_in_background(&self) {
        if let Some(client) = self.remote.client_sender() {
            let library = Arc::new(
                self.lib
                    .tracks
                    .iter()
                    .map(|t| (t.path.clone(), t.id))
                    .collect::<HashMap<_, _>>(),
            );
            let _ = self.serato_sync.send(SeratoSyncMsg::Follow {
                client,
                library,
                latest: self.watcher.latest.clone(),
                played: self.watcher.played.clone(),
            });
        }
    }
    fn unfollow_serato_in_background(&self) {
        let _ = self.serato_sync.send(SeratoSyncMsg::Unfollow);
    }
    fn start_serving(&mut self, ctx: &Context) {
        if !self.remote.is_local() || self.scan.is_some() {
            if self.scan.is_some() {
                self.error = Some("Wait for the library scan to finish first".into());
            }
            return;
        }
        self.flush();
        self.party = Default::default();
        self.saved_local = Some(SavedLocal {
            lib: std::mem::take(&mut self.lib),
            weights: std::mem::take(&mut self.weights),
            prefs: ViewPrefs::from_config(&self.cfg),
            active: self.active,
            selected: self.selected.take(),
            played: std::mem::take(&mut self.played),
            serato: self.cfg.serato,
            weight_error: self.weight_error.take(),
        });
        self.serato.clear();
        self.unfollow_serato_in_background();
        self.search = Default::default();
        self.art.clear();
        self.cover_asked.clear();
        self.pending_ids = None;
        self.remote_folder_label = None;
        self.last_remote_view = None;
        self.genres = Default::default();
        self.active = 0;
        self.dirty = true;
        self.remote.start_serving(ctx);
        #[cfg(target_os = "android")]
        {
            let _ = std::fs::create_dir_all(config::data_dir());
            let _ = std::fs::write(config::data_dir().join("serving.flag"), b"1");
        }
    }
    fn stop_serving(&mut self) {
        self.party = Default::default();
        #[cfg(target_os = "android")]
        {
            let _ = std::fs::remove_file(config::data_dir().join("serving.flag"));
        }
        self.persist_serving();
        self.remote.stop_serving();
        self.art.clear();
        self.cover_asked.clear();
        self.pending_ids = None;
        self.remote_folder_label = None;
        self.last_remote_view = None;
        self.search = Default::default();
        if let Some(saved) = self.saved_local.take() {
            self.lib = saved.lib;
            self.weights = saved.weights;
            saved.prefs.apply_to(&mut self.cfg);
            self.active = if self.lib.tracks.is_empty() {
                0
            } else {
                saved.active.min(self.lib.tracks.len() - 1)
            };
            self.selected = saved.selected.filter(|i| *i < self.lib.tracks.len());
            self.played = saved.played;
            self.cfg.serato = saved.serato;
            self.weight_error = saved.weight_error;
            // Re-derive played/active from the live watcher, which kept
            // polling (read-only) while serving.
            let watched: HashSet<TrackId> = self
                .watcher
                .played
                .iter()
                .filter_map(|path| self.lib.id_of_path(path))
                .collect();
            if !watched.is_empty() || !self.watcher.played.is_empty() {
                self.played = watched;
            }
            if let Some((path, _)) = &self.watcher.latest
                && let Some(i) = self.lib.tracks.iter().position(|t| &t.path == path)
            {
                self.active = i;
            }
        }
        self.suppress_next_handoff = true;
        self.dirty = true;
        self.genres = Default::default();
    }
    fn connect_to_remote(
        &mut self,
        ctx: &Context,
        addr: String,
        method: remote::protocol::AuthMethod,
    ) {
        if cfg!(target_os = "android") {
            return; // Android is remote-only; it never follows.
        }
        if self.scan.is_some() {
            self.remote.connect_error = Some("Wait for the library scan to finish first".into());
            return;
        }
        let payload = self
            .cfg
            .folder
            .as_ref()
            .map(|folder| remote::client::ClientPayload {
                library: self.lib.clone(),
                folder_label: folder.file_name().map(|n| n.to_string_lossy().into_owned()),
                has_folder: true,
            });
        let state = self.follower_state();
        self.serato.clear();
        self.party = Default::default();
        self.remote.connect(ctx, addr, method, payload, state);
        self.follow_serato_in_background();
    }
    fn disconnect_following(&mut self) {
        self.remote.disconnect();
        self.unfollow_serato_in_background();
    }
    fn poll_remote(&mut self) {
        let events = self.remote.poll();
        for ev in events {
            match ev {
                RemoteEvent::Party(packet) => self.party.set_relay(packet),
                RemoteEvent::Attached => {
                    self.party.set_relay(None);
                    self.art.clear();
                    self.cover_asked.clear();
                    self.pending_ids = None;
                }
                RemoteEvent::Detached => {
                    self.party.set_relay(None);
                    self.pending_ids = None;
                }
                RemoteEvent::CachedState { state } => {
                    if let Some(state) = state {
                        if let Some(view) = state.view {
                            self.apply_view_session(&view);
                        }
                        let played: HashSet<TrackId> = state.played.into_iter().collect();
                        self.pending_ids = Some((state.selected, state.active, played));
                        self.consume_pending_if_known();
                    }
                }
                RemoteEvent::ClientStateAdopted {
                    view,
                    selected,
                    active,
                    played,
                } => {
                    self.apply_view_session(&view);
                    let played: HashSet<TrackId> = played.into_iter().collect();
                    self.pending_ids = Some((selected, active, played));
                    self.consume_pending_if_known();
                }
                RemoteEvent::LibraryReady { library } => {
                    let (sel, act, played) = if let Some(p) = self.pending_ids.take() {
                        p
                    } else {
                        self.current_ids()
                    };
                    self.remote_folder_label = library.folder_label.clone();
                    self.lib = library;
                    self.art.clear();
                    self.cover_asked.clear();
                    self.genres = Default::default();
                    self.dirty = true;
                    self.apply_ids(sel, act, played);
                }
                RemoteEvent::SeratoState { active, played } => {
                    if active.is_some_and(|id| self.lib.index_of(id).is_none()) {
                        // Unknown in the current (possibly stale) library:
                        // park it for the incoming snapshot.
                        let (sel, _, _) = self.current_ids();
                        self.pending_ids = Some((sel, active, played.into_iter().collect()));
                        continue;
                    }
                    let new_active = active.and_then(|id| self.lib.index_of(id));
                    let changed = new_active.is_some_and(|i| i != self.active);
                    if changed {
                        self.activate(new_active.unwrap());
                        self.remote.send_selection(None);
                    }
                    self.played = played
                        .into_iter()
                        .filter(|id| self.lib.index_of(*id).is_some())
                        .collect();
                    if self.cfg.hide_played {
                        self.dirty = true;
                    }
                }
                RemoteEvent::CoverReceived { track_id, bytes } => match bytes {
                    Some(b) => self.art.enqueue_jpeg(track_id, b),
                    None => self.art.enqueue_jpeg(track_id, Vec::new()),
                },
                RemoteEvent::NoLibrary => {
                    self.remote.notice = Some("Client has no library loaded".into());
                }
                RemoteEvent::RemoteSelection(sel) => {
                    // The client worker already queued the Serato handoff
                    // for this selection; suppress the App-side duplicate.
                    self.suppress_handoff_id = sel;
                    match sel {
                        None => self.selected = None,
                        Some(id) => {
                            if let Some(i) = self.lib.index_of(id) {
                                self.selected = Some(i);
                            }
                            // Unknown in current library: ignore (a fresh
                            // snapshot/reconnect will reconcile).
                        }
                    }
                }
                RemoteEvent::RemoteView(view) => {
                    if view.validate().is_ok() {
                        self.apply_view_session(&view);
                        self.save_config();
                        self.save_at = Some(Instant::now() + Duration::from_millis(400));
                    }
                }
                RemoteEvent::Connected => {
                    self.serato.clear();
                    self.search.open = false;
                }
                RemoteEvent::WentLocal => {
                    self.flush();
                }
                RemoteEvent::Notice
                | RemoteEvent::ServerStarted
                | RemoteEvent::AuthFailed
                | RemoteEvent::Reconnecting => {}
            }
        }
    }
    fn pick(&mut self, ctx: &Context) {
        if !self.remote.is_local() {
            return;
        }
        // No file picker on Android (remote-only build).
        #[cfg(not(target_os = "android"))]
        if let Some(path) = rfd::FileDialog::new().pick_folder() {
            self.open(path, ctx);
        }
        #[cfg(target_os = "android")]
        let _ = ctx;
    }
    fn open(&mut self, root: PathBuf, ctx: &Context) {
        // Android is remote-only: no local library scan, ever.
        if cfg!(target_os = "android") || !self.remote.is_local() {
            return;
        }
        if !root.is_dir() {
            self.error = Some(format!("Folder unavailable: {}", root.display()));
            return;
        }
        self.flush();
        self.party = Default::default();
        let root = root.canonicalize().unwrap_or(root);
        #[cfg(windows)]
        self.watcher.set_root(&root);
        self.cfg.folder = Some(root.clone());
        self.save_config();
        let weights = config::weights(&root);
        self.weight_error = weights.as_ref().err().cloned();
        self.weights = weights.unwrap_or_default();
        self.genres = Default::default();
        self.search = Default::default();
        self.serato.clear();
        self.lib = Library::default();
        self.graph = Default::default();
        self.selected = None;
        self.dirty = true;
        let (tx, rx) = mpsc::channel();
        self.scan = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(library::scan(&root));
            ctx.request_repaint();
        });
    }
    /// Activation follows deck loads in Serato; played status comes from its
    /// session history rather than snapview's own bookkeeping.
    fn activate(&mut self, track: usize) {
        self.active = track;
        self.selected = None;
        self.dirty = true;
    }
    fn shortcuts(&mut self, ctx: &Context) {
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Comma)) {
            self.settings = if self.settings.is_some() {
                None
            } else {
                Some(settings::Tab::Library)
            };
            self.search.open = false;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::R))
            && cfg!(not(target_os = "android"))
            && self.remote.is_local()
            && self.scan.is_none()
            && let Some(root) = self.cfg.folder.clone()
        {
            self.open(root, ctx);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F))
            && self.selection_editable()
            && !self.lib.tracks.is_empty()
        {
            self.search.open = true;
            self.settings = None;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            if self.search.open {
                self.search.open = false
            } else if self.settings.is_some() {
                self.settings = None
            } else if self.selection_editable() {
                self.selected = None;
                self.after_selection_changed();
            }
        }
        if self.settings.is_some() || self.search.open || self.graph.nodes.is_empty() {
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::Space)) {
            self.graph.focus = self.graph.nodes[self.graph.active_node].target.x;
        }
    }
    fn header(&mut self, root: &mut Ui) {
        Panel::top("header")
            .exact_size(58.)
            .frame(
                Frame::new()
                    .fill(PANEL)
                    .inner_margin(Margin::symmetric(18, 0)),
            )
            .show(root, |ui| {
                ui.horizontal_centered(|ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(25., 26.), Sense::hover());
                    for (i, h) in [8., 17., 25., 13., 7.].into_iter().enumerate() {
                        ui.painter().rect_filled(
                            Rect::from_center_size(
                                pos2(rect.left() + 2. + 5. * i as f32, rect.center().y),
                                vec2(3., h),
                            ),
                            2.,
                            ACCENT,
                        );
                    }
                    ui.label(RichText::new("snapview").size(21.).strong());
                    ui.add_space(10.);
                    ui.separator();
                    ui.add_space(6.);
                    if self.remote.is_serving() {
                        let label = self
                            .remote_folder_label
                            .clone()
                            .unwrap_or_else(|| "Remote library".into());
                        ui.add_sized(
                            [115., 24.],
                            Label::new(RichText::new(label).strong()).truncate(),
                        );
                        if self.scan.is_some() {
                            ui.spinner();
                        } else {
                            ui.colored_label(MUTED, format!("{} tracks", self.lib.tracks.len()));
                        }
                    } else if let Some(root) = &self.cfg.folder {
                        ui.add_sized(
                            [115., 24.],
                            Label::new(
                                RichText::new(
                                    root.file_name().unwrap_or_default().to_string_lossy(),
                                )
                                .strong(),
                            )
                            .truncate(),
                        )
                        .on_hover_text(root.display().to_string());
                        if self.scan.is_some() {
                            ui.spinner();
                        } else {
                            ui.colored_label(MUTED, format!("{} tracks", self.lib.tracks.len()));
                            if !self.lib.excluded.is_empty()
                                && ui
                                    .small_button(
                                        RichText::new(format!(
                                            "{} excluded",
                                            self.lib.excluded.len()
                                        ))
                                        .color(WARNING),
                                    )
                                    .clicked()
                            {
                                self.settings = Some(settings::Tab::Library);
                            }
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Settings").clicked() {
                            self.settings = Some(settings::Tab::Library);
                            self.search.open = false;
                        }
                        // Remote-mode indicator (click opens the Remote tab).
                        let indicator: Option<(String, Color32)> = if self.remote.is_serving() {
                            let s = self.remote.serving.as_ref().unwrap();
                            if s.connected {
                                Some((format!("Remote · {} connected", s.active_name), ACCENT))
                            } else if !self.lib.tracks.is_empty() {
                                Some(("Remote · offline cache".into(), MUTED))
                            } else {
                                Some(("Remote · waiting".into(), WARNING))
                            }
                        } else if self.remote.is_following() {
                            let f = self.remote.following.as_ref().unwrap();
                            match f.status {
                                remote::FollowStatus::Connected => {
                                    Some((format!("Following {}", f.remote_name), ACCENT))
                                }
                                remote::FollowStatus::Reconnecting => {
                                    Some((format!("Reconnecting to {}…", f.remote_name), WARNING))
                                }
                                remote::FollowStatus::Connecting => {
                                    Some((format!("Connecting to {}…", f.remote_name), MUTED))
                                }
                            }
                        } else if self.remote.is_connecting() {
                            Some(("Connecting…".into(), MUTED))
                        } else {
                            None
                        };
                        if let Some((text, color)) = indicator {
                            let resp = ui.add(
                                Label::new(RichText::new(text).color(color).strong())
                                    .truncate()
                                    .sense(Sense::click()),
                            );
                            if resp.clicked() {
                                self.settings = Some(settings::Tab::Remote);
                                self.search.open = false;
                            }
                            resp.on_hover_text("Remote settings");
                        }
                        if ui
                            .add_enabled_ui(self.view_editable(), |ui| {
                                ui.checkbox(&mut self.cfg.art, "Artwork")
                            })
                            .response
                            .changed()
                        {
                            self.save_config();
                            if self.remote.is_serving() {
                                self.persist_serving();
                                self.remote
                                    .send_view(ViewState::from_app(&self.cfg, &self.weights));
                            }
                        }
                        if ui
                            .add_enabled(
                                self.selection_editable() && !self.lib.tracks.is_empty(),
                                Button::new(format!("Search    {}F", mod_key())),
                            )
                            .clicked()
                        {
                            self.search.open = true;
                            self.settings = None;
                        }
                        if serato::SUPPORTED && self.cfg.serato && ui.available_width() > 80. {
                            let (text, color) = match &self.serato.status {
                                None => ("Serato", MUTED),
                                Some(Ok(s)) => (*s, ACCENT),
                                Some(Err(_)) => ("Check Serato", WARNING),
                            };
                            let response = ui.add(
                                Label::new(RichText::new(text).color(color))
                                    .truncate()
                                    .sense(Sense::click()),
                            );
                            if response.clicked() {
                                self.settings = Some(settings::Tab::Serato);
                                self.search.open = false;
                            }
                            response.on_hover_text(
                                self.serato
                                    .status
                                    .as_ref()
                                    .and_then(|s| s.as_ref().err())
                                    .map_or("Serato settings", String::as_str),
                            );
                        }
                    });
                });
            });
    }
    fn footer(&mut self, root: &mut Ui) {
        Panel::bottom("footer")
            .exact_size(68.)
            .frame(
                Frame::new()
                    .fill(PANEL)
                    .inner_margin(Margin::symmetric(20, 0)),
            )
            .show(root, |ui| {
                ui.horizontal_centered(|ui| {
                    let width = if self.selected.is_none() {
                        ui.available_width() - 130.
                    } else {
                        (ui.available_width() - 134.) / 2.
                    };
                    for (i, active) in [(Some(self.active), true), (self.selected, false)] {
                        let Some(i) = i else { continue };
                        let t = &self.lib.tracks[i];
                        let current = &self.lib.tracks[self.active];
                        let node = self
                            .graph
                            .node_for_track(i)
                            .and_then(|n| self.graph.nodes.get(n));
                        let factor = node.map_or(1., |n| n.factor);
                        let tempo = t.bpm * factor;
                        let badge = if factor == 1. {
                            ""
                        } else if factor > 1. {
                            " ×2"
                        } else {
                            " ÷2"
                        };
                        let extra = if active {
                            String::new()
                        } else {
                            let delta = tempo
                                - current.bpm
                                    * self
                                        .graph
                                        .nodes
                                        .get(self.graph.active_node)
                                        .map_or(1., |n| n.factor);
                            let genre = match node {
                                Some(n)
                                    if !n.missing
                                        && !self.graph.nodes[self.graph.active_node].missing =>
                                {
                                    format!("{:.0}% genre", n.sim * 100.)
                                }
                                _ => "Genre N/A".to_owned(),
                            };
                            format!(
                                "   {delta:+.1}   ·   Steps {:+}   ·   {genre}",
                                graph::steps(t.key, current.key)
                            )
                        };
                        ui.allocate_ui_with_layout(
                            vec2(width, 48.),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.set_width(width);
                                ui.spacing_mut().item_spacing.y = 4.;
                                let role = if active { "ACTIVE" } else { "SELECTED" };
                                ui.add(
                                    Label::new(
                                        RichText::new(format!(
                                            "{role}    {}    {tempo} BPM{badge}{extra}",
                                            t.key.label(self.cfg.notation),
                                        ))
                                        .color(if active { ACCENT } else { MUTED })
                                        .size(13.),
                                    )
                                    .truncate(),
                                );
                                let title = RichText::new(format!("{}  —  {}", t.title, t.artist))
                                    .size(16.);
                                ui.add(
                                    Label::new(if self.played.contains(&t.id) {
                                        title.italics().color(Color32::LIGHT_GRAY)
                                    } else {
                                        title
                                    })
                                    .truncate(),
                                );
                            },
                        );
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Recenter").on_hover_text("Space").clicked()
                            && let Some(n) = self.graph.nodes.get(self.graph.active_node)
                        {
                            self.graph.focus = n.target.x;
                        }
                    });
                });
            });
    }
    fn show_search(&mut self, ctx: &Context) {
        let s = &mut self.search;
        let mut open = true;
        let mut jump_out: Option<usize> = None;
        Window::new("Search tracks")
            .anchor(Align2::CENTER_TOP, [0., 80.])
            .resizable(false)
            .collapsible(false)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_width(510.);
                let field = ui.add(
                    TextEdit::singleline(&mut s.query)
                        .hint_text("Track title or artist")
                        .desired_width(f32::INFINITY),
                );
                field.request_focus();
                if field.changed() {
                    s.index = 0;
                }
                let query = s.query.to_lowercase();
                let matches: Vec<_> = self
                    .lib
                    .tracks
                    .iter()
                    .enumerate()
                    .filter(|(i, t)| {
                        format!("{} {}", t.title, t.artist).to_lowercase().contains(&query)
                            // Hidden tracks are not in view, so they cannot be
                            // jumped to either.
                            && !(self.cfg.hide_played
                                && *i != self.active
                                && self.played.contains(&t.id))
                    })
                    .collect();
                if matches.is_empty() {
                    ui.label("No matches");
                    return;
                }
                s.index = s.index.min(matches.len() - 1);
                let mut jump = None;
                if ctx.input(|i| i.key_pressed(Key::ArrowDown)) {
                    s.index = (s.index + 1) % matches.len();
                }
                if ctx.input(|i| i.key_pressed(Key::ArrowUp)) {
                    s.index = (s.index + matches.len() - 1) % matches.len();
                }
                if ctx.input(|i| i.key_pressed(Key::Enter)) {
                    jump = Some(matches[s.index].0);
                }
                let start = s
                    .index
                    .saturating_sub(4)
                    .min(matches.len().saturating_sub(8));
                for (j, &(i, t)) in matches.iter().enumerate().skip(start).take(8) {
                    let label = format!(
                        "{}   ·   {} BPM     {}  —  {}",
                        t.key.label(self.cfg.notation),
                        t.bpm,
                        t.title,
                        t.artist
                    );
                    let label = RichText::new(label);
                    let label = if self.played.contains(&t.id) {
                        label.italics().color(Color32::LIGHT_GRAY)
                    } else {
                        label
                    };
                    if ui
                        .add_sized(
                            [510., 30.],
                            Button::new(label).truncate().selected(j == s.index),
                        )
                        .clicked()
                    {
                        jump = Some(i);
                    }
                }
                ui.colored_label(
                    MUTED,
                    format!(
                        "{} matches    ·    ↑ ↓ navigate    ·    Enter to select",
                        matches.len()
                    ),
                );
                jump_out = jump;
            });
        s.open &= open;
        if let Some(i) = jump_out {
            self.selected = Some(i);
            self.after_selection_changed();
            if let Some(node) = self.graph.node_for_track(i) {
                self.graph.focus = self.graph.nodes[node].target.x;
            }
            self.search.open = false;
            ctx.request_repaint();
        }
    }
}
impl eframe::App for App {
    fn on_exit(&mut self, #[cfg(target_os = "macos")] _gl: Option<&eframe::glow::Context>) {
        self.party = Default::default();
        self.unfollow_serato_in_background();
        self.serato.clear();
        if self.remote.is_serving() {
            self.persist_serving();
            self.remote.stop_serving();
        } else {
            self.remote.shutdown_client();
            self.flush();
        }
    }
    fn ui(&mut self, root: &mut Ui, frame: &mut eframe::Frame) {
        let ctx = &root.ctx().clone();
        let previous = self.selected;
        self.poll_remote();
        if self.remote.is_following() || self.remote.is_connecting() {
            // Keep the frame loop ticking while following so state syncs
            // promptly even when this window is unfocused/occluded.
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        self.serato.refresh();
        let (latest_changed, played_changed) = self.watcher.refresh();
        if self.remote.is_serving() {
            // Remote never uses its local Serato watcher for effective state.
            self.serato.clear();
        } else {
            let mut follower_changed = false;
            if played_changed {
                self.played = self
                    .watcher
                    .played
                    .iter()
                    .filter_map(|p| self.lib.id_of_path(p))
                    .collect();
                if self.cfg.hide_played {
                    self.dirty = true;
                }
                follower_changed = true;
            }
            // Follow the most recent deck load. Tracks outside the chosen
            // folder are ignored quietly.
            if latest_changed
                && let Some((path, _)) = self.watcher.latest.clone()
                && let Some(track) = self.lib.tracks.iter().position(|t| t.path == path)
            {
                self.activate(track);
                follower_changed = true;
            }
            if follower_changed {
                self.push_follower_state();
            }
        }
        if self.remote.is_local()
            && let Some(rx) = &self.scan
        {
            match rx.try_recv() {
                Ok(lib) => {
                    self.scan = None;
                    // Centre wherever Serato's latest deck load left things.
                    self.active = self
                        .watcher
                        .latest
                        .as_ref()
                        .and_then(|(path, _)| lib.tracks.iter().position(|t| t.path == *path))
                        .unwrap_or_else(|| rand::random_range(0..lib.tracks.len().max(1)));
                    self.played = self
                        .watcher
                        .played
                        .iter()
                        .filter_map(|p| lib.id_of_path(p))
                        .collect();
                    self.lib = lib;
                    self.dirty = true;
                    self.art = art::Art::new(frame.wgpu_render_state(), ctx);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.error = Some("Scan failed".into());
                    self.scan = None;
                }
                _ => {}
            }
        }
        if let Some(at) = self.save_at {
            if at <= Instant::now() {
                self.flush()
            } else {
                ctx.request_repaint_after(at.saturating_duration_since(Instant::now()));
            }
        }
        self.shortcuts(ctx);
        self.header(root);
        if let Some(msg) = self.error.clone().or(self.weight_error.clone()) {
            Panel::top("warning").show(root, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(WARNING, msg);
                    if self.error.is_some() && ui.small_button("Dismiss").clicked() {
                        self.error = None;
                    }
                });
            });
        }
        if !self.lib.tracks.is_empty() {
            self.footer(root);
        } else if self.remote.is_local() || self.remote.serving_online() {
            self.party_sidebar(root);
        }
        CentralPanel::default()
            .frame(Frame::new().fill(BG))
            .show(root, |ui| {
                if self.lib.tracks.is_empty() {
                    ui.vertical_centered(|ui| {
                        ui.add_space(ui.available_height() * 0.4);
                        if self.remote.is_serving() {
                            let serving = self.remote.serving.clone().unwrap();
                            if serving.connected {
                                ui.heading("Client connected — waiting for its library…");
                            } else {
                                ui.heading("Waiting for a client to connect");
                            }
                            if !serving.code.is_empty() {
                                ui.add_space(10.);
                                ui.label(RichText::new(code_display(&serving.code)).size(34.).monospace().strong());
                                ui.colored_label(MUTED, "Pairing code — enter it on the other machine");
                            }
                            ui.colored_label(
                                MUTED,
                                "On the machine with Serato and your music, open Settings → Remote → Connect to remote.",
                            );
                        } else if self.remote.is_following() || self.remote.is_connecting() {
                            ui.spinner();
                            ui.heading("Connected to remote");
                            ui.colored_label(MUTED, "This machine has no library loaded.");
                        } else if self.scan.is_some() {
                            ui.spinner();
                            ui.heading("Reading track metadata…");
                        } else if cfg!(target_os = "android") {
                            ui.heading("Snapview Remote");
                            ui.colored_label(
                                MUTED,
                                "Open Settings → Remote → Use as remote, then pair the computer that holds your library and Serato.",
                            );
                            if ui.button("Use as remote").clicked() {
                                self.start_serving(ctx);
                            }
                        } else {
                            ui.heading(if self.cfg.folder.is_some() {
                                "No eligible tracks"
                            } else {
                                "Choose your music library"
                            });
                            ui.colored_label(MUTED, "Tracks need both a BPM and a musical key.");
                            if ui.button("Select folder").clicked() {
                                self.pick(ctx);
                            }
                        }
                    });
                } else {
                    self.canvas(ui, frame.wgpu_render_state());
                }
            });
        if self.search.open && !self.selection_editable() {
            self.search.open = false;
        }
        if self.search.open {
            self.show_search(ctx);
        }
        if self.settings.is_some() {
            self.show_settings(ctx);
        }
        // Capture even the last click before switching to Serato (UI frames
        // may stop while this window is in the background).
        if self.remote.serving_online() {
            self.party.remote(ctx);
        } else {
            self.party.update(
                !cfg!(target_os = "android") && self.remote.is_local() && self.scan.is_none(),
                &self.lib,
                self.selected,
                &self.watcher.live,
                ctx,
            );
        }
        // Hand off only on a new selection. Activation and Escape leave the
        // queue intact; it expires on its own or is replaced by the next pick.
        let selected_id = self
            .selected
            .and_then(|i| self.lib.tracks.get(i))
            .map(|t| t.id);
        let remote_suppressed = selected_id.is_some() && self.suppress_handoff_id == selected_id;
        if remote_suppressed {
            self.suppress_handoff_id = None;
        }
        if self.suppress_next_handoff {
            self.suppress_next_handoff = false;
        } else if !remote_suppressed
            && serato::SUPPORTED
            && !self.remote.is_serving()
            && self.cfg.serato
            && self.selected.is_some_and(|i| Some(i) != previous)
            && let Some(i) = self.selected
        {
            let path = self.lib.tracks[i].path.clone();
            self.serato.request(Some(path), &self.cfg, ctx);
        }
    }
}

#[cfg(test)]
mod serato_sync_tests {
    use super::*;

    fn library() -> HashMap<PathBuf, TrackId> {
        let a = TrackId::from_path(std::path::Path::new("/music/a.flac"));
        let b = TrackId::from_path(std::path::Path::new("/music/b.flac"));
        HashMap::from([
            (PathBuf::from("/music/a.flac"), a),
            (PathBuf::from("/music/b.flac"), b),
        ])
    }

    #[test]
    fn known_latest_and_played_changes_are_reported() {
        let lib = library();
        let a = lib[&PathBuf::from("/music/a.flac")];
        let b = lib[&PathBuf::from("/music/b.flac")];
        let last = serato::Snapshot::default();
        let snapshot = serato::Snapshot {
            latest: Some((PathBuf::from("/music/b.flac"), 10)),
            played: HashSet::from([PathBuf::from("/music/a.flac")]),
        };
        let (active, played, changed) =
            serato_sync_from_snapshot(&snapshot, &last.latest, &last.played, &lib);
        assert!(changed);
        assert_eq!(active, Some(b));
        assert_eq!(played, vec![a]);
    }

    #[test]
    fn outside_latest_keeps_active_but_played_changes_still_flow() {
        let lib = library();
        let a = lib[&PathBuf::from("/music/a.flac")];
        let last = serato::Snapshot {
            latest: Some((PathBuf::from("/music/a.flac"), 1)),
            played: HashSet::new(),
        };
        // Latest load outside the library, played unchanged: no signal,
        // mirroring the UI path which only activates known tracks.
        let outside = serato::Snapshot {
            latest: Some((PathBuf::from("/elsewhere/c.flac"), 2)),
            played: HashSet::new(),
        };
        let (active, _, changed) =
            serato_sync_from_snapshot(&outside, &last.latest, &last.played, &lib);
        assert!(!changed);
        assert_eq!(active, None);

        // Same outside latest, but a played change: report played with
        // active=None ("keep current").
        let played_change = serato::Snapshot {
            latest: outside.latest.clone(),
            played: HashSet::from([PathBuf::from("/music/a.flac")]),
        };
        // In the live forwarder, last_latest has already advanced to the
        // outside load; only the played change fires.
        let (active, played, changed) =
            serato_sync_from_snapshot(&played_change, &outside.latest, &outside.played, &lib);
        assert!(changed);
        assert_eq!(active, None);
        assert_eq!(played, vec![a]);
    }

    #[test]
    fn unchanged_snapshot_is_not_reported() {
        let lib = library();
        let snapshot = serato::Snapshot {
            latest: Some((PathBuf::from("/music/a.flac"), 1)),
            played: HashSet::from([PathBuf::from("/music/a.flac")]),
        };
        let (_, _, changed) =
            serato_sync_from_snapshot(&snapshot, &snapshot.latest, &snapshot.played, &lib);
        assert!(!changed);
    }
}
