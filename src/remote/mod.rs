pub mod client;
pub mod discovery;
pub mod protocol;
pub mod server;
pub mod snapshot;
pub mod store;

use client::{ClientCmd, ClientEvent, ClientPayload, DiscoveredRemote, FollowerState};
use eframe::egui::Context;
use protocol::{AuthMethod, TrackId, ViewState};
use server::{ClientInfo, ServerCmd, ServerEvent, SessionPersist};
use std::collections::BTreeMap;
use std::sync::mpsc::{Receiver, Sender};
use store::{PairedRemote, Store};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Local,
    Connecting,
    Serving,
    Following,
}

#[derive(Clone, Debug)]
pub struct ServingUi {
    pub code: String,
    pub addr: String,
    pub clients: Vec<ClientInfo>,
    pub active_client_id: Option<String>,
    pub active_name: String,
    pub connected: bool,
    pub generation: u64,
}

#[derive(Clone, Debug)]
pub enum FollowStatus {
    Connecting,
    Connected,
    Reconnecting,
}

#[derive(Clone, Debug)]
pub struct FollowingUi {
    pub remote_name: String,
    pub addr: String,
    pub status: FollowStatus,
}

pub enum RemoteEvent {
    Party(Option<Vec<u8>>),
    ServerStarted,
    Attached,
    Detached,
    CachedState {
        state: Option<store::ClientCacheState>,
    },
    ClientStateAdopted {
        view: ViewState,
        selected: Option<TrackId>,
        active: Option<TrackId>,
        played: Vec<TrackId>,
    },
    LibraryReady {
        library: crate::library::Library,
    },
    SeratoState {
        active: Option<TrackId>,
        played: Vec<TrackId>,
    },
    CoverReceived {
        track_id: TrackId,
        bytes: Option<Vec<u8>>,
    },
    NoLibrary,
    Notice,
    RemoteSelection(Option<TrackId>),
    RemoteView(ViewState),
    Connected,
    AuthFailed,
    Reconnecting,
    WentLocal,
}
pub struct RemoteController {
    pub store: Store,
    pub mode: Mode,
    pub serving: Option<ServingUi>,
    pub following: Option<FollowingUi>,
    pub discovered: Vec<DiscoveredRemote>,
    pub scanning: bool,
    pub show_connect: bool,
    pub pair_code: String,
    pub manual_addr: String,
    pub selected_remote: Option<String>,
    pub connect_error: Option<String>,
    pub notice: Option<String>,
    pub paired_remotes: BTreeMap<String, PairedRemote>,
    server_tx: Option<Sender<ServerCmd>>,
    server_rx: Option<Receiver<ServerEvent>>,
    client_tx: Option<Sender<ClientCmd>>,
    client_rx: Option<Receiver<ClientEvent>>,
    last_gen: u64,
}

impl Default for RemoteController {
    fn default() -> Self {
        // RemoteController::new() is used by App; Default keeps struct init simple.
        Self::new()
    }
}

/// Validate a manually entered remote address (`IP:port`). Rejects the
/// remote's wildcard listen address and the UDP discovery port with a
/// specific hint instead of letting TCP fail with a bare "connection
/// refused (os error 61)".
pub fn parse_manual_addr(input: &str) -> Result<String, String> {
    let addr = input.trim();
    if addr.is_empty() {
        return Err("Enter the remote's IP:port (shown in its Remote tab).".into());
    }
    let Some((host_part, port_part)) = addr.rsplit_once(':') else {
        return Err("Enter both IP and port, e.g. 192.168.1.20:47822.".into());
    };
    let port: u16 = port_part
        .parse()
        .ok()
        .filter(|&p| p > 0)
        .ok_or_else(|| "The port must be a number from 1 to 65535.".to_owned())?;
    let (host, bracketed) = if let Some(rest) = host_part.strip_prefix('[') {
        (
            rest.strip_suffix(']')
                .ok_or_else(|| "Malformed IPv6 address.".to_owned())?,
            true,
        )
    } else {
        (host_part, false)
    };
    if host.is_empty() {
        return Err("Enter the remote's LAN IP before the colon.".into());
    }
    if host == "0.0.0.0" || host == "::" {
        return Err(
            "0.0.0.0 is only the remote's listen address. Use the remote machine's LAN IP:port shown in its Remote tab."
                .into(),
        );
    }
    if port == protocol::DISCOVERY_PORT {
        return Err(format!(
            "Port {} is UDP discovery. Use the control port shown in the remote's Remote tab (usually {}).",
            protocol::DISCOVERY_PORT,
            protocol::CONTROL_PORT
        ));
    }
    if bracketed || host.contains(':') {
        Ok(format!("[{host}]:{port}"))
    } else {
        Ok(format!("{host}:{port}"))
    }
}

