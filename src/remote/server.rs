use super::discovery::{DiscoveryResponse, decode_query, encode_response};
use super::protocol::*;
use super::snapshot;
use super::store::{ClientCacheState, PairedClient, Store, now_secs};
use crate::library::Library;
use eframe::egui::Context;
use std::collections::HashSet;
use std::io::Write;
use std::net::{Shutdown, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct ClientInfo {
    pub id: String,
    pub name: String,
    pub connected: bool,
    pub track_count: usize,
    pub last_seen: u64,
}

#[derive(Clone, Debug)]
pub struct SessionPersist {
    pub view: ViewState,
    pub selected: Option<TrackId>,
    pub active: Option<TrackId>,
    pub played: Vec<TrackId>,
}

pub struct InitialCache {
    pub client_id: String,
    pub library: Library,
    pub state: Option<ClientCacheState>,
}

pub enum ServerCmd {
    NewCode,
    DisconnectClient(String),
    ForgetClient(String),
    SetSelection(Option<TrackId>),
    SetView(ViewState),
    RequestCover(TrackId),
    PersistState(SessionPersist),
    Stop,
}

pub enum ServerEvent {
    Started {
        addr: String,
        code: String,
        clients: Vec<ClientInfo>,
        initial: Option<InitialCache>,
    },
    CodeChanged(String),
    ClientsChanged(Vec<ClientInfo>),
    Attached {
        client_id: String,
        client_name: String,
        generation: u64,
        cached_state: Option<ClientCacheState>,
    },
    Detached {
        generation: u64,
    },
    Party {
        generation: u64,
        packet: Option<Vec<u8>>,
    },
    ClientStateAdopted {
        generation: u64,
        view: ViewState,
        selected: Option<TrackId>,
        active: Option<TrackId>,
        played: Vec<TrackId>,
    },
    LibraryReady {
        generation: u64,
        library: Library,
        fingerprint: String,
    },
    SeratoState {
        generation: u64,
        active: Option<TrackId>,
        played: Vec<TrackId>,
    },
    CoverReceived {
        track_id: TrackId,
        bytes: Option<Vec<u8>>,
    },
    NoLibrary {
        generation: u64,
    },
    Notice(String),
    Stopped,
}

struct Active {
    client_id: String,
    generation: u64,
    writer: mpsc::SyncSender<OutFrame>,
}
struct Shared {
    identity: super::store::RemoteIdentity,
    code: String,
    active: Option<Active>,
    generation: u64,
    failures: Vec<Instant>,
    session: Option<SessionPersist>,
    track_count: usize,
    fingerprint: String,
    track_ids: HashSet<TrackId>,
    shutdown: bool,
    control_port: u16,
}

type Events = Sender<ServerEvent>;

fn emit(tx: &Events, ctx: &Option<Context>, ev: ServerEvent) {
    if tx.send(ev).is_ok()
        && let Some(c) = ctx
    {
        c.request_repaint();
    }
}
fn new_code() -> String {
    format!("{:08}", rand::random_range(0..100_000_000))
}

fn still_current(shared: &Arc<Mutex<Shared>>, generation: u64) -> bool {
    shared
        .lock()
        .unwrap()
        .active
        .as_ref()
        .is_some_and(|a| a.generation == generation)
}

fn sanitize_state(mut state: ClientCacheState) -> ClientCacheState {
    if state.view.as_ref().is_some_and(|v| v.validate().is_err()) {
        state.view = None;
    }
    state
}

fn clients_snapshot(shared: &Arc<Mutex<Shared>>) -> (Vec<PairedClient>, Option<String>) {
    let sh = shared.lock().unwrap();
    (
        sh.identity.paired.clone(),
        sh.active.as_ref().map(|a| a.client_id.clone()),
    )
}

fn clients_list(
    store: &Store,
    paired: &[PairedClient],
    active_id: Option<&str>,
) -> Vec<ClientInfo> {
    paired
        .iter()
        .map(|p| {
            let state = store.load_state(&p.id);
            ClientInfo {
                id: p.id.clone(),
                name: p.name.clone(),
                connected: active_id == Some(p.id.as_str()),
                track_count: state.as_ref().map_or(0, |s| s.track_count),
                last_seen: state.map_or(p.paired_at, |s| s.last_seen),
            }
        })
        .collect()
}

fn clients_now(store: &Store, shared: &Arc<Mutex<Shared>>) -> Vec<ClientInfo> {
    let (paired, active_id) = clients_snapshot(shared);
    clients_list(store, &paired, active_id.as_deref())
}

fn save_session_state(store: &Store, shared: &Shared) {
    let Some(client_id) = shared
        .active
        .as_ref()
        .map(|a| a.client_id.clone())
        .or_else(|| shared.identity.last_client_id.clone())
    else {
        return;
    };
    if let Some(session) = &shared.session {
        let client_name = shared
            .identity
            .paired
            .iter()
            .find(|p| p.id == client_id)
            .map(|p| p.name.clone())
            .unwrap_or_default();
        let _ = store.save_state(
            &client_id,
            &ClientCacheState {
                view: Some(session.view.clone()),
                selected: session.selected,
                active: session.active,
                played: session.played.clone(),
                last_seen: now_secs(),
                client_name,
                track_count: shared.track_count,
                fingerprint: shared.fingerprint.clone(),
            },
        );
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
                            // Oversize/invalid frame: stream is still in sync
                            // (nothing was written), so drop just this frame.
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

/// Bind the control listener. A fixed preferred port is retried briefly
/// (a previous remote's accept thread may still be releasing it during a
/// quick stop→start) and then falls back to an ephemeral port so serving
/// still starts if another app holds the preferred port. Discovery and the
/// Remote tab always advertise the actual port.
fn bind_listener(bind_addr: &str) -> std::io::Result<TcpListener> {
    bind_listener_with_retries(bind_addr, 6)
}

fn bind_listener_with_retries(bind_addr: &str, attempts: u32) -> std::io::Result<TcpListener> {
    let mut last_err = None;
    for attempt in 0..attempts.max(1) {
        match TcpListener::bind(bind_addr) {
            Ok(l) => return Ok(l),
            Err(e) => last_err = Some(e),
        }
        if attempt + 1 < attempts {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    let host = bind_addr
        .rsplit_once(':')
        .map(|(h, _)| h)
        .unwrap_or("0.0.0.0");
    TcpListener::bind(format!("{host}:0")).map_err(|_| {
        last_err.unwrap_or_else(|| std::io::Error::other("could not bind control listener"))
    })
}

pub fn spawn_server(
    store: Store,
    bind_addr: &str,
    discovery_port: u16,
    ctx: Option<Context>,
) -> (Sender<ServerCmd>, Receiver<ServerEvent>) {
    let (cmd_tx, cmd_rx) = mpsc::channel::<ServerCmd>();
    let (ev_tx, ev_rx) = mpsc::channel::<ServerEvent>();

    let listener = match bind_listener(bind_addr) {
        Ok(l) => l,
        Err(e) => {
            // Report instead of panicking the UI thread; the caller stays in
            // Serving mode with no listener and the user sees the notice.
            let ev = ev_tx.clone();
            let ctx2 = ctx.clone();
            std::thread::spawn(move || {
                emit(
                    &ev,
                    &ctx2,
                    ServerEvent::Notice(format!("Could not start remote listener: {e}")),
                );
                emit(&ev, &ctx2, ServerEvent::Stopped);
            });
            drop(cmd_rx);
            return (cmd_tx, ev_rx);
        }
    };
    let _ = listener.set_nonblocking(true);
    let control_port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    let addr = listener
        .local_addr()
        .map(|a| a.to_string())
        .unwrap_or_else(|_| bind_addr.to_owned());

    let identity = store.ensure_remote_identity();
    // Preload last client's cache for the offline display.
    let initial = identity.last_client_id.as_ref().and_then(|cid| {
        let gz = store.load_library_gz(cid)?;
        let library = snapshot::decompress_to_library(&gz).ok()?;
        let state = store.load_state(cid).map(sanitize_state);
        Some(InitialCache {
            client_id: cid.clone(),
            library,
            state,
        })
    });
    let initial_track_count = initial
        .as_ref()
        .map(|i| i.library.tracks.len())
        .unwrap_or(0);
    let initial_session = initial.as_ref().and_then(|i| {
        i.state.as_ref().map(|s| SessionPersist {
            view: s.view.clone().unwrap_or_else(|| ViewState {
                prefs: ViewPrefs {
                    notation: crate::music::Notation::Camelot,
                    size: crate::config::Size::Medium,
                    art: true,
                    fold: false,
                    separate_steps: 3,
                    hide_played: false,
                },
                weights: Default::default(),
            }),
            selected: s.selected,
            active: s.active,
            played: s.played.clone(),
        })
    });

    let shared = Arc::new(Mutex::new(Shared {
        identity,
        code: new_code(),
        active: None,
        generation: 0,
        failures: Vec::new(),
        session: initial_session,
        track_count: initial_track_count,
        fingerprint: String::new(),
        track_ids: initial
            .as_ref()
            .map(|i| i.library.tracks.iter().map(|t| t.id).collect())
            .unwrap_or_default(),
        shutdown: false,
        control_port,
    }));

    // UDP discovery responder.
    if discovery_port > 0 {
        // Retry briefly: a previous responder may still hold the port for a
        // few hundred ms after a rapid stop→start.
        let mut bind_result = UdpSocket::bind(("0.0.0.0", discovery_port));
        for _ in 0..5 {
            if bind_result.is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
            bind_result = UdpSocket::bind(("0.0.0.0", discovery_port));
        }
        match bind_result {
            Ok(socket) => {
                let _ = socket.set_read_timeout(Some(Duration::from_millis(500)));
                let shared2 = shared.clone();
                std::thread::spawn(move || {
                    let mut buf = [0u8; 4096];
                    loop {
                        if shared2.lock().unwrap().shutdown {
                            break;
                        }
                        if let Ok((n, from)) = socket.recv_from(&mut buf)
                            && decode_query(&buf[..n]).is_some()
                        {
                            let sh = shared2.lock().unwrap();
                            let resp = DiscoveryResponse {
                                magic: DISCOVERY_MAGIC.into(),
                                version: PROTOCOL_VERSION,
                                remote_id: sh.identity.remote_id.clone(),
                                remote_name: sh.identity.name.clone(),
                                control_port: sh.control_port,
                                busy: sh.active.is_some(),
                            };
                            drop(sh);
                            let _ = socket.send_to(&encode_response(&resp), from);
                        }
                    }
                });
            }
            Err(e) => {
                emit(
                    &ev_tx,
                    &ctx,
                    ServerEvent::Notice(format!(
                        "LAN discovery unavailable (UDP {discovery_port}): {e}. Clients can still connect manually by IP:port."
                    )),
                );
            }
        }
    }

    // TCP accept thread.
    {
        let shared2 = shared.clone();
        let store2 = store.clone();
        let ev2 = ev_tx.clone();
        let ctx2 = ctx.clone();
        let pending = Arc::new(AtomicUsize::new(0));
        std::thread::spawn(move || {
            loop {
                if shared2.lock().unwrap().shutdown {
                    break;
                }
                match listener.accept() {
                    Ok((stream, _)) => {
                        if pending.load(Ordering::SeqCst) >= 8 {
                            // Cap unauthenticated connection threads.
                            drop(stream);
                            continue;
                        }
                        pending.fetch_add(1, Ordering::SeqCst);
                        let _ = stream.set_nodelay(true);
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                        // Accepted sockets inherit the listener's non-blocking
                        // mode on Unix; read timeouts require blocking mode,
                        // otherwise a mid-frame EAGAIN desynchronises framing.
                        let _ = stream.set_nonblocking(false);
                        handle_connection(
                            stream,
                            store2.clone(),
                            shared2.clone(),
                            ev2.clone(),
                            ctx2.clone(),
                            pending.clone(),
                        );
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    Err(_) => {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
            }
        });
    }

    // Command thread.
    {
        let shared2 = shared.clone();
        let store2 = store.clone();
        let ev2 = ev_tx.clone();
        let ctx2 = ctx.clone();
        let initial_code = shared.lock().unwrap().code.clone();
        let initial_clients = clients_now(&store, &shared);
        emit(
            &ev2,
            &ctx2,
            ServerEvent::Started {
                addr: addr.clone(),
                code: initial_code,
                clients: initial_clients,
                initial,
            },
        );
        std::thread::spawn(move || {
            while let Ok(cmd) = cmd_rx.recv() {
                match cmd {
                    ServerCmd::NewCode => {
                        let code = {
                            let mut sh = shared2.lock().unwrap();
                            sh.code = new_code();
                            sh.code.clone()
                        };
                        emit(&ev2, &ctx2, ServerEvent::CodeChanged(code));
                    }
                    ServerCmd::DisconnectClient(id) => {
                        let taken = {
                            let mut sh = shared2.lock().unwrap();
                            if sh.active.as_ref().is_some_and(|a| a.client_id == id) {
                                sh.active.take()
                            } else {
                                None
                            }
                        };
                        if let Some(active) = taken {
                            let _ = active.writer.send(OutFrame::Control(Message::Goodbye {
                                reason: "kicked".into(),
                            }));
                            emit(
                                &ev2,
                                &ctx2,
                                ServerEvent::Detached {
                                    generation: active.generation,
                                },
                            );
                            let clients = clients_now(&store2, &shared2);
                            emit(&ev2, &ctx2, ServerEvent::ClientsChanged(clients));
                        }
                    }
                    ServerCmd::ForgetClient(id) => {
                        let taken = {
                            let mut sh = shared2.lock().unwrap();
                            if sh.active.as_ref().is_some_and(|a| a.client_id == id) {
                                sh.active.take()
                            } else {
                                None
                            }
                        };
                        if let Some(active) = taken {
                            let _ = active.writer.send(OutFrame::Control(Message::Goodbye {
                                reason: "kicked".into(),
                            }));
                            emit(
                                &ev2,
                                &ctx2,
                                ServerEvent::Detached {
                                    generation: active.generation,
                                },
                            );
                        }
                        {
                            let mut sh = shared2.lock().unwrap();
                            sh.identity.paired.retain(|p| p.id != id);
                            if sh.identity.last_client_id.as_deref() == Some(id.as_str()) {
                                sh.identity.last_client_id = None;
                            }
                            let _ = store2.save_remote_identity(&sh.identity);
                        }
                        let _ = store2.delete_client_cache(&id);
                        let clients = clients_now(&store2, &shared2);
                        emit(&ev2, &ctx2, ServerEvent::ClientsChanged(clients));
                    }
                    ServerCmd::SetSelection(sel) => {
                        let writer = {
                            let mut sh = shared2.lock().unwrap();
                            if let Some(s) = &mut sh.session {
                                s.selected = sel;
                            }
                            sh.active.as_ref().map(|a| a.writer.clone())
                        };
                        if let Some(w) = writer {
                            let _ =
                                w.send(OutFrame::Control(Message::SetSelection { selected: sel }));
                        }
                    }
                    ServerCmd::SetView(view) => {
                        let writer = {
                            let mut sh = shared2.lock().unwrap();
                            if let Some(s) = &mut sh.session {
                                s.view = view.clone();
                            }
                            sh.active.as_ref().map(|a| a.writer.clone())
                        };
                        if let Some(w) = writer {
                            let _ = w.send(OutFrame::Control(Message::SetView { view }));
                        }
                    }
                    ServerCmd::RequestCover(track_id) => {
                        let writer = {
                            let sh = shared2.lock().unwrap();
                            sh.active.as_ref().map(|a| a.writer.clone())
                        };
                        if let Some(w) = writer {
                            let _ = w.send(OutFrame::Control(Message::CoverRequest { track_id }));
                        }
                    }
                    ServerCmd::PersistState(persist) => {
                        let mut sh = shared2.lock().unwrap();
                        sh.session = Some(persist);
                        save_session_state(&store2, &sh);
                    }
                    ServerCmd::Stop => {
                        let writer = {
                            let mut sh = shared2.lock().unwrap();
                            sh.shutdown = true;
                            save_session_state(&store2, &sh);
                            sh.active.as_ref().map(|a| a.writer.clone())
                        };
                        if let Some(w) = writer {
                            let _ = w.send(OutFrame::Control(Message::Goodbye {
                                reason: "stopped".into(),
                            }));
                        }
                        emit(&ev2, &ctx2, ServerEvent::Stopped);
                        break;
                    }
                }
            }
        });
    }

    (cmd_tx, ev_rx)
}

fn send_auth_err(stream: &mut TcpStream, code: AuthErrorCode) {
    let msg = Message::AuthErr {
        code,
        message: code.message().to_owned(),
    };
    if let Ok(body) = encode_control(&msg) {
        let mut buf = Vec::new();
        let len = (body.len() + 1) as u32;
        buf.extend_from_slice(&len.to_be_bytes());
        buf.push(FRAME_CONTROL);
        buf.extend_from_slice(&body);
        let _ = stream.write_all(&buf);
        let _ = stream.flush();
    }
}

struct PendingGuard(Arc<AtomicUsize>);
impl Drop for PendingGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn handle_connection(
    mut stream: TcpStream,
    store: Store,
    shared: Arc<Mutex<Shared>>,
    ev: Events,
    ctx: Option<Context>,
    pending: Arc<AtomicUsize>,
) {
    std::thread::spawn(move || {
        let _pending_guard = PendingGuard(pending);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        // Hello
        let hello = match read_frame_max(&mut stream, MAX_PREAUTH_FRAME, Duration::from_secs(10)) {
            Ok(Some((FRAME_CONTROL, body))) => match decode_control(&body) {
                Ok(Message::Hello {
                    protocol_version,
                    client_id,
                    client_name,
                }) => {
                    if protocol_version != PROTOCOL_VERSION {
                        send_auth_err(&mut stream, AuthErrorCode::ProtocolMismatch);
                        return;
                    }
                    if !is_hex_id(&client_id) {
                        send_auth_err(&mut stream, AuthErrorCode::Internal);
                        return;
                    }
                    (client_id, client_name.chars().take(200).collect::<String>())
                }
                _ => return,
            },
            _ => return,
        };
        let (client_id, client_name) = hello;
        // Authenticate
        let method = match read_frame_max(&mut stream, MAX_PREAUTH_FRAME, Duration::from_secs(10)) {
            Ok(Some((FRAME_CONTROL, body))) => match decode_control(&body) {
                Ok(Message::Authenticate { method }) => method,
                _ => return,
            },
            _ => return,
        };
        // Validate + reserve slot under lock.
        let (writer_tx, writer_rx) = mpsc::sync_channel::<OutFrame>(256);
        let generation: u64;
        let mut auth_token: Option<String> = None;
        {
            let mut sh = shared.lock().unwrap();
            // Busy first (spec §7.4): a different client gets Busy regardless
            // of credentials, so no code-correctness oracle while in use.
            if let Some(active) = &sh.active
                && active.client_id != client_id
            {
                send_auth_err(&mut stream, AuthErrorCode::Busy);
                return;
            }
            // Credential validation.
            let mut token_ok = false;
            let mut code_ok = false;
            let mut paired_exists = false;
            match &method {
                AuthMethod::Token(tok) => {
                    if let Some(p) = sh.identity.paired.iter().find(|p| p.id == client_id) {
                        paired_exists = true;
                        // Refresh stored name.
                        token_ok = constant_time_eq(p.token.as_bytes(), tok.as_bytes());
                    }
                }
                AuthMethod::Code(code) => {
                    let now = Instant::now();
                    sh.failures
                        .retain(|t| now.duration_since(*t) < Duration::from_secs(30));
                    if sh.failures.len() >= 5 {
                        send_auth_err(&mut stream, AuthErrorCode::RateLimited);
                        return;
                    }
                    let digits: String = code.chars().filter(|c| c.is_ascii_digit()).collect();
                    if constant_time_eq(digits.as_bytes(), sh.code.as_bytes()) && digits.len() == 8
                    {
                        code_ok = true;
                    } else {
                        sh.failures.push(now);
                        send_auth_err(&mut stream, AuthErrorCode::BadCode);
                        return;
                    }
                }
            }
            if !token_ok && !code_ok {
                let _ = paired_exists;
                send_auth_err(
                    &mut stream,
                    if matches!(method, AuthMethod::Token(_)) {
                        AuthErrorCode::NotPaired
                    } else {
                        AuthErrorCode::BadCode
                    },
                );
                return;
            }
            // Supersede same-client stale connection.
            if let Some(old) = sh.active.take() {
                let _ = old.writer.send(OutFrame::Control(Message::Goodbye {
                    reason: "replaced".into(),
                }));
            }
            if code_ok {
                let token = random_token();
                auth_token = Some(token.clone());
                if let Some(p) = sh.identity.paired.iter_mut().find(|p| p.id == client_id) {
                    p.token = token;
                    p.name = client_name.clone();
                    p.paired_at = now_secs();
                } else {
                    sh.identity.paired.push(PairedClient {
                        id: client_id.clone(),
                        name: client_name.clone(),
                        token,
                        paired_at: now_secs(),
                    });
                }
            } else if let Some(p) = sh.identity.paired.iter_mut().find(|p| p.id == client_id) {
                p.name = client_name.clone();
            }
            sh.identity.last_client_id = Some(client_id.clone());
            let _ = store.save_remote_identity(&sh.identity);
            sh.generation += 1;
            generation = sh.generation;
            sh.active = Some(Active {
                client_id: client_id.clone(),
                generation,
                writer: writer_tx.clone(),
            });
            // Reset session counts for this client from its cache.
            if let Some(state) = store.load_state(&client_id) {
                sh.track_count = state.track_count;
                sh.fingerprint = state.fingerprint.clone();
            }
        }
        // AuthOk direct write (writer thread starts after).
        let (remote_id, remote_name) = {
            let sh = shared.lock().unwrap();
            (sh.identity.remote_id.clone(), sh.identity.name.clone())
        };
        let ok = Message::AuthOk {
            lan_party: true,
            remote_id,
            remote_name,
            token: auth_token,
        };
        if write_out_frame(&mut stream, &OutFrame::Control(ok)).is_err() {
            cleanup(&store, &shared, &ev, &ctx, generation);
            return;
        }
        let _ = stream.flush();
        // Cached library + state for immediate display.
        let cached_state = store.load_state(&client_id).map(sanitize_state);
        emit(
            &ev,
            &ctx,
            ServerEvent::Attached {
                client_id: client_id.clone(),
                client_name: client_name.clone(),
                generation,
                cached_state: cached_state.clone(),
            },
        );
        let clients = clients_now(&store, &shared);
        emit(&ev, &ctx, ServerEvent::ClientsChanged(clients));
        if let Some(gz) = store.load_library_gz(&client_id)
            && let Ok(library) = snapshot::decompress_to_library(&gz)
        {
            let fp = cached_state
                .as_ref()
                .map(|s| s.fingerprint.clone())
                .unwrap_or_default();
            {
                let mut sh = shared.lock().unwrap();
                sh.track_count = library.tracks.len();
                sh.track_ids = library.tracks.iter().map(|t| t.id).collect();
            }
            emit(
                &ev,
                &ctx,
                ServerEvent::LibraryReady {
                    generation,
                    library,
                    fingerprint: fp,
                },
            );
        }
        // Writer thread owns a clone; reader continues on `stream`.
        let writer_stream = match stream.try_clone() {
            Ok(s) => s,
            Err(_) => {
                cleanup(&store, &shared, &ev, &ctx, generation);
                return;
            }
        };
        spawn_writer(writer_stream, writer_rx);
        let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
        let mut last_activity = Instant::now();
        loop {
            if shared.lock().unwrap().shutdown {
                break;
            }
            let frame = match read_frame_max(&mut stream, MAX_ANY_FRAME, Duration::from_secs(30)) {
                Ok(Some(f)) => f,
                Ok(None) => break,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if last_activity.elapsed() > Duration::from_secs(6) {
                        break;
                    }
                    continue;
                }
                Err(_) => break,
            };
            last_activity = Instant::now();
            let (kind, body) = frame;
            if !still_current(&shared, generation) {
                // Superseded/kicked/forgotten: never mutate session or disk
                // from a stale connection.
                break;
            }
            match kind {
                FRAME_CONTROL => {
                    let msg = match decode_control(&body) {
                        Ok(m) => m,
                        Err(_) => break,
                    };
                    match msg {
                        Message::ClientState {
                            view,
                            selected,
                            active,
                            played,
                        } => {
                            if view.validate().is_err() {
                                emit(
                                    &ev,
                                    &ctx,
                                    ServerEvent::Notice("Ignored invalid view state".into()),
                                );
                                continue;
                            }
                            {
                                let mut sh = shared.lock().unwrap();
                                sh.session = Some(SessionPersist {
                                    view: view.clone(),
                                    selected,
                                    active,
                                    played: played.clone(),
                                });
                            }
                            emit(
                                &ev,
                                &ctx,
                                ServerEvent::ClientStateAdopted {
                                    generation,
                                    view,
                                    selected,
                                    active,
                                    played,
                                },
                            );
                        }
                        Message::SeratoState { active, played } => {
                            {
                                let mut sh = shared.lock().unwrap();
                                if let Some(s) = &mut sh.session {
                                    s.active = active;
                                    s.played = played.clone();
                                }
                            }
                            emit(
                                &ev,
                                &ctx,
                                ServerEvent::SeratoState {
                                    generation,
                                    active,
                                    played,
                                },
                            );
                        }
                        Message::Party { packet } => {
                            if packet.as_deref().is_none_or(crate::party::valid_relay) {
                                emit(&ev, &ctx, ServerEvent::Party { generation, packet });
                            }
                        }
                        Message::Ping => {
                            let _ = writer_tx.send(OutFrame::Control(Message::Pong));
                        }
                        Message::Pong => {}
                        Message::NoLibrary => {
                            emit(&ev, &ctx, ServerEvent::NoLibrary { generation });
                        }
                        Message::Goodbye { .. } => break,
                        Message::Notice { message } => {
                            emit(&ev, &ctx, ServerEvent::Notice(message));
                        }
                        _ => {}
                    }
                }
                FRAME_SNAPSHOT => {
                    let parsed = parse_header_frame::<SnapshotHeader>(&body);
                    match parsed {
                        Ok((header, gz)) => match snapshot::parse_snapshot(&gz, &header) {
                            Ok(library) => {
                                let already = {
                                    let sh = shared.lock().unwrap();
                                    !header.fingerprint.is_empty()
                                        && sh.fingerprint == header.fingerprint
                                };
                                if already {
                                    continue;
                                }
                                if let Err(e) = store.save_library_gz(&client_id, &gz) {
                                    emit(
                                        &ev,
                                        &ctx,
                                        ServerEvent::Notice(format!(
                                            "Could not cache library snapshot: {e}"
                                        )),
                                    );
                                }
                                {
                                    let mut sh = shared.lock().unwrap();
                                    sh.track_count = library.tracks.len();
                                    sh.fingerprint = header.fingerprint.clone();
                                    sh.track_ids = library.tracks.iter().map(|t| t.id).collect();
                                }
                                emit(
                                    &ev,
                                    &ctx,
                                    ServerEvent::LibraryReady {
                                        generation,
                                        library,
                                        fingerprint: header.fingerprint.clone(),
                                    },
                                );
                            }
                            Err(e) => {
                                emit(
                                    &ev,
                                    &ctx,
                                    ServerEvent::Notice(format!("Rejected library snapshot: {e}")),
                                );
                            }
                        },
                        Err(e) => {
                            emit(
                                &ev,
                                &ctx,
                                ServerEvent::Notice(format!("Bad snapshot frame: {e}")),
                            );
                        }
                    }
                }
                FRAME_COVER => {
                    if let Ok((header, bytes)) = parse_header_frame::<CoverHeader>(&body) {
                        let known = shared.lock().unwrap().track_ids.contains(&header.track_id);
                        if !known {
                            emit(
                                &ev,
                                &ctx,
                                ServerEvent::Notice("Ignored cover for unknown track".into()),
                            );
                            continue;
                        }
                        if header.present && !bytes.is_empty() && bytes.len() <= MAX_COVER {
                            let _ = store.save_cover(&client_id, header.track_id, &bytes);
                            emit(
                                &ev,
                                &ctx,
                                ServerEvent::CoverReceived {
                                    track_id: header.track_id,
                                    bytes: Some(bytes),
                                },
                            );
                        } else {
                            // The follower re-checks art on every connect; an
                            // absent/invalid result is authoritative for this
                            // track, so purge any stale cached cover.
                            let _ = store.delete_cover(&client_id, header.track_id);
                            emit(
                                &ev,
                                &ctx,
                                ServerEvent::CoverReceived {
                                    track_id: header.track_id,
                                    bytes: None,
                                },
                            );
                        }
                    }
                }
                _ => break,
            }
        }
        cleanup(&store, &shared, &ev, &ctx, generation);
    });
}

fn cleanup(
    store: &Store,
    shared: &Arc<Mutex<Shared>>,
    ev: &Events,
    ctx: &Option<Context>,
    generation: u64,
) {
    let mut is_current = false;
    {
        let mut sh = shared.lock().unwrap();
        if sh
            .active
            .as_ref()
            .is_some_and(|a| a.generation == generation)
        {
            sh.active = None;
            is_current = true;
            save_session_state(store, &sh);
        }
    }
    if is_current {
        emit(ev, ctx, ServerEvent::Detached { generation });
        let clients = clients_now(store, shared);
        emit(ev, ctx, ServerEvent::ClientsChanged(clients));
    }
}

#[cfg(test)]
mod bind_tests {
    use super::*;

    #[test]
    fn preferred_port_is_used_when_free_and_ephemeral_when_taken() {
        let held = TcpListener::bind("127.0.0.1:0").unwrap();
        let taken = held.local_addr().unwrap().port();
        let l = bind_listener_with_retries(&format!("127.0.0.1:{taken}"), 1).unwrap();
        assert_ne!(l.local_addr().unwrap().port(), taken);

        let free = TcpListener::bind("127.0.0.1:0").unwrap();
        let free_port = free.local_addr().unwrap().port();
        drop(free);
        let l2 = bind_listener_with_retries(&format!("127.0.0.1:{free_port}"), 1).unwrap();
        assert_eq!(l2.local_addr().unwrap().port(), free_port);
    }
}
