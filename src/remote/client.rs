use super::discovery;
use super::protocol::*;
use super::snapshot;
use super::store::{PairedRemote, Store, now_secs};
use crate::library::Library;
use eframe::egui::Context;
use std::collections::HashMap;
use std::io::{Cursor, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct DiscoveredRemote {
    pub remote_id: String,
    pub remote_name: String,
    pub addr: String,
    pub paired: bool,
    pub busy: bool,
}

#[derive(Clone, Debug)]
pub struct FollowerState {
    pub live: Arc<Mutex<Option<PathBuf>>>,
    pub serato: Option<crate::serato::Handoff>,
    pub view: ViewState,
    pub selected: Option<TrackId>,
    pub active: Option<TrackId>,
    pub played: Vec<TrackId>,
}

pub struct ClientPayload {
    pub library: Library,
    pub folder_label: Option<String>,
    pub has_folder: bool,
}

#[allow(clippy::large_enum_variant)]
pub enum ClientCmd {
    Scan,
    Connect {
        addr: String,
        method: AuthMethod,
        payload: Option<ClientPayload>,
        state: FollowerState,
    },
    Disconnect,
    SyncState(FollowerState),
    /// Serato-derived state forwarded from a background thread while no UI
    /// frames are running. `active: None` means "keep the current active"
    /// (the latest deck load was outside this library); `played` is the
    /// full mapped played set.
    SeratoSync {
        active: Option<TrackId>,
        played: Vec<TrackId>,
    },
    Shutdown,
}

pub enum ClientEvent {
    Discovered(Vec<DiscoveredRemote>),
    Connecting,
    Connected { remote_name: String, addr: String },
    AuthFailed { code: String, message: String },
    Reconnecting(String),
    Disconnected(String),
    RemoteSelection(Option<TrackId>),
    RemoteView(ViewState),
    Notice(String),
}

enum ReaderIn {
    Pong(u64),
    Selection(Option<TrackId>, u64),
    View(ViewState, u64),
    CoverRequest(TrackId, u64),
    Gone(u64, Option<String>), // generation, goodbye reason if any
}

struct Stored {
    addr: String,
    remote_id: String,
    token: Option<String>,
    code: Option<String>,
    snapshot: Option<snapshot::SnapshotPayload>,
    has_folder: bool,
    cover_map: Arc<HashMap<TrackId, PathBuf>>,
    state: FollowerState,
    ever_connected: bool,
}

type Events = Sender<ClientEvent>;
fn emit(tx: &Events, ctx: &Option<Context>, ev: ClientEvent) {
    if tx.send(ev).is_ok()
        && let Some(c) = ctx
    {
        c.request_repaint();
    }
}

fn spawn_writer(mut stream: TcpStream, rx: Receiver<OutFrame>) {
    std::thread::spawn(move || {
        let mut last_ping = Instant::now();
        loop {
            if last_ping.elapsed() >= Duration::from_secs(2) {
                if write_out_frame(&mut stream, &OutFrame::Control(Message::Ping)).is_err() {
                    break;
                }
                let _ = stream.flush();
                last_ping = Instant::now();
            }
            match rx.recv_timeout(Duration::from_millis(250)) {
                Ok(frame) => {
                    let is_goodbye = matches!(frame, OutFrame::Control(Message::Goodbye { .. }));
                    match write_out_frame(&mut stream, &frame) {
                        Ok(()) => {
                            let _ = stream.flush();
                            if is_goodbye {
                                // Deliver Goodbye reliably, then close: the
                                // peer sees a terminal goodbye, not a bare EOF
                                // it would try to auto-reconnect from.
                                let _ = stream.shutdown(Shutdown::Both);
                                break;
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                            continue;
                        }
                        Err(_) => break,
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        let _ = stream.shutdown(Shutdown::Both);
    });
}

fn spawn_reader(
    mut stream: TcpStream,
    generation: u64,
    tx: Sender<ReaderIn>,
    ev: Events,
    ctx: Option<Context>,
) {
    std::thread::spawn(move || {
        let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
        let mut last_activity = Instant::now();
        loop {
            let frame = match read_frame_max(&mut stream, MAX_ANY_FRAME, Duration::from_secs(30)) {
                Ok(Some(f)) => f,
                Ok(None) => {
                    let _ = tx.send(ReaderIn::Gone(generation, None));
                    return;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if last_activity.elapsed() > Duration::from_secs(6) {
                        let _ = tx.send(ReaderIn::Gone(generation, None));
                        return;
                    }
                    continue;
                }
                Err(_) => {
                    let _ = tx.send(ReaderIn::Gone(generation, None));
                    return;
                }
            };
            last_activity = Instant::now();
            let (kind, body) = frame;
            if kind != FRAME_CONTROL {
                continue;
            }
            let msg = match decode_control(&body) {
                Ok(m) => m,
                Err(_) => {
                    let _ = tx.send(ReaderIn::Gone(generation, None));
                    return;
                }
            };
            match msg {
                Message::SetSelection { selected: sel } => {
                    let _ = tx.send(ReaderIn::Selection(sel, generation));
                }
                Message::SetView { view } => {
                    let _ = tx.send(ReaderIn::View(view, generation));
                }
                Message::CoverRequest { track_id } => {
                    let _ = tx.send(ReaderIn::CoverRequest(track_id, generation));
                }
                Message::Ping => {
                    let _ = tx.send(ReaderIn::Pong(generation));
                }
                Message::Pong => {}
                Message::Goodbye { reason } => {
                    let _ = tx.send(ReaderIn::Gone(generation, Some(reason)));
                    return;
                }
                Message::Notice { message } => {
                    emit(&ev, &ctx, ClientEvent::Notice(message));
                }
                _ => {}
            }
        }
    });
}

enum AttemptError {
    Auth { code: String, message: String },
    Transport(String),
}

struct AttemptSuccess {
    lan_party: bool,
    remote_id: String,
    remote_name: String,
    token: Option<String>,
    writer: mpsc::SyncSender<OutFrame>,
}

struct AttemptDone {
    generation: u64,
    addr: String,
    snapshot: Option<snapshot::SnapshotPayload>,
    result: Result<AttemptSuccess, AttemptError>,
}

struct CoverGuard(Arc<AtomicUsize>);
impl Drop for CoverGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Run snapshot building + the auth handshake on a separate thread so the
/// client worker stays responsive: Disconnect/Shutdown can cancel an
/// in-flight attempt by invalidating its generation.
fn encode_cover(path: &Path) -> Option<Vec<u8>> {
    let rgba = crate::library::cover(path)?;
    let img = image::RgbaImage::from_raw(256, 256, rgba)?;
    let mut out = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(Cursor::new(&mut out), 80);
    encoder.encode_image(&img).ok()?;
    Some(out)
}

fn cover_sync_frame(track_id: TrackId, path: &Path) -> OutFrame {
    match encode_cover(path) {
        Some(bytes) if !bytes.is_empty() && bytes.len() <= MAX_COVER => OutFrame::Cover {
            header: CoverHeader {
                track_id,
                present: true,
            },
            bytes,
        },
        _ => OutFrame::Cover {
            header: CoverHeader {
                track_id,
                present: false,
            },
            bytes: Vec::new(),
        },
    }
}

/// Re-check every cover in the library on each connection and push the
/// current result to the remote right away (backpressured by the bounded
/// writer queue), instead of waiting for tracks to scroll into view.
/// Tracks whose art no longer decodes are reported absent explicitly so
/// the remote can purge any stale cached cover. Cancelled when the
/// generation counter moves on.
fn spawn_cover_sync(
    writer: mpsc::SyncSender<OutFrame>,
    cover_map: Arc<HashMap<TrackId, PathBuf>>,
    gen_counter: Arc<AtomicU64>,
    generation: u64,
) {
    gen_counter.store(generation, Ordering::SeqCst);
    std::thread::spawn(move || {
        let mut tracks: Vec<(&TrackId, &PathBuf)> = cover_map.iter().collect();
        tracks.sort_by_key(|(id, _)| id.to_hex());
        for (id, path) in tracks {
            if gen_counter.load(Ordering::SeqCst) != generation {
                return;
            }
            if writer.send(cover_sync_frame(*id, path)).is_err() {
                return;
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn spawn_attempt(
    store: Store,
    client_id: String,
    client_name: String,
    addr: String,
    method: AuthMethod,
    payload: Option<ClientPayload>,
    generation: u64,
    reader_tx: Sender<ReaderIn>,
    ev: Events,
    ctx: Option<Context>,
    attempt_tx: Sender<AttemptDone>,
) {
    std::thread::spawn(move || {
        let snapshot = payload.as_ref().and_then(|p| {
            if p.has_folder {
                snapshot::build_snapshot(&p.library, p.folder_label.clone()).ok()
            } else {
                None
            }
        });
        let result = attempt_connect(
            &store,
            &client_id,
            &client_name,
            &addr,
            &method,
            generation,
            &reader_tx,
            &ev,
            &ctx,
        );
        let _ = attempt_tx.send(AttemptDone {
            generation,
            addr,
            snapshot,
            result,
        });
    });
}

pub fn spawn_client(
    store: Store,
    ctx: Option<Context>,
) -> (Sender<ClientCmd>, Receiver<ClientEvent>) {
    let (cmd_tx, cmd_rx) = mpsc::channel::<ClientCmd>();
    let (ev_tx, ev_rx) = mpsc::channel::<ClientEvent>();
    let (reader_tx, reader_rx) = mpsc::channel::<ReaderIn>();
    let (attempt_tx, attempt_rx) = mpsc::channel::<AttemptDone>();
    let client_id = store.ensure_client_id();
    let client_name = hostname_or("snapview client");

    std::thread::spawn(move || {
        let mut stored: Option<Stored> = None;
        let mut writer: Option<mpsc::SyncSender<OutFrame>> = None;
        let mut party: Option<Sender<Option<TrackId>>> = None;
        // Dropping this sender cancels a pending search, including waits for focus.
        let mut handoff = None;
        let mut generation: u64 = 0;
        let mut reconnect_at: Option<Instant> = None;
        let mut backoff = Duration::from_secs(1);
        let mut explicit = false;
        let mut in_flight_gen: Option<u64> = None;
        let cover_gen = Arc::new(AtomicU64::new(0));
        let cover_inflight = Arc::new(AtomicUsize::new(0));
        // Background "find this remote again" lookups after failed
        // reconnects (e.g. the remote restarted on a different port).
        let (reloc_tx, reloc_rx) = mpsc::channel::<(String, Option<discovery::RawDiscovery>)>();
        let mut relocating = false;
        let mut last_relocate: Option<Instant> = None;

        // Closure-like attempt as a block via macro-free helper fn below is
        // awkward with captures; inline a function through a struct-free loop:
        // we implement attempts in `attempt_connect` taking explicit args.
        loop {
            // Handle reader events first.
            let mut reader_events = Vec::new();
            while let Ok(r) = reader_rx.try_recv() {
                reader_events.push(r);
            }
            for r in reader_events {
                match r {
                    ReaderIn::Pong(conn_gen) => {
                        if conn_gen == generation
                            && let Some(w) = &writer
                        {
                            let _ = w.send(OutFrame::Control(Message::Pong));
                        }
                    }
                    ReaderIn::Selection(sel, conn_gen) => {
                        if conn_gen == generation && writer.is_some() {
                            drop(handoff.take());
                            if let Some(s) = &mut stored {
                                s.state.selected = sel;
                                if let Some(tx) = &party {
                                    let _ = tx.send(sel);
                                }
                            }
                            // Drive Serato from this worker thread right
                            // away: snapview may be unfocused/occluded (Serato
                            // stays frontmost), so waiting for the next UI
                            // frame would stall the handoff.
                            if let Some(id) = sel
                                && let Some(st) = stored.as_ref()
                                && let Some(mode) = st.state.serato
                                && let Some(path) = st.cover_map.get(&id).cloned()
                            {
                                let ev2 = ev_tx.clone();
                                let ctx2 = ctx.clone();
                                handoff = Some(crate::serato::handoff_background(
                                    path,
                                    mode,
                                    move |res| {
                                        if let Err(e) = res {
                                            emit(
                                                &ev2,
                                                &ctx2,
                                                ClientEvent::Notice(format!(
                                                    "Serato handoff failed: {e}"
                                                )),
                                            );
                                        }
                                    },
                                ));
                            }
                            emit(&ev_tx, &ctx, ClientEvent::RemoteSelection(sel));
                        }
                    }
                    ReaderIn::View(view, conn_gen) => {
                        if conn_gen == generation && writer.is_some() && view.validate().is_ok() {
                            if let Some(s) = &mut stored {
                                s.state.view = view.clone();
                            }
                            emit(&ev_tx, &ctx, ClientEvent::RemoteView(view));
                        }
                    }
                    ReaderIn::CoverRequest(track_id, conn_gen) => {
                        if conn_gen == generation
                            && let (Some(w), Some(s)) = (writer.clone(), stored.as_ref())
                        {
                            if cover_inflight.load(Ordering::SeqCst) >= 4 {
                                let _ = w.send(OutFrame::Cover {
                                    header: CoverHeader {
                                        track_id,
                                        present: false,
                                    },
                                    bytes: Vec::new(),
                                });
                                continue;
                            }
                            cover_inflight.fetch_add(1, Ordering::SeqCst);
                            let map = s.cover_map.clone();
                            let counter = cover_inflight.clone();
                            std::thread::spawn(move || {
                                let _guard = CoverGuard(counter);
                                let bytes = map.get(&track_id).and_then(|p| encode_cover(p));
                                let header = CoverHeader {
                                    track_id,
                                    present: bytes.is_some(),
                                };
                                let _ = w.send(OutFrame::Cover {
                                    header,
                                    bytes: bytes.unwrap_or_default(),
                                });
                            });
                        }
                    }
                    ReaderIn::Gone(conn_gen, reason) => {
                        if conn_gen != generation || writer.is_none() {
                            continue;
                        }
                        drop(handoff.take());
                        writer = None;
                        party = None;
                        cover_gen.fetch_add(1, Ordering::SeqCst);
                        let kicked = matches!(
                            reason.as_deref(),
                            Some("kicked") | Some("stopped") | Some("replaced")
                        );
                        if explicit || kicked {
                            explicit = false;
                            stored = None;
                            reconnect_at = None;
                            emit(
                                &ev_tx,
                                &ctx,
                                ClientEvent::Disconnected(
                                    reason.unwrap_or_else(|| "Disconnected".into()),
                                ),
                            );
                        } else if stored.is_some() {
                            emit(
                                &ev_tx,
                                &ctx,
                                ClientEvent::Reconnecting(format!(
                                    "Reconnecting to {}…",
                                    stored.as_ref().unwrap().addr
                                )),
                            );
                            reconnect_at = Some(Instant::now() + backoff);
                        } else {
                            emit(
                                &ev_tx,
                                &ctx,
                                ClientEvent::Disconnected("Disconnected".into()),
                            );
                        }
                    }
                }
            }

            // Relocation lookups finished (they run on their own threads so
            // the reconnect timer and Disconnect stay responsive).
            while let Ok((want_id, found)) = reloc_rx.try_recv() {
                relocating = false;
                let Some(found) = found else { continue };
                if writer.is_some() {
                    continue;
                }
                let Some(st) = &mut stored else { continue };
                if st.remote_id != want_id || st.remote_id != found.remote_id {
                    continue;
                }
                let new_addr = found.addr.to_string();
                if new_addr != st.addr {
                    st.addr = new_addr.clone();
                    if let Some(mut p) = store.load_paired_remote(&st.remote_id) {
                        p.last_addr = new_addr.clone();
                        p.name = found.remote_name.clone();
                        let _ = store.save_paired_remote(&st.remote_id, p);
                    }
                    backoff = Duration::from_secs(1);
                    reconnect_at = Some(Instant::now());
                    emit(
                        &ev_tx,
                        &ctx,
                        ClientEvent::Reconnecting(format!(
                            "Found {} at {new_addr}; reconnecting…",
                            found.remote_name
                        )),
                    );
                }
            }

            // Finished connect attempts (run on their own threads).
            while let Ok(done) = attempt_rx.try_recv() {
                if in_flight_gen == Some(done.generation) {
                    in_flight_gen = None;
                }
                if done.generation != generation {
                    // Cancelled/superseded attempt: dropping the writer (if
                    // any) closes its socket via the writer thread.
                    continue;
                }
                match done.result {
                    Ok(success) => {
                        backoff = Duration::from_secs(1);
                        reconnect_at = None;
                        relocating = false;
                        last_relocate = None;
                        let remote_id = success.remote_id;
                        let remote_name = success.remote_name;
                        let new_token = success.token;
                        writer = Some(success.writer);
                        if let Some(st) = &mut stored {
                            st.remote_id = remote_id;
                            st.addr = done.addr.clone();
                            st.ever_connected = true;
                            if new_token.is_some() {
                                st.token = new_token.clone();
                                st.code = None;
                            }
                            if done.snapshot.is_some() {
                                st.snapshot = done.snapshot;
                            }
                            send_initial(st, writer.as_ref().unwrap());
                            if success.lan_party {
                                party = Some(crate::party::forward(
                                    st.cover_map.clone(),
                                    st.state.live.clone(),
                                    st.state.selected,
                                    writer.as_ref().unwrap().clone(),
                                ));
                            }
                            if st.state.view.prefs.art {
                                spawn_cover_sync(
                                    writer.as_ref().unwrap().clone(),
                                    st.cover_map.clone(),
                                    cover_gen.clone(),
                                    generation,
                                );
                            }
                        }
                        emit(
                            &ev_tx,
                            &ctx,
                            ClientEvent::Connected {
                                remote_name,
                                addr: done.addr.clone(),
                            },
                        );
                    }
                    Err(AttemptError::Auth { code, message }) => {
                        stored = None;
                        emit(&ev_tx, &ctx, ClientEvent::AuthFailed { code, message });
                    }
                    Err(AttemptError::Transport(msg)) => {
                        if stored.as_ref().is_some_and(|st| st.ever_connected) {
                            emit(&ev_tx, &ctx, ClientEvent::Reconnecting(msg));
                            backoff = (backoff * 2).min(Duration::from_secs(3));
                            if backoff < Duration::from_secs(1) {
                                backoff = Duration::from_secs(1);
                            }
                            reconnect_at = Some(Instant::now() + backoff);
                            // The remote may have restarted on another port
                            // or address; look it up by its stable id and
                            // retry there. Throttled so an offline remote is
                            // not scanned constantly.
                            let due =
                                last_relocate.is_none_or(|t| t.elapsed() > Duration::from_secs(8));
                            if !relocating
                                && due
                                && let Some(st) = stored.as_ref()
                                && !st.remote_id.is_empty()
                            {
                                relocating = true;
                                last_relocate = Some(Instant::now());
                                let cid = client_id.clone();
                                let rid = st.remote_id.clone();
                                let hint = st.addr.clone();
                                let rtx = reloc_tx.clone();
                                std::thread::spawn(move || {
                                    let found = discovery::find_remote(
                                        &cid,
                                        &rid,
                                        &hint,
                                        Duration::from_millis(1500),
                                    );
                                    let _ = rtx.send((rid, found));
                                });
                            }
                        } else {
                            stored = None;
                            emit(
                                &ev_tx,
                                &ctx,
                                ClientEvent::AuthFailed {
                                    code: "Unreachable".into(),
                                    message: format!(
                                        "Could not reach remote: {msg}. Check that \"Use as remote\" is running there and that the address is current."
                                    ),
                                },
                            );
                        }
                    }
                }
            }

            // Reconnect attempt when due.
            if writer.is_none()
                && in_flight_gen.is_none()
                && reconnect_at.is_some_and(|t| Instant::now() >= t)
                && let Some(current) = stored.as_ref()
            {
                reconnect_at = None;
                let addr = current.addr.clone();
                let method = current
                    .token
                    .clone()
                    .map(AuthMethod::Token)
                    .or_else(|| current.code.clone().map(AuthMethod::Code));
                if let Some(method) = method {
                    generation += 1;
                    in_flight_gen = Some(generation);
                    spawn_attempt(
                        store.clone(),
                        client_id.clone(),
                        client_name.clone(),
                        addr,
                        method,
                        None,
                        generation,
                        reader_tx.clone(),
                        ev_tx.clone(),
                        ctx.clone(),
                        attempt_tx.clone(),
                    );
                }
            }

            let wait = match reconnect_at {
                Some(t) if writer.is_none() => t
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(250)),
                _ => Duration::from_millis(100),
            };
            let cmd = match cmd_rx.recv_timeout(wait) {
                Ok(c) => Some(c),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            let Some(cmd) = cmd else { continue };
            match cmd {
                ClientCmd::Scan => {
                    let store2 = store.clone();
                    let ev2 = ev_tx.clone();
                    let ctx2 = ctx.clone();
                    let cid = client_id.clone();
                    std::thread::spawn(move || {
                        let raws = discovery::scan(&cid, Duration::from_millis(1800));
                        let mut paired = store2.load_paired_remotes();
                        // Keep saved pairings pointing at the address the
                        // remote currently advertises (its control port can
                        // change after a restart).
                        for r in &raws {
                            let addr = r.addr.to_string();
                            if let Some(p) = paired.get_mut(&r.remote_id)
                                && p.last_addr != addr
                            {
                                p.last_addr = addr.clone();
                                p.name = r.remote_name.clone();
                                let _ = store2.save_paired_remote(&r.remote_id, p.clone());
                            }
                        }
                        let list: Vec<DiscoveredRemote> = raws
                            .into_iter()
                            .map(|r| DiscoveredRemote {
                                paired: paired.contains_key(&r.remote_id),
                                addr: r.addr.to_string(),
                                remote_id: r.remote_id,
                                remote_name: r.remote_name,
                                busy: r.busy,
                            })
                            .collect();
                        emit(&ev2, &ctx2, ClientEvent::Discovered(list));
                    });
                }
                ClientCmd::Connect {
                    addr,
                    method,
                    payload,
                    state,
                } => {
                    explicit = false;
                    // Drop any existing connection.
                    party = None;
                    drop(handoff.take());
                    if let Some(w) = writer.take() {
                        let _ = w.send(OutFrame::Control(Message::Goodbye {
                            reason: "replaced".into(),
                        }));
                    }
                    generation += 1; // invalidate old reader events and attempts
                    let (cover_map, has_folder) = match &payload {
                        Some(p) if p.has_folder => {
                            let map: HashMap<TrackId, PathBuf> = p
                                .library
                                .tracks
                                .iter()
                                .filter(|t| !t.path.as_os_str().is_empty())
                                .map(|t| (t.id, t.path.clone()))
                                .collect();
                            (Arc::new(map), true)
                        }
                        _ => (Arc::new(HashMap::new()), false),
                    };
                    let (token, code) = match &method {
                        AuthMethod::Token(t) => (Some(t.clone()), None),
                        AuthMethod::Code(c) => (None, Some(c.clone())),
                    };
                    stored = Some(Stored {
                        addr: addr.clone(),
                        remote_id: String::new(),
                        token,
                        code,
                        snapshot: None,
                        has_folder,
                        cover_map,
                        state,
                        ever_connected: false,
                    });
                    emit(&ev_tx, &ctx, ClientEvent::Connecting);
                    in_flight_gen = Some(generation);
                    spawn_attempt(
                        store.clone(),
                        client_id.clone(),
                        client_name.clone(),
                        addr,
                        method,
                        payload,
                        generation,
                        reader_tx.clone(),
                        ev_tx.clone(),
                        ctx.clone(),
                        attempt_tx.clone(),
                    );
                }
                ClientCmd::Disconnect => {
                    party = None;
                    drop(handoff.take());
                    explicit = true;
                    cover_gen.fetch_add(1, Ordering::SeqCst);
                    if let Some(w) = writer.take() {
                        let _ = w.send(OutFrame::Control(Message::Goodbye {
                            reason: "client disconnected".into(),
                        }));
                    }
                    stored = None;
                    reconnect_at = None;
                    in_flight_gen = None;
                    generation += 1;
                    emit(
                        &ev_tx,
                        &ctx,
                        ClientEvent::Disconnected("Disconnected".into()),
                    );
                }
                ClientCmd::SyncState(state) => {
                    if stored
                        .as_ref()
                        .is_some_and(|s| s.state.serato != state.serato)
                    {
                        drop(handoff.take());
                    }
                    if let Some(s) = &mut stored {
                        s.state = state.clone();
                    }
                    if let Some(w) = &writer {
                        let _ = w.send(OutFrame::Control(Message::SeratoState {
                            active: state.active,
                            played: state.played.clone(),
                        }));
                    }
                }
                ClientCmd::SeratoSync { active, played } => {
                    // Background path: update only the Serato-derived
                    // fields, leaving the remote-owned view/selection in
                    // `stored.state` untouched. `active: None` keeps the
                    // current active track.
                    if let Some(s) = &mut stored {
                        if let Some(active) = active {
                            s.state.active = Some(active);
                        }
                        s.state.played = played.clone();
                    }
                    if let Some(w) = &writer {
                        let current = stored.as_ref().and_then(|s| s.state.active).or(active);
                        let _ = w.send(OutFrame::Control(Message::SeratoState {
                            active: current,
                            played,
                        }));
                    }
                }
                ClientCmd::Shutdown => {
                    if let Some(w) = writer.take() {
                        let _ = w.send(OutFrame::Control(Message::Goodbye {
                            reason: "client disconnected".into(),
                        }));
                    }
                    break;
                }
            }
        }
    });
    (cmd_tx, ev_rx)
}

fn send_initial(stored: &Stored, writer: &mpsc::SyncSender<OutFrame>) {
    let _ = writer.send(OutFrame::Control(Message::ClientState {
        view: stored.state.view.clone(),
        selected: stored.state.selected,
        active: stored.state.active,
        played: stored.state.played.clone(),
    }));
    if stored.has_folder {
        if let Some(snap) = &stored.snapshot {
            let _ = writer.send(OutFrame::Snapshot {
                header: SnapshotHeader {
                    fingerprint: snap.fingerprint.clone(),
                    uncompressed_len: snap.uncompressed_len,
                    track_count: snap.track_count,
                },
                gz: snap.gz.clone(),
            });
        } else {
            let _ = writer.send(OutFrame::Control(Message::NoLibrary));
        }
    } else {
        let _ = writer.send(OutFrame::Control(Message::NoLibrary));
    }
}

#[allow(clippy::too_many_arguments)]
fn attempt_connect(
    store: &Store,
    client_id: &str,
    client_name: &str,
    addr: &str,
    method: &AuthMethod,
    generation: u64,
    reader_tx: &Sender<ReaderIn>,
    ev: &Events,
    ctx: &Option<Context>,
) -> Result<AttemptSuccess, AttemptError> {
    let socket_addr = addr
        .to_socket_addrs()
        .map_err(|e| AttemptError::Transport(e.to_string()))?
        .next()
        .ok_or_else(|| AttemptError::Transport("bad address".into()))?;
    let mut stream = TcpStream::connect_timeout(&socket_addr, Duration::from_secs(5))
        .map_err(|e| AttemptError::Transport(e.to_string()))?;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    write_out_frame(
        &mut stream,
        &OutFrame::Control(Message::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_id: client_id.to_owned(),
            client_name: client_name.to_owned(),
        }),
    )
    .map_err(|e| AttemptError::Transport(e.to_string()))?;
    write_out_frame(
        &mut stream,
        &OutFrame::Control(Message::Authenticate {
            method: method.clone(),
        }),
    )
    .map_err(|e| AttemptError::Transport(e.to_string()))?;
    let _ = stream.flush();
    let (kind, body) = read_frame_max(&mut stream, MAX_PREAUTH_FRAME, Duration::from_secs(10))
        .map_err(|e| AttemptError::Transport(e.to_string()))?
        .ok_or_else(|| AttemptError::Transport("remote closed connection".into()))?;
    if kind != FRAME_CONTROL {
        return Err(AttemptError::Transport("unexpected frame".into()));
    }
    let msg = decode_control(&body).map_err(|e| AttemptError::Transport(e.to_string()))?;
    let (remote_id, remote_name, token, lan_party) = match msg {
        Message::AuthOk {
            remote_id,
            remote_name,
            token,
            lan_party,
        } => (remote_id, remote_name, token, lan_party),
        Message::AuthErr { code, message } => {
            if code == AuthErrorCode::NotPaired {
                // The remote forgot this client (or rotated its token): drop
                // the saved pairing for this address so the UI prompts for a
                // fresh pairing code instead of retrying a dead token.
                for (remote_id, paired) in store.load_paired_remotes() {
                    if paired.last_addr == addr {
                        store.remove_paired_remote(&remote_id);
                    }
                }
            }
            return Err(AttemptError::Auth {
                code: code.as_str().to_owned(),
                message,
            });
        }
        _ => return Err(AttemptError::Transport("unexpected reply".into())),
    };
    if let Some(tok) = &token {
        let _ = store.save_paired_remote(
            &remote_id,
            PairedRemote {
                name: remote_name.clone(),
                token: tok.clone(),
                last_addr: addr.to_owned(),
                paired_at: now_secs(),
            },
        );
    } else {
        // Refresh last_addr for token reconnects.
        if let Some(mut p) = store.load_paired_remote(&remote_id) {
            p.last_addr = addr.to_owned();
            p.name = remote_name.clone();
            let _ = store.save_paired_remote(&remote_id, p);
        }
    }
    let writer_stream = stream
        .try_clone()
        .map_err(|e| AttemptError::Transport(e.to_string()))?;
    let (wtx, wrx) = mpsc::sync_channel::<OutFrame>(256);
    spawn_writer(writer_stream, wrx);
    spawn_reader(
        stream,
        generation,
        reader_tx.clone(),
        ev.clone(),
        ctx.clone(),
    );
    Ok(AttemptSuccess {
        lan_party,
        remote_id,
        remote_name,
        token,
        writer: wtx,
    })
}

// Keep Mutex import used on all platforms.
#[allow(dead_code)]
fn _unused(_: &Mutex<()>) {}