impl RemoteController {
    pub fn new() -> Self {
        let store = Store::default_root();
        let paired = store.load_paired_remotes();
        Self {
            store,
            mode: Mode::Local,
            serving: None,
            following: None,
            discovered: Vec::new(),
            scanning: false,
            show_connect: false,
            pair_code: String::new(),
            manual_addr: String::new(),
            selected_remote: None,
            connect_error: None,
            notice: None,
            paired_remotes: paired,
            server_tx: None,
            server_rx: None,
            client_tx: None,
            client_rx: None,
            last_gen: 0,
        }
    }
    pub fn is_local(&self) -> bool {
        self.mode == Mode::Local
    }
    pub fn is_serving(&self) -> bool {
        self.mode == Mode::Serving
    }
    pub fn is_following(&self) -> bool {
        self.mode == Mode::Following
    }
    pub fn is_connecting(&self) -> bool {
        self.mode == Mode::Connecting
    }
    pub fn serving_online(&self) -> bool {
        self.mode == Mode::Serving && self.serving.as_ref().is_some_and(|s| s.connected)
    }
    pub fn active_client_id(&self) -> Option<String> {
        if self.mode == Mode::Serving {
            self.serving
                .as_ref()
                .and_then(|s| s.active_client_id.clone())
        } else {
            None
        }
    }

    fn ensure_client(&mut self, ctx: &Context) {
        if self.client_tx.is_none() {
            let (tx, rx) = client::spawn_client(self.store.clone(), Some(ctx.clone()));
            self.client_tx = Some(tx);
            self.client_rx = Some(rx);
        }
    }

    pub fn start_serving(&mut self, ctx: &Context) {
        if self.mode != Mode::Local || self.server_tx.is_some() {
            return;
        }
        // Prefer a stable control port so saved pairings and auto-reconnect
        // keep working across remote restarts. spawn_server retries briefly
        // and falls back to an ephemeral port if it is unavailable; discovery
        // advertises whichever port is actually bound.
        let bind = format!("0.0.0.0:{}", protocol::CONTROL_PORT);
        let (tx, rx) = server::spawn_server(
            self.store.clone(),
            &bind,
            protocol::DISCOVERY_PORT,
            Some(ctx.clone()),
        );
        self.server_tx = Some(tx);
        self.server_rx = Some(rx);
        self.mode = Mode::Serving;
        self.serving = Some(ServingUi {
            code: String::new(),
            addr: String::new(),
            clients: Vec::new(),
            active_client_id: None,
            active_name: String::new(),
            connected: false,
            generation: 0,
        });
        self.show_connect = false;
        self.notice = None;
    }
    pub fn stop_serving(&mut self) {
        if let Some(tx) = &self.server_tx {
            let _ = tx.send(ServerCmd::Stop);
        }
        self.server_tx = None;
        self.server_rx = None;
        self.serving = None;
        self.mode = Mode::Local;
    }
    pub fn new_code(&mut self) {
        if let Some(tx) = &self.server_tx {
            let _ = tx.send(ServerCmd::NewCode);
        }
    }
    pub fn disconnect_client(&mut self, id: &str) {
        if let Some(tx) = &self.server_tx {
            let _ = tx.send(ServerCmd::DisconnectClient(id.to_owned()));
        }
    }
    pub fn forget_client(&mut self, id: &str) {
        if let Some(tx) = &self.server_tx {
            let _ = tx.send(ServerCmd::ForgetClient(id.to_owned()));
        }
    }
    pub fn send_selection(&mut self, sel: Option<TrackId>) {
        if let Some(tx) = &self.server_tx {
            let _ = tx.send(ServerCmd::SetSelection(sel));
        }
    }
    pub fn send_view(&mut self, view: ViewState) {
        if let Some(tx) = &self.server_tx {
            let _ = tx.send(ServerCmd::SetView(view));
        }
    }
    pub fn request_cover(&mut self, track_id: TrackId) {
        if let Some(tx) = &self.server_tx {
            let _ = tx.send(ServerCmd::RequestCover(track_id));
        }
    }
    pub fn persist_serving(&mut self, persist: SessionPersist) {
        if let Some(tx) = &self.server_tx {
            let _ = tx.send(ServerCmd::PersistState(persist));
        }
    }

    pub fn start_scan(&mut self, ctx: &Context) {
        if cfg!(target_os = "android") {
            return; // Android is remote-only; it never scans/follows.
        }
        self.ensure_client(ctx);
        self.scanning = true;
        self.connect_error = None;
        if let Some(tx) = &self.client_tx {
            let _ = tx.send(ClientCmd::Scan);
        }
    }
    pub fn connect(
        &mut self,
        ctx: &Context,
        addr: String,
        method: AuthMethod,
        payload: Option<ClientPayload>,
        state: FollowerState,
    ) {
        if cfg!(target_os = "android") {
            return; // Android is remote-only; it never follows.
        }
        self.ensure_client(ctx);
        self.mode = Mode::Connecting;
        self.connect_error = None;
        self.following = Some(FollowingUi {
            remote_name: addr.clone(),
            addr: addr.clone(),
            status: FollowStatus::Connecting,
        });
        if let Some(tx) = &self.client_tx {
            let _ = tx.send(ClientCmd::Connect {
                addr,
                method,
                payload,
                state,
            });
        }
    }
    pub fn sync_follower(&mut self, state: FollowerState) {
        if let Some(tx) = &self.client_tx {
            let _ = tx.send(ClientCmd::SyncState(state));
        }
    }
    /// Sender for background threads forwarding Serato state without going
    /// through UI frames.
    pub fn client_sender(&self) -> Option<Sender<ClientCmd>> {
        self.client_tx.clone()
    }
    pub fn disconnect(&mut self) {
        if let Some(tx) = &self.client_tx {
            let _ = tx.send(ClientCmd::Disconnect);
        }
    }
    pub fn shutdown_client(&mut self) {
        if let Some(tx) = self.client_tx.take() {
            let _ = tx.send(ClientCmd::Shutdown);
        }
        self.client_rx = None;
    }
    pub fn forget_paired_remote(&mut self, remote_id: &str) {
        self.store.remove_paired_remote(remote_id);
        self.paired_remotes.remove(remote_id);
    }

    /// Drain worker events, updating controller UI state. Returns events the
    /// App must apply to its effective state.
    pub fn poll(&mut self) -> Vec<RemoteEvent> {
        let mut out = Vec::new();
        // Server events.
        if let Some(rx) = &self.server_rx {
            while let Ok(ev) = rx.try_recv() {
                match ev {
                    ServerEvent::Started {
                        addr,
                        code,
                        clients,
                        initial,
                    } => {
                        let initial_client = initial.as_ref().map(|i| i.client_id.clone());
                        if let Some(s) = &mut self.serving {
                            s.code = code;
                            s.addr = addr;
                            s.clients = clients;
                        }
                        if let Some(init) = initial {
                            let conn_gen = 0u64;
                            self.last_gen = conn_gen;
                            let state = init.state.clone();
                            out.push(RemoteEvent::LibraryReady {
                                library: init.library,
                            });
                            out.push(RemoteEvent::CachedState { state });
                        }
                        let _ = initial_client;
                        out.push(RemoteEvent::ServerStarted);
                    }
                    ServerEvent::CodeChanged(code) => {
                        if let Some(s) = &mut self.serving {
                            s.code = code;
                        }
                    }
                    ServerEvent::ClientsChanged(clients) => {
                        if let Some(s) = &mut self.serving {
                            s.clients = clients;
                        }
                    }
                    ServerEvent::Attached {
                        client_id,
                        client_name,
                        generation,
                        cached_state,
                    } => {
                        self.last_gen = generation;
                        if let Some(s) = &mut self.serving {
                            s.active_client_id = Some(client_id.clone());
                            s.active_name = client_name.clone();
                            s.connected = true;
                            s.generation = generation;
                        }
                        if cached_state.is_some() {
                            out.push(RemoteEvent::CachedState {
                                state: cached_state,
                            });
                        }
                        out.push(RemoteEvent::Attached);
                    }
                    ServerEvent::Party { generation, packet } => {
                        if self
                            .serving
                            .as_ref()
                            .is_some_and(|s| s.connected && s.generation == generation)
                        {
                            out.push(RemoteEvent::Party(packet));
                        }
                    }
                    ServerEvent::Detached { generation } => {
                        if let Some(s) = &mut self.serving
                            && s.generation == generation
                        {
                            s.connected = false;
                            s.active_client_id = None;
                            s.active_name = String::new();
                        }
                        if generation == self.last_gen {
                            out.push(RemoteEvent::Detached);
                        }
                    }
                    ServerEvent::ClientStateAdopted {
                        generation,
                        view,
                        selected,
                        active,
                        played,
                    } => {
                        if generation == self.last_gen || self.last_gen == 0 {
                            out.push(RemoteEvent::ClientStateAdopted {
                                view,
                                selected,
                                active,
                                played,
                            });
                        }
                    }
                    ServerEvent::LibraryReady {
                        generation,
                        library,
                        fingerprint,
                    } => {
                        if generation == self.last_gen || self.last_gen == 0 {
                            let _ = fingerprint;
                            out.push(RemoteEvent::LibraryReady { library });
                        }
                    }
                    ServerEvent::SeratoState {
                        generation,
                        active,
                        played,
                    } => {
                        if generation == self.last_gen {
                            out.push(RemoteEvent::SeratoState { active, played });
                        }
                    }
                    ServerEvent::CoverReceived { track_id, bytes } => {
                        out.push(RemoteEvent::CoverReceived { track_id, bytes });
                    }
                    ServerEvent::NoLibrary { generation } => {
                        let _ = generation;
                        out.push(RemoteEvent::NoLibrary);
                    }
                    ServerEvent::Notice(msg) => {
                        self.notice = Some(msg.clone());
                        out.push(RemoteEvent::Notice);
                    }
                    ServerEvent::Stopped => {}
                }
            }
        }
        // Client events.
        if let Some(rx) = &self.client_rx {
            while let Ok(ev) = rx.try_recv() {
                match ev {
                    ClientEvent::Discovered(list) => {
                        self.discovered = list;
                        self.scanning = false;
                        // Discovery refreshes saved pairings' addresses.
                        self.paired_remotes = self.store.load_paired_remotes();
                    }
                    ClientEvent::Connecting => {
                        self.mode = Mode::Connecting;
                    }
                    ClientEvent::Connected { remote_name, addr } => {
                        self.mode = Mode::Following;
                        self.following = Some(FollowingUi {
                            remote_name: remote_name.clone(),
                            addr: addr.clone(),
                            status: FollowStatus::Connected,
                        });
                        self.paired_remotes = self.store.load_paired_remotes();
                        out.push(RemoteEvent::Connected);
                    }
                    ClientEvent::AuthFailed { code, message } => {
                        let was_following = self.mode == Mode::Following;
                        self.mode = Mode::Local;
                        self.following = None;
                        self.connect_error = Some(message);
                        if code == "NotPaired" {
                            // Saved token for the attempted remote is stale.
                            // Clear pairings whose token no longer validates by
                            // dropping all? We don't know which remote here;
                            // the settings UI prompts for a code, and the
                            // specific pairing is removed when user forgets or
                            // re-pairs. Mark by clearing tokens is too broad,
                            // so just refresh.
                            self.paired_remotes = self.store.load_paired_remotes();
                        }
                        let _ = was_following;
                        let _ = code;
                        out.push(RemoteEvent::AuthFailed);
                        out.push(RemoteEvent::WentLocal);
                    }
                    ClientEvent::Reconnecting(msg) => {
                        self.notice = Some(msg);
                        if let Some(f) = &mut self.following {
                            f.status = FollowStatus::Reconnecting;
                        }
                        out.push(RemoteEvent::Reconnecting);
                    }
                    ClientEvent::Disconnected(_reason) => {
                        self.mode = Mode::Local;
                        self.following = None;
                        out.push(RemoteEvent::WentLocal);
                    }
                    ClientEvent::RemoteSelection(sel) => {
                        out.push(RemoteEvent::RemoteSelection(sel));
                    }
                    ClientEvent::RemoteView(view) => {
                        out.push(RemoteEvent::RemoteView(view));
                    }
                    ClientEvent::Notice(msg) => {
                        self.notice = Some(msg.clone());
                        out.push(RemoteEvent::Notice);
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::client::{ClientCmd, ClientEvent, ClientPayload, FollowerState, spawn_client};
    use super::protocol::{AuthMethod, TrackId, ViewState};
    use super::server::{ServerCmd, ServerEvent, spawn_server};
    use super::store::Store;
    use crate::config::Config;
    use crate::library::{Library, Track};
    use crate::music::{Key, Weights};
    use std::collections::BTreeSet;
    use std::path::PathBuf;
    use std::time::Duration;

    fn sample_library() -> (Library, TrackId, TrackId) {
        let mut lib = Library::default();
        let mut ids = Vec::new();
        for name in ["a.flac", "b.flac"] {
            let path = PathBuf::from(format!("/music/{name}"));
            let id = TrackId::from_path(&path);
            ids.push(id);
            lib.tracks.push(Track {
                id,
                path,
                title: name.into(),
                artist: "Artist".into(),
                bpm: 128.,
                key: Key(7, false),
                genres: ["house".to_string()].into_iter().collect::<BTreeSet<_>>(),
            });
            *lib.counts.entry("house".into()).or_default() += 1;
        }
        lib.rebuild_index();
        (lib, ids[0], ids[1])
    }

    fn follower_state(active: Option<TrackId>) -> FollowerState {
        FollowerState {
            live: Default::default(),
            serato: None,
            view: ViewState::from_app(&Config::default(), &Weights::default()),
            selected: None,
            active,
            played: Vec::new(),
        }
    }

    #[test]
    fn loopback_pairing_selection_and_reconnect() {
        let base =
            std::env::temp_dir().join(format!("snapview-loopback-{}", rand::random::<u64>()));
        let server_store = Store::new(base.join("server"));
        let client_store = Store::new(base.join("client"));
        let (server_tx, server_rx) = spawn_server(server_store.clone(), "127.0.0.1:0", 0, None);
        let (addr, code) = match server_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(ServerEvent::Started { addr, code, .. }) => (addr, code),
            _ => panic!("server did not start"),
        };

        let (mut lib, id0, _) = sample_library();
        // A tag-only fixture lets the real follower read metadata without audio.
        use id3::TagLike;
        std::fs::create_dir_all(&base).unwrap();
        let path = base.join("selection.wav");
        let mut tag = id3::Tag::new();
        tag.set_title("Party test");
        tag.set_text("TBPM", "128");
        tag.set_text("TKEY", "8A");
        tag.write_to(std::fs::File::create(&path).unwrap(), id3::Version::Id3v24)
            .unwrap();
        lib.tracks[1] = crate::library::track(&path).unwrap();
        lib.rebuild_index();
        let id1 = lib.tracks[1].id;
        let (client_tx, client_rx) = spawn_client(client_store.clone(), None);

        // Wrong code is rejected.
        client_tx
            .send(ClientCmd::Connect {
                addr: addr.clone(),
                method: AuthMethod::Code("00000000".into()),
                payload: None,
                state: follower_state(None),
            })
            .unwrap();
        let mut wrong = false;
        while let Ok(ev) = client_rx.recv_timeout(Duration::from_secs(5)) {
            match ev {
                ClientEvent::AuthFailed { code, .. } if code == "BadCode" => {
                    wrong = true;
                    break;
                }
                ClientEvent::AuthFailed { .. } => break,
                _ => continue,
            }
        }
        assert!(wrong, "wrong code must be rejected with BadCode");

        // Correct code pairs and uploads the snapshot.
        client_tx
            .send(ClientCmd::Connect {
                addr: addr.clone(),
                method: AuthMethod::Code(code.clone()),
                payload: Some(ClientPayload {
                    library: lib.clone(),
                    folder_label: Some("music".into()),
                    has_folder: true,
                }),
                state: follower_state(Some(id0)),
            })
            .unwrap();
        while let Ok(ev) = client_rx.recv_timeout(Duration::from_secs(5)) {
            if matches!(ev, ClientEvent::Connected { .. }) {
                break;
            }
        }
        let token = client_store
            .load_paired_remotes()
            .into_values()
            .next()
            .map(|p| p.token)
            .expect("client must save a pairing token");

        // Server receives attach + library.
        let mut saw_library = false;
        while let Ok(ev) = server_rx.recv_timeout(Duration::from_secs(5)) {
            match ev {
                ServerEvent::LibraryReady { library, .. } => {
                    assert_eq!(library.tracks.len(), 2);
                    saw_library = true;
                    break;
                }
                _ => continue,
            }
        }
        assert!(saw_library, "server must receive the library snapshot");

        // Cross several 500 ms socket polls and the first two-second heartbeat.
        // Windows used to tear down the session on the first idle read.
        let deadline = std::time::Instant::now() + Duration::from_millis(2500);
        while let Ok(event) =
            client_rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
        {
            assert!(
                !matches!(
                    event,
                    ClientEvent::Reconnecting(_)
                        | ClientEvent::Disconnected(_)
                        | ClientEvent::Connected { .. }
                ),
                "idle session was interrupted"
            );
        }

        // Remote selection flows to the client.
        server_tx.send(ServerCmd::SetSelection(Some(id1))).unwrap();
        let mut saw_selection = false;
        while let Ok(ev) = client_rx.recv_timeout(Duration::from_secs(5)) {
            if matches!(ev, ClientEvent::RemoteSelection(Some(id)) if id == id1) {
                saw_selection = true;
                break;
            }
        }
        assert!(saw_selection, "client must receive remote selection");
        let mut shared = false;
        while let Ok(ev) = server_rx.recv_timeout(Duration::from_secs(5)) {
            if let ServerEvent::Party { packet, .. } = ev {
                let packet = packet.expect("selection must be published");
                assert!(crate::party::valid_relay(&packet));
                assert!(String::from_utf8_lossy(&packet).contains("Party test"));
                shared = true;
                break;
            }
        }
        assert!(shared, "remote must receive a LAN Party announcement");
        server_tx.send(ServerCmd::SetSelection(None)).unwrap();
        loop {
            if let ServerEvent::Party { packet, .. } =
                server_rx.recv_timeout(Duration::from_secs(5)).unwrap()
            {
                assert!(packet.is_none(), "clearing the selection must stop sharing");
                break;
            }
        }

        // Follower Serato state flows to the server.
        client_tx
            .send(ClientCmd::SyncState(follower_state(Some(id1))))
            .unwrap();
        let mut saw_serato = false;
        while let Ok(ev) = server_rx.recv_timeout(Duration::from_secs(5)) {
            if matches!(ev, ServerEvent::SeratoState { active: Some(id), .. } if id == id1) {
                saw_serato = true;
                break;
            }
        }
        assert!(saw_serato, "server must receive follower Serato state");

        // Cover request round-trips (missing file -> present=false).
        server_tx.send(ServerCmd::RequestCover(id0)).unwrap();
        let mut saw_cover = false;
        while let Ok(ev) = server_rx.recv_timeout(Duration::from_secs(5)) {
            if matches!(ev, ServerEvent::CoverReceived { track_id, bytes: None } if track_id == id0)
            {
                saw_cover = true;
                break;
            }
        }
        assert!(saw_cover, "server must receive the (missing) cover reply");

        // A second client is rejected while the first is active.
        let (client2_tx, client2_rx) = spawn_client(Store::new(base.join("client2")), None);
        client2_tx
            .send(ClientCmd::Connect {
                addr: addr.clone(),
                method: AuthMethod::Code(code.clone()),
                payload: None,
                state: follower_state(None),
            })
            .unwrap();
        let mut saw_busy = false;
        while let Ok(ev) = client2_rx.recv_timeout(Duration::from_secs(5)) {
            match ev {
                ClientEvent::AuthFailed { code, .. } if code == "Busy" => {
                    saw_busy = true;
                    break;
                }
                ClientEvent::AuthFailed { .. } => break,
                _ => continue,
            }
        }
        assert!(saw_busy, "second client must get Busy");
        client2_tx.send(ClientCmd::Shutdown).ok();

        // Disconnect, then reconnect with the saved token.
        client_tx.send(ClientCmd::Disconnect).unwrap();
        let mut saw_detached = false;
        while let Ok(ev) = server_rx.recv_timeout(Duration::from_secs(5)) {
            if matches!(ev, ServerEvent::Detached { .. }) {
                saw_detached = true;
                break;
            }
        }
        assert!(saw_detached, "server must see the client detach");

        client_tx
            .send(ClientCmd::Connect {
                addr: addr.clone(),
                method: AuthMethod::Token(token.clone()),
                payload: Some(ClientPayload {
                    library: lib.clone(),
                    folder_label: Some("music".into()),
                    has_folder: true,
                }),
                state: follower_state(Some(id0)),
            })
            .unwrap();
        let mut reconnected = false;
        while let Ok(ev) = client_rx.recv_timeout(Duration::from_secs(5)) {
            match ev {
                ClientEvent::Connected { .. } => {
                    reconnected = true;
                    break;
                }
                ClientEvent::Disconnected(_) => continue,
                _ => continue,
            }
        }
        assert!(reconnected, "token reconnect must succeed");

        // Stopping the remote disconnects the client without auto-retry.
        server_tx.send(ServerCmd::Stop).unwrap();
        let mut stopped = false;
        while let Ok(ev) = client_rx.recv_timeout(Duration::from_secs(5)) {
            if matches!(ev, ClientEvent::Disconnected(_)) {
                stopped = true;
                break;
            }
        }
        assert!(stopped, "client must disconnect when the remote stops");
        client_tx.send(ClientCmd::Shutdown).ok();
        let _ = std::fs::remove_dir_all(&base);
    }
}

#[cfg(test)]
mod extra_loopback_tests {
    use super::client::{ClientCmd, ClientEvent, ClientPayload, FollowerState, spawn_client};
    use super::protocol::{AuthMethod, TrackId, ViewState};
    use super::server::{ServerCmd, ServerEvent, spawn_server};
    use super::store::Store;
    use crate::config::Config;
    use crate::library::{Library, Track};
    use crate::music::{Key, Notation, Weights};
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    fn sample_library() -> (Library, TrackId) {
        let mut lib = Library::default();
        let path = PathBuf::from("/music/a.flac");
        let id = TrackId::from_path(&path);
        lib.tracks.push(Track {
            id,
            path,
            title: "Song".into(),
            artist: "Artist".into(),
            bpm: 128.,
            key: Key(7, false),
            genres: ["house".to_string()].into_iter().collect::<BTreeSet<_>>(),
        });
        *lib.counts.entry("house".into()).or_default() += 1;
        lib.rebuild_index();
        (lib, id)
    }

    fn follower_state() -> FollowerState {
        FollowerState {
            live: Default::default(),
            serato: None,
            view: ViewState::from_app(&Config::default(), &Weights::default()),
            selected: None,
            active: None,
            played: Vec::new(),
        }
    }

    fn start_server(
        tag: &str,
    ) -> (
        Store,
        Store,
        std::sync::mpsc::Sender<ServerCmd>,
        std::sync::mpsc::Receiver<ServerEvent>,
        String,
        String,
    ) {
        let base = std::env::temp_dir().join(format!("snapview-{tag}-{}", rand::random::<u64>()));
        let server_store = Store::new(base.join("server"));
        let client_store = Store::new(base.join("client"));
        let (tx, rx) = spawn_server(server_store.clone(), "127.0.0.1:0", 0, None);
        let (addr, code) = match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(ServerEvent::Started { addr, code, .. }) => (addr, code),
            _ => panic!("server did not start"),
        };
        (server_store, client_store, tx, rx, addr, code)
    }

    fn wait_connected(rx: &std::sync::mpsc::Receiver<ClientEvent>) {
        while let Ok(ev) = rx.recv_timeout(Duration::from_secs(5)) {
            if matches!(ev, ClientEvent::Connected { .. }) {
                return;
            }
        }
        panic!("client did not connect");
    }

    fn wait_auth_failed(rx: &std::sync::mpsc::Receiver<ClientEvent>, expect_code: &str) {
        while let Ok(ev) = rx.recv_timeout(Duration::from_secs(5)) {
            match ev {
                ClientEvent::AuthFailed { code, .. } => {
                    assert_eq!(code, expect_code);
                    return;
                }
                _ => continue,
            }
        }
        panic!("expected AuthFailed({expect_code})");
    }

    #[test]
    fn rate_limit_after_five_bad_codes() {
        let (_ss, client_store, _stx, _srx, addr, code) = start_server("ratelimit");
        let (ctx, crx) = spawn_client(client_store, None);
        assert_ne!(code, "00000000");
        for i in 0..6 {
            ctx.send(ClientCmd::Connect {
                addr: addr.clone(),
                method: AuthMethod::Code("00000000".into()),
                payload: None,
                state: follower_state(),
            })
            .unwrap();
            wait_auth_failed(&crx, if i < 5 { "BadCode" } else { "RateLimited" });
        }
        ctx.send(ClientCmd::Shutdown).ok();
        _stx.send(ServerCmd::Stop).ok();
    }

    #[test]
    fn forget_then_token_reconnect_is_not_paired() {
        let (_ss, client_store, server_tx, server_rx, addr, code) = start_server("forget");
        let (lib, _id) = sample_library();
        let (ctx, crx) = spawn_client(client_store.clone(), None);
        ctx.send(ClientCmd::Connect {
            addr: addr.clone(),
            method: AuthMethod::Code(code),
            payload: Some(ClientPayload {
                library: lib,
                folder_label: Some("music".into()),
                has_folder: true,
            }),
            state: follower_state(),
        })
        .unwrap();
        wait_connected(&crx);
        let client_id = client_store.ensure_client_id();
        let token = client_store
            .load_paired_remotes()
            .into_values()
            .next()
            .expect("paired")
            .token;

        // Remote view flows to the client.
        let mut view = ViewState::from_app(&Config::default(), &Weights::default());
        view.prefs.notation = Notation::OpenKey;
        server_tx.send(ServerCmd::SetView(view)).unwrap();
        let mut saw_view = false;
        while let Ok(ev) = crx.recv_timeout(Duration::from_secs(5)) {
            if let ClientEvent::RemoteView(v) = ev {
                assert_eq!(v.prefs.notation, Notation::OpenKey);
                saw_view = true;
                break;
            }
        }
        assert!(saw_view, "client must receive SetView");

        // Disconnect, then forget on the remote.
        ctx.send(ClientCmd::Disconnect).unwrap();
        let mut detached = false;
        while let Ok(ev) = server_rx.recv_timeout(Duration::from_secs(5)) {
            if matches!(ev, ServerEvent::Detached { .. }) {
                detached = true;
                break;
            }
        }
        assert!(detached);
        server_tx
            .send(ServerCmd::ForgetClient(client_id.clone()))
            .unwrap();
        // Give the command thread a moment to process the forget.
        std::thread::sleep(Duration::from_millis(300));

        // Old token is now rejected and the saved pairing cleared.
        ctx.send(ClientCmd::Connect {
            addr: addr.clone(),
            method: AuthMethod::Token(token),
            payload: None,
            state: follower_state(),
        })
        .unwrap();
        wait_auth_failed(&crx, "NotPaired");
        assert!(
            client_store.load_paired_remotes().is_empty(),
            "dead pairing must be cleared after NotPaired"
        );
        ctx.send(ClientCmd::Shutdown).ok();
        server_tx.send(ServerCmd::Stop).ok();
    }

    #[test]
    fn restart_preloads_cached_library() {
        let (server_store, client_store, server_tx, _server_rx, addr, code) =
            start_server("restart");
        let (lib, _id) = sample_library();
        let (ctx, crx) = spawn_client(client_store.clone(), None);
        ctx.send(ClientCmd::Connect {
            addr: addr.clone(),
            method: AuthMethod::Code(code),
            payload: Some(ClientPayload {
                library: lib,
                folder_label: Some("music".into()),
                has_folder: true,
            }),
            state: follower_state(),
        })
        .unwrap();
        wait_connected(&crx);
        ctx.send(ClientCmd::Disconnect).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        server_tx.send(ServerCmd::Stop).ok();
        ctx.send(ClientCmd::Shutdown).ok();
        std::thread::sleep(Duration::from_millis(200));

        // A fresh server on the same store preloads the cached library.
        let (tx2, rx2) = spawn_server(server_store.clone(), "127.0.0.1:0", 0, None);
        match rx2.recv_timeout(Duration::from_secs(5)) {
            Ok(ServerEvent::Started { initial, .. }) => {
                let initial = initial.expect("cached library must preload");
                assert_eq!(initial.library.tracks.len(), 1);
                assert_eq!(initial.library.tracks[0].title, "Song");
            }
            other => panic!(
                "expected Started with cache, got {}",
                matches!(other, Ok(ServerEvent::Started { .. }))
            ),
        }
        tx2.send(ServerCmd::Stop).ok();
        let _ = Path::new("/music/a.flac");
    }

    #[test]
    fn saved_pairing_reconnects_after_remote_restart_on_stable_port() {
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let addr = format!("127.0.0.1:{port}");
        let base = std::env::temp_dir().join(format!("snapview-stable-{}", rand::random::<u64>()));
        let server_store = Store::new(base.join("server"));
        let client_store = Store::new(base.join("client"));
        let (lib, _id) = sample_library();

        let (stx, srx) = spawn_server(server_store.clone(), &addr, 0, None);
        let code = match srx.recv_timeout(Duration::from_secs(5)) {
            Ok(ServerEvent::Started {
                addr: got, code, ..
            }) => {
                assert_eq!(got, addr, "server must bind the requested stable port");
                code
            }
            _ => panic!("server 1 did not start"),
        };
        let (ctx, crx) = spawn_client(client_store.clone(), None);
        ctx.send(ClientCmd::Connect {
            addr: addr.clone(),
            method: AuthMethod::Code(code),
            payload: Some(ClientPayload {
                library: lib.clone(),
                folder_label: Some("music".into()),
                has_folder: true,
            }),
            state: follower_state(),
        })
        .unwrap();
        wait_connected(&crx);
        let paired = client_store
            .load_paired_remotes()
            .into_values()
            .next()
            .expect("pairing saved");
        assert_eq!(paired.last_addr, addr);
        let token = paired.token;

        // Remote stops: client disconnects.
        stx.send(ServerCmd::Stop).unwrap();
        let mut stopped = false;
        while let Ok(ev) = crx.recv_timeout(Duration::from_secs(5)) {
            if matches!(ev, ClientEvent::Disconnected(_)) {
                stopped = true;
                break;
            }
        }
        assert!(stopped, "client must see the remote stop");
        std::thread::sleep(Duration::from_millis(150));

        // Remote restarts on the same store and the same (stable) address.
        let (stx2, srx2) = spawn_server(server_store.clone(), &addr, 0, None);
        match srx2.recv_timeout(Duration::from_secs(5)) {
            Ok(ServerEvent::Started { addr: got, .. }) => {
                assert_eq!(got, addr, "restart must keep the stable port")
            }
            _ => panic!("server 2 did not start on the saved address"),
        }

        // Connecting to the saved pairing (address + token) needs no code.
        ctx.send(ClientCmd::Connect {
            addr: addr.clone(),
            method: AuthMethod::Token(token),
            payload: Some(ClientPayload {
                library: lib,
                folder_label: Some("music".into()),
                has_folder: true,
            }),
            state: follower_state(),
        })
        .unwrap();
        wait_connected(&crx);
        stx2.send(ServerCmd::Stop).ok();
        ctx.send(ClientCmd::Shutdown).ok();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn eager_cover_recheck_purges_stale_cache_on_every_connect() {
        let (server_store, client_store, server_tx, server_rx, addr, code) =
            start_server("cover-recheck");
        let (lib, id) = sample_library();
        // The sample track's file does not exist, so every re-check reports
        // absent. Seed a stale cached cover: each connect must purge it.
        let client_id = client_store.ensure_client_id();
        server_store
            .save_cover(&client_id, id, b"stale jpeg")
            .unwrap();

        let (ctx, crx) = spawn_client(client_store.clone(), None);
        let wait_absent = |rx: &std::sync::mpsc::Receiver<ServerEvent>| {
            while let Ok(ev) = rx.recv_timeout(Duration::from_secs(5)) {
                if matches!(
                    ev,
                    ServerEvent::CoverReceived {
                        track_id,
                        bytes: None
                    } if track_id == id
                ) {
                    return;
                }
            }
            panic!("expected an eager absent cover report");
        };

        ctx.send(ClientCmd::Connect {
            addr: addr.clone(),
            method: AuthMethod::Code(code),
            payload: Some(ClientPayload {
                library: lib.clone(),
                folder_label: Some("music".into()),
                has_folder: true,
            }),
            state: follower_state(),
        })
        .unwrap();
        wait_connected(&crx);
        wait_absent(&server_rx);
        assert_eq!(
            server_store.load_cover(&client_id, id),
            None,
            "first connect must purge the stale cached cover"
        );
        let token = client_store
            .load_paired_remotes()
            .into_values()
            .next()
            .expect("pairing saved")
            .token;

        // A stale cover reappears (e.g. from an older session); a reconnect
        // with the saved token re-checks art again and purges it again.
        ctx.send(ClientCmd::Disconnect).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        server_store
            .save_cover(&client_id, id, b"stale again")
            .unwrap();
        ctx.send(ClientCmd::Connect {
            addr: addr.clone(),
            method: AuthMethod::Token(token),
            payload: Some(ClientPayload {
                library: lib,
                folder_label: Some("music".into()),
                has_folder: true,
            }),
            state: follower_state(),
        })
        .unwrap();
        wait_connected(&crx);
        wait_absent(&server_rx);
        assert_eq!(
            server_store.load_cover(&client_id, id),
            None,
            "reconnect must re-check art and purge the stale cover again"
        );
        ctx.send(ClientCmd::Shutdown).ok();
        server_tx.send(ServerCmd::Stop).ok();
    }

    #[test]
    fn background_serato_sync_reaches_remote_and_none_keeps_active() {
        let (_ss, client_store, server_tx, server_rx, addr, code) = start_server("seratosync");
        let (lib, id) = sample_library();
        let (ctx, crx) = spawn_client(client_store.clone(), None);
        ctx.send(ClientCmd::Connect {
            addr: addr.clone(),
            method: AuthMethod::Code(code),
            payload: Some(ClientPayload {
                library: lib,
                folder_label: Some("music".into()),
                has_folder: true,
            }),
            state: follower_state(),
        })
        .unwrap();
        wait_connected(&crx);

        let wait_serato = |expect_active: Option<TrackId>, expect_played: &[TrackId]| {
            while let Ok(ev) = server_rx.recv_timeout(Duration::from_secs(5)) {
                if let ServerEvent::SeratoState { active, played, .. } = ev
                    && active == expect_active
                    && played == expect_played
                {
                    return;
                }
            }
            panic!("expected SeratoState active={expect_active:?} played={expect_played:?}");
        };

        // As sent by the background forwarder when Serato stays frontmost.
        ctx.send(ClientCmd::SeratoSync {
            active: Some(id),
            played: Vec::new(),
        })
        .unwrap();
        wait_serato(Some(id), &[]);

        // A later played-only change keeps the current active track.
        ctx.send(ClientCmd::SeratoSync {
            active: None,
            played: vec![id],
        })
        .unwrap();
        wait_serato(Some(id), &[id]);

        ctx.send(ClientCmd::Shutdown).ok();
        server_tx.send(ServerCmd::Stop).ok();
    }
}

#[cfg(test)]
mod addr_tests {
    use super::parse_manual_addr;

    #[test]
    fn manual_addr_validation() {
        assert_eq!(
            parse_manual_addr(" 192.168.1.20:47822 ").unwrap(),
            "192.168.1.20:47822"
        );
        assert_eq!(parse_manual_addr("[::1]:47822").unwrap(), "[::1]:47822");
        for (input, needle) in [
            ("", "ip:port"),
            ("192.168.1.20", "port"),
            ("192.168.1.20:0", "port"),
            ("192.168.1.20:abc", "port"),
            ("0.0.0.0:47822", "0.0.0.0"),
            ("192.168.1.20:47821", "discovery"),
        ] {
            let err = parse_manual_addr(input).unwrap_err();
            assert!(
                err.to_lowercase().contains(needle),
                "{input:?} -> {err:?} should mention {needle:?}"
            );
        }
    }
}
