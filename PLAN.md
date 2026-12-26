# snapview remote connection mode — implementation plan

## 1. Goal and locked decisions

Add a LAN remote mode that lets one snapview instance drive the selection on another:

- **Remote** (“Use as remote”): the selection/control screen. In the target setup this runs on Linux. It does not need Serato or local music files.
- **Follower** (“Connect to remote”): the instance with the music library and Serato. In the target setup this runs on macOS. It sends compressed library metadata to the remote, follows the remote’s selection/view state, and drives Serato through the existing handoff flow.

Locked decisions:

1. **Camera position is not synchronised.** Selection, synced view preferences, genre weights, active track and played state are enough. Each side keeps its own scroll/camera position.
2. **Artwork is lazy.** No cover bytes go in the initial library snapshot. The remote requests small compressed thumbnails for visible tracks and caches them.
3. **One active follower at a time.** Many clients may stay paired and cached; only one may be attached. A second different client gets a clear “remote in use” error.
4. **Remote is authoritative** for selection and synced view settings: key notation, track size, artwork toggle, fold, separate key steps, hide played, genre influence and per-genre weights. The follower is authoritative for library contents and Serato-derived active/played state.
5. **Reconnection uses a saved token**, not the pairing code again. The pairing code is shown on the remote and can be regenerated; it is only needed to pair initially (or after being forgotten).
6. The remote **uses the connected client’s library** as compressed metadata (no audio or full track files). It caches the library and last session state persistently per client ID for reconnections and offline display.
7. Serato stays entirely on the follower. A remote never opens Serato or the Serato catalog. The follower’s existing handoff safety rules (frontmost Serato, settle delay, verified exact row, two-minute expiry) remain unchanged.
8. Works on Linux for the remote and macOS for the follower; standalone behaviour on both platforms must keep working.

## 2. Current codebase touchpoints

- `src/main.rs`: `App` owns all effective state (`cfg`, `lib`, `weights`, `graph`, `art`, `active`, `selected`, `played`, `scan`, `serato`, `watcher`, `search`, `settings`). `eframe::App::ui` polls workers, handles input, renders, then queues Serato handoff on selection changes.
- `src/library.rs`: `Track { path, title, artist, bpm, key, genres }`; `Library { tracks, excluded, counts }`; `scan(root)`; `cover(path)`.
- `src/canvas.rs` / `src/art.rs`: covers and played state are keyed by `Track.path`; `Art` workers read local files through `library::cover`.
- `src/settings.rs`: tabs directly edit `self.cfg`/`self.weights` and call `save_config`/schedule `save_at`.
- `src/serato.rs`: Serato watcher/handoff, with `objc2-app-kit` and a Swift bridge built by `build.rs`.
- `src/graph.rs` / `src/config.rs` / `src/music.rs`: layout is independent of camera sync; weights already validate in `config::weights`.
- Linux blockers: `build.rs` always runs `xcrun swiftc` and `codesign`; `objc2-app-kit`/`objc2` are unconditional dependencies; `serato.rs` is always compiled; `eframe` is built with `default-features = false` without `x11`/`wayland`.
- The app is a binary crate (no `lib.rs`); new module tests and loopback integration tests live under `src/remote/` behind `#[cfg(test)]`.

## 3. Roles, authority, and state ownership

| Concern | Authority | Sync |
| --- | --- | --- |
| Library contents, metadata | Follower | Follower → remote on every authenticated connection (compressed snapshot) |
| Selection (deselect, click, search result, Esc) | Remote | Remote → follower immediately |
| View preferences + genre weights | Remote | Adopted from follower on attach, then remote → follower on edits |
| Active track, played set | Follower (Serato watcher) | Follower → remote on change |
| Camera / scroll position | Each instance locally | Not synced |
| Artwork bytes | Follower’s files | Remote requests lazily per visible track |
| Pairing, connected status | Remote hosts; follower initiates | Auth/status messages |

Important consequences:

- A remote with no attached client shows its last cached client library read-only. With no cache it shows a waiting screen with the pairing code. Its own local library/config are preserved but not used while serving.
- While following, the follower mirrors selection and synced view settings, while its own active/played state continues to come from its own Serato watcher. On reconnect, the remote adopts the follower’s current state; once attached, remote changes flow one way.
- Existing activation semantics are preserved: when Serato changes the active track, selection is cleared (`App::activate`). The follower clears its local selection on a Serato active change, reports the new active/played state, and the remote treats an **active-ID change** as activation (sets active, clears its selection, and sends `SetSelection(None)`). A played-only change never clears selection. Initial attach adopts `selected` as-is without clearing it.
- Selecting a track on the remote never loads or plays anything automatically. The follower receives the selection and queues the existing verified Serato handoff; loading remains manual.

## 4. User experience and settings

Add a **Remote** tab to Settings (visible on all platforms), placed before About. On non-macOS, omit the Serato tab; if `Tab::Serato` is somehow selected on Linux, fall back to Library.

### 4.1 Mode controls

The Remote tab has two primary actions when standalone:

- **Use as remote** — immediately switches to Serving mode (disabled while a local scan is running; stop/finish scanning first).
- **Connect to remote** — opens the connection panel and starts a LAN scan. The app remains Local until authentication succeeds.

Modes are mutually exclusive: stop serving before following, and disconnect before serving.

### 4.2 Remote (Serving) panel

Shown while “Use as remote” is active:

- Status: “Remote is on”.
- Large monospaced 8-digit pairing code, formatted `1234 5678`, with a **New code** button. A new code is generated every time serving starts and on demand; existing paired tokens keep working.
- Local addresses and TCP port for manual connection, plus firewall hint.
- **Paired clients** list: name, Connected / Offline, cache track count, last seen, and actions:
  - **Disconnect** on the active client (kicks it; pairing/cache kept).
  - **Forget** (removes pairing, token and cached library/covers; disconnects first if active).
- **Stop remote** button.

When the remote has no attached client, a cache for the last attached client is shown read-only (browsing/panning allowed, selection/search/synced settings disabled). If there is no cache, the central panel shows a waiting state with the remote name, pairing code and short instructions instead of “Choose your music library”. The pairing code should therefore be visible without opening Settings.

While a client is attached, the canvas, search and Appearance/Compatibility settings operate on that client’s library/session. Library tab shows client-supplied stats and exclusions read-only. The header gets a clickable indicator: `Remote · <client> connected`, `Remote · offline cache`, or `Remote · waiting`.

### 4.3 Connect to remote panel

Available while Local or while viewing the panel:

- Discovery list from a LAN scan: remote name, address, paired/in-use badges. **Scan again** button; scanning shows a spinner. Saved pairings are also listed with **Connect** / **Forget** even when not currently discovered.
- Selecting an unpaired remote reveals a pairing-code field and **Pair & connect**. Selecting a saved/paired remote connects with its token; if the remote reports `NotPaired` (forgotten/rotated server record), clear/mark the token invalid and prompt for the code.
- Manual fallback: `host:port` field + Connect for networks where UDP discovery is blocked.
- Errors inline: wrong code, rate limited, remote in use, protocol mismatch, unreachable, etc. Pairing/connect attempts can be cancelled.

While connecting, local library/view/selection edits are locked to keep the initial state consistent; failure returns to the panel. After auth the app enters Following mode. While following the panel shows remote name/address, Connected / Reconnecting / Disconnected status, and **Disconnect**. Header indicator mirrors this (`Following <name>` or warning-styled `Reconnecting to <name>…`); clicking opens the Remote tab.

### 4.4 Behaviour while following

- Canvas is view-only for selection: click selection and search are disabled. Camera pan/recenter remains local-only (not transmitted); activation/config rebuilds still recenter locally as today.
- Appearance and Compatibility controls are disabled with a note that the remote controls them. Synced view fields/weights are updated by `SetView` and persisted on the follower (global `settings.toml` and the folder’s `.snapview.toml`, with existing debounce).
- Library tab is read-only; folder picker and rescan are disabled. The follower’s Serato tab remains local and editable. On Linux the Serato tab is absent.
- Local Serato watcher/handoff continue. New remote selection differences trigger the existing handoff block at the end of the frame. Escape closes dialogs but does not clear the remote selection.
- `Cmd+R`, folder opening and other library mutations are ignored while serving or following. `Cmd+F` is ignored while following.

## 5. Data model and identities

### 5.1 Stable track IDs

Add `TrackId` (128-bit, serialized as 32 lowercase hex chars), computed as the first 128 bits of SHA-256 over the canonical local path bytes. Store it in `Track.id` during `library::scan` and derive it identically when comparing cached data. It survives rescans/restarts as long as the path is unchanged.

- Add a `TrackId -> index` lookup (`Library::index_of`, backed by a `HashMap` rebuilt whenever tracks are replaced).
- Refactor `played` from `HashSet<PathBuf>` to `HashSet<TrackId>`. The local Serato watcher still yields paths; `App` maps them through the current library and ignores unknown paths. Remote state uses IDs directly.
- Remote-side `Track`s are constructed from wire metadata with an empty `PathBuf`; remote code must never call file loading, Serato or local-cover functions for them. Artwork and identity go through `TrackId`, not `path`.
- All protocol selection/active/played values are `TrackId`s. Indices never cross the network.

### 5.2 Shared view types

Introduce protocol/session value types, converting to/from the existing flat `Config` fields so `settings.toml` and `.snapview.toml` formats stay compatible:

- `ViewPrefs { notation, size, art, fold, separate_steps, hide_played }`.
- `ViewState { prefs: ViewPrefs, weights: Weights }`.
- `Weights` keeps its existing serde representation (`version`, `influence`, `weights`). Validate with the same rules as `config::weights`: version 1, influence finite in `0..=1`, each weight finite in `0..=2`.

### 5.3 Wire library

`WireLibrary` JSON (compressed with gzip, level ~6):

- `folder_label: Option<String>` (display name only; no need for full local path).
- `tracks: Vec<WireTrack { id, title, artist, bpm, key: { wheel: 0..12, minor: bool }, genres: Vec<String> }>`.
- `excluded: Vec<WireExcluded { name, reason }>` (file name / relative label + existing exclusion reason; no absolute paths).

Genre counts are recomputed remotely from tracks. All fields have explicit bounds/validation before constructing `Library`/`Track`: finite BPM > 0, wheel < 12, non-duplicate IDs, bounded string/list/count sizes, total payload limits. Invalid snapshots are rejected while keeping the previous cache/library.

Fingerprint = SHA-256 hex of the uncompressed JSON snapshot bytes. It is used for cache identity/skip-swap and diagnostics.

## 6. Library upload, validation, and persistent cache

### 6.1 Follower upload

- When a connection is initiated, capture a metadata clone of the follower’s library and build/compress the snapshot on the client worker thread (not the UI thread). Reuse the compressed bytes for automatic reconnects while the library is unchanged.
- If `cfg.folder` is set, send the snapshot on every authenticated connection, including reconnects (even if identical; the remote can compare fingerprints and avoid swapping). If no folder is loaded, send `NoLibrary` instead so the remote keeps its existing cache and shows “Client has no library loaded”; a folder with zero eligible tracks is a legitimate empty snapshot.
- Library metadata is never mutated while connecting/following (controls locked), so the captured snapshot remains current; if the connection fails, normal editing resumes.

### 6.2 Remote receive path

- Frame reception, gzip decompression, JSON parsing, validation and disk persistence run on worker threads. Emit a UI event only with the decompressed/validated `Library` (or an error/notice).
- If a cache for this client exists, load it before accepting the fresh snapshot so the remote has something to display immediately. On startup in Serving mode, preload the last attached client’s cache before starting discovery/accepting clients, then show it as the offline library.
- On fresh snapshot:
  - Persist the compressed snapshot atomically under the client cache.
  - If the fingerprint matches the current cache, keep the existing in-memory library (just acknowledge).
  - Otherwise swap in the new library, remap selected/active/played by `TrackId` (state messages that arrived before the swap are queued/pending), and reset/rekey artwork cache as needed.
  - Ignore events from a stale connection generation (see §7.5).
- Cache writes are atomic (`tmp` + sync + rename), similar to `config::save`.

### 6.3 Cache layout and lifecycle

Relative to `ProjectDirs::data_dir()`:

```
remote/identity.json                          # remote_id, name, paired clients (id, name, token, paired_at), last_client_id
remote/clients/<client_id>/library.gz         # latest compressed WireLibrary
remote/clients/<client_id>/state.json         # last ViewState, selected/active/played IDs, last_seen, client_name, track_count
remote/clients/<client_id>/covers/<track_id>.jpg  # lazily fetched cover cache
client/identity.json                          # client_id, generated once
client/paired.json                            # remote_id -> { name, token, last_addr, paired_at }
```

- `<client_id>` and `<track_id>` are validated as 32 lowercase hex chars before any filesystem path is built.
- Token-bearing files are written with mode `0600` on Unix; directories under `data_dir()` are created as needed.
- `last_client_id` is updated on attach and determines the offline library shown at next start. A client reconnecting is switched to its own cache.
- **Forget** removes pairing + token + entire client cache directory. Pairing a known `client_id` again rotates the token but keeps/reuses the cache.
- Corrupt/missing cache files are treated as “no cache” and reported inline; they must not prevent serving.
- `state.json` persists the remote session’s view prefs/weights/selection/active/played with a short debounce and on exit/stop; library persistence happens on receipt. Local machine settings are never overwritten by cached client state.

## 7. Discovery, protocol, pairing, and connection lifecycle

### 7.1 Discovery (UDP)

- Fixed discovery port `47821/UDP`; protocol version `1`. Follower binds an ephemeral UDP socket, enables broadcast, sends a small query `{ magic, version, client_id }` to limited broadcast `255.255.255.255:47821` and directed subnet broadcasts (enumerate interfaces), then collects replies for ~1.5–2 seconds and dedupes by `remote_id`.
- Serving remote binds `0.0.0.0:47821` and answers unicast with `{ magic, version, remote_id, remote_name, control_port, paired_for_client, busy }`. No library or secret data is sent. Control TCP listener binds `0.0.0.0:0`; its assigned port is advertised.
- Discovery runs on its own thread; UI receives scan results as an event. Scans are manual/on opening the connect panel (“Scan again”), not continuous.
- Manual `host:port` connection bypasses discovery using the info shown in the remote’s settings. Use small cross-platform crates (`if-addrs` for interface addresses, `hostname` for default names).

### 7.2 TCP framing

One long-lived TCP connection per active follower (`set_nodelay(true)`). Each frame:

```
u32 big-endian frame_len (includes kind)
u8 kind
body[frame_len - 1]
```

Kinds:

- `Control` (1): JSON-encoded `Message`.
- `Snapshot` (2): JSON `SnapshotHeader { fingerprint, uncompressed_len, track_count }` length-prefixed, then gzip bytes.
- `Cover` (3): JSON `CoverHeader { track_id, present }` length-prefixed, then JPEG bytes when present.

Limits: control frame ≤ 1 MiB; compressed snapshot ≤ 32 MiB; uncompressed snapshot ≤ 128 MiB; max tracks 100 000; max covers 512 KiB; reasonable per-string/list caps. Reject oversize frames before allocation and abort/decompress with hard limits to prevent memory abuse. Frame read/write helpers are shared by both ends.

### 7.3 Control messages

Authentication:

- Follower → remote: `Hello { protocol_version, client_id, client_name }`.
- Remote → follower: `AuthOk` only after authentication (or `AuthErr { code, message }`, then close). Protocol mismatch is rejected before auth.
- Follower → remote: `Authenticate { method: Token(String) | Code(String) }`.
- Remote → follower on success: `AuthOk { remote_id, remote_name, token: Option<String> }`; `token` is present only when a code pairing created/rotated a token.

Session (after `AuthOk`):

- Follower → remote, initial: `ClientState { view: ViewState, selected: Option<TrackId>, active: Option<TrackId>, played: Vec<TrackId> }`.
- Follower → remote, initial or reconnect: `Snapshot` frame, or `NoLibrary`.
- Follower → remote, changes: `SeratoState { active: Option<TrackId>, played: Vec<TrackId> }`.
- Remote → follower: `SetSelection(Option<TrackId>)`, `SetView(ViewState)`.
- Remote → follower: `CoverRequest { track_id }`; follower replies with a `Cover` frame (`present=false` when no cover).
- Both ways: `Ping` / `Pong` (every 2 s; timeout ~6 s, plus read timeouts), `Goodbye { reason }`, and non-fatal `Notice { message }` for diagnostics (e.g. invalid snapshot, cover failure, cache write error). Non-fatal errors keep the connection/cache intact where possible.

Codes for `AuthErr`: `ProtocolMismatch`, `NotPaired` (unknown client/token), `BadCode`, `RateLimited`, `Busy`, `Internal`.

### 7.4 Pairing and authentication rules

Remote identity: random 128-bit `remote_id`, generated once and persisted; display name defaults to hostname. Paired record: `client_id` (random 128-bit, generated once on client), client name (hostname, refreshed at hello), random 256-bit token, paired timestamp.

- Pairing code: random 8 digits, generated when serving starts and on **New code**; never persisted. Display grouped. Only checked on code pairing.
- Code pairing when no other active client: create/update pair record, rotate/generate token, keep any existing cache for that `client_id`, return token in `AuthOk`. Client saves `{ remote_id, remote_name, token, last_addr }`. If token with that client ID existed before, it is rotated.
- Token reconnect: valid if `client_id` is paired and token matches. No code needed. `NotPaired` tells the client to drop/mark the saved pairing invalid and require a code.
- One active follower: a different `client_id` authenticating while an active client is attached gets `Busy` (regardless of token/code). A connection for the **same** `client_id` with the valid token supersedes the old connection (closes it) so a half-open connection after network loss does not block reconnection.
- Rate limiting: failed code attempts are limited globally (e.g. 5 per 30 s, rejecting with `RateLimited`); token reconnects are not blocked. Compare code/token without leaking timing where practical.
- After auth, the connection handler immediately loads the client’s cache (if not already preloaded), emits attach/status events, then processes frames. Messages can arrive before the fresh snapshot swaps the library; keep pending IDs and apply when the library is current.
- Connection generation (`session_generation`) is incremented per attach; all events carry client ID + generation and are discarded if stale.

### 7.5 Disconnect, kicking, and reconnection

- Explicit **Stop remote** sends `Goodbye { reason: Stopped }` to the active follower, then closes listener/sockets. Active status becomes offline; pairing/cache remain.
- Remote **Disconnect** sends `Goodbye { reason: Kicked }`; **Forget** sends `Kicked` then removes record/cache.
- On `Kicked`/`Stopped` (or explicit follower Disconnect), the follower returns to Local control without auto-retrying. Local synced view state/weights from the last `SetView` remain.
- On transport loss/timeouts while following, the follower shows `Reconnecting…` and retries the saved remote with its token using backoff (e.g. 1 s → 2 s → 3 s cap) until reconnected or explicitly disconnected. Its library snapshot and latest Serato state are resent on re-auth.
- Remote marks a client offline on timeout/close; its cached library remains displayed as the offline library. Starting serving again loads that cache immediately, and a returning follower re-authenticates with its saved token.

## 8. State synchronisation flows

### 8.1 Attach / reconnect sequence

1. Follower authenticates with token or code.
2. Remote reserves the active slot, preloads that client’s cache if available, and switches the effective session to the client’s cached library (or waiting/empty state). Header shows connected.
3. Follower sends `ClientState` with its current view state, selection, active and played IDs, then the fresh compressed snapshot (unless `NoLibrary`).
4. Remote **adopts** `ClientState` for the session: sets view prefs/weights, selection, active and played directly (no activation-clear, no handoff echo). Pending IDs are applied when the snapshot/library is current.
5. Remote now drives selection and synced view state; follower emits only `SeratoState` updates.

If the remote’s offline cache differed, step 4 replaces it. On resume after a network drop, the follower resends its current bundle (snapshot reused if unchanged), so both converge again.

### 8.2 Remote → follower

- Selection changes (canvas click, deselected, search result select, Esc, activation-clear): update remote UI, send `SetSelection`. No camera data is sent.
- Synced preference/weight edits (Appearance/Compatibility controls): update effective remote session state, mark cache dirty, send `SetView` as one bundle.
- Follower applies `SetView` to its effective cfg fields + weights, calls `save_config()` and schedules the existing weights debounce save; sets graph dirty and resets `graph.height` when track size changes. These are the follower’s own settings/weights, so persisting them is correct.
- Follower applies `SetSelection` if the ID exists in its library (ignore unknown IDs; a fresh snapshot/reconnect will reconcile). No camera change.
- At the end of the frame, if effective `selected` changed to `Some(i)` while mode is Local or Following, the existing handoff block queues `serato.request(path)`. Initial attach/reconnect sends values equal to local state, so no spurious handoff. Deselect does not cancel an existing queue (matching current behaviour).

### 8.3 Follower → remote

- Serato watcher updates continue while following:
  - Active change (new latest path found in library): call existing local activation (sets active, clears local selection, dirty), then send `SeratoState { active, played }`.
  - Played-only change: update local played, dirty if `hide_played`, send full played ID set.
  - Unknown watcher paths remain ignored quietly.
- Remote applies `SeratoState`:
  - Initial attach adoption (before live phase) never clears selection.
  - Live active-ID change: apply activation semantics (active index, clear selection, dirty); mark cache dirty; send `SetSelection(None)` so the follower clears its selection. This also triggers any graph rebuild/recenter locally; camera stays local.
  - Played change: update played set; dirty if `hide_played`; do not clear selection.
- Remote sends `SetView` independently; active/played never flow remote → follower (except echo `SetSelection(None)`).

### 8.4 Lazy artwork

- `Art` is refactored from `PathBuf` file loading into a texture/pipeline manager keyed by `TrackId` with a cover source:
  - Local/follower source: worker receives `(TrackId, PathBuf)` resolved from the current library map, calls `library::cover`, returns RGBA (current behaviour).
  - Remote source: on cache miss for a visible track, check disk cover cache; if online request `CoverRequest` (dedupe in-flight, bounded concurrency), otherwise show placeholder key circle. Incoming cover frames are JPEG-decoded/validated off the UI thread, written to the client’s `covers/<track_id>.jpg` cache, and inserted into the texture LRU. Missing results are negative-cached in memory for the session to avoid request loops.
- Follower serves `CoverRequest` on its network worker: validate ID against current library, read via `library::cover`, encode 256×256 JPEG quality ~80, reply. Use a small worker/LRU so connection/UI threads never block on file I/O; replies are ignored if generation changed.
- Changing active library/mode clears the texture cache (or uses client-scoped keys) so covers never leak between clients. If `art` is disabled, no cover requests are made.

## 9. App integration, mode state, and lifecycle

### 9.1 Effective state and mode state

Keep the existing `App` fields as the **effective** state rendered by canvas/footer/search/settings, and add a `remote` controller plus an explicit mode:

```rust
enum RemoteMode {
    Local,
    Serving(ServingState),
    Following(FollowingState),
}
```

- `ServingState` stores: saved `LocalSnapshot` (local `lib`, `weights`, copied local `ViewPrefs`, `active`, `selected`, `played`, pending local `save_at` handled before switch), server handle, active client ID/name/connected flag, session IDs (`selected_id`, `active_id`), pending IDs until snapshot, cache-save debounce.
- `FollowingState` stores: client worker handle, remote identity/address, connection status (connecting/connected/reconnecting), last known remote selection/view, attempt/session generation.
- Entering **Serving**: allowed only from Local with no scan running. Flush local pending saves first. Save `LocalSnapshot`; clear local Serato handoff queue (`serato.clear()`); clear search; start server worker. Effective fields are populated from the server’s `CacheLoaded`/`Attached`/session events, not the local library. Mode-specific persistence prevents session values from hitting the remote machine’s settings.
- Leaving **Serving** (Stop remote): stop workers; on exit flush server cache; restore `LocalSnapshot` into effective fields; recreate/reset art source; rebuild graph dirty; re-sync local watcher state (`latest`/played) normally. Local config/folder/weights remain untouched on disk.
- Entering **Following**: connection starts while Local; UI locks mutations relevant to the initial bundle (library/view/selection); on `AuthOk` switch to Following and clear any local Serato queue. `lib` stays the follower’s own library. `SetView` updates effective cfg view fields/weights and persists them; `SetSelection` updates selected. Active/played remain local Serato-driven.
- Leaving **Following** (explicit Disconnect → return Local): flush pending weights; keep last synced view/weights/selection as local state (they are already the client’s persisted settings); unlock UI. If auth never succeeded, just unlock and stay Local.
- `cfg.folder` and `cfg.serato` are never overwritten by remote view state.

### 9.2 Mode-aware persistence and guards

- `save_config()`: in Local/Following saves client settings normally (Following only changes synced view fields which are persisted by design); in Serving must not persist effective session view fields into the remote machine’s `settings.toml` (no-op/guard).
- `flush()` (`weights`):
  - Local: existing save to `cfg.folder/.snapview.toml`.
  - Following: save remote-synced weights to the follower’s folder `.snapview.toml` (valid; remote edits are intended to persist here).
  - Serving: never write session weights to the remote’s local folder; instead persist the active client’s `state.json` cache.
- `on_exit`: stop remote controller, flush the appropriate target (Local/Following weights, Serving cache), close connections.
- Disable `open()`, folder picker, rescan and mode switches that would conflict with an in-flight scan; drop/ignore any stale scan event if mode changed.
- Settings handlers for Appearance/Compatibility stay on `self.cfg`/`self.weights`, with mode checks: editable in Local/Serving (Serving edits session + sends `SetView` + marks cache), disabled in Following. Genre table is rebuilt from effective library counts on mode/library change.

### 9.3 Polling and frame order

Extend `App::ui` roughly as:

1. Capture `previous_selected = self.selected` **before** applying remote or watcher updates.
2. `self.remote.poll(ctx)` drains worker events into effective state/mode transitions (library, attach/detach, view/selection, cover inserts, statuses/errors).
3. Poll scan receiver only when it should affect effective state (Local; following/connecting keeps scan locked).
4. Poll Serato watcher per mode (Local existing; Following map/forward; Serving ignore for effective state but still drain and keep queue clear).
5. `serato.refresh()`.
6. Mode-aware save debounces; then `shortcuts`/header/footer/warnings/canvas/search/settings with following/serving input gating and header indicator.
7. Existing handoff block at the end only when mode is Local or Following and `cfg.serato` is true; remote-originated selection difference triggers it naturally.
8. Worker threads call `ctx.request_repaint()` after emitting events so status changes appear promptly.

`Search` stays local to effective library; it is openable on remote while attached (selection + dirty) and disabled while following. Genre filter table and footer code need no protocol changes once effective state is swapped.

### 9.4 Remote controller and workers

`RemoteController` owns mode/UI state and channel endpoints to detached threads (same pattern as scan/watcher/art); no async runtime. Workers never hold egui state; they exchange commands/events over `mpsc` and operate on owned/cloned data.

- **Server worker(s):** UDP responder; TCP listener/accept; per-connection reader/writer; decompression/validation/cache workers. Shared state behind mutexes for pairing records, active slot, rate limiter, current connection writer, generation. UI commands: start/stop, `NewCode`, `DisconnectClient`, `ForgetClient`, `SetSelection`, `SetView`, `RequestCover`, `PersistState`. Events: `CacheLoaded`, `Attached { client info, cache?, generation }`, `Detached { generation, reason }`, `ClientsChanged`, `ClientView { target, view }`, `ClientSelection`, `SeratoState`, `LibraryReady { generation, library, fingerprint }`, `CoverData`, `Notice/Error`, `Started`.
- **Client worker:** discovery scan command/events; connect/auth with saved token or code; auto-reconnect with backoff; writer queue for `ClientState`, snapshot, `SeratoState`, cover replies; reader loop for `SetSelection`/`SetView`/`CoverRequest`/ping. UI commands: `Scan`, `Connect { discovery info or addr, method }`, `Disconnect`, `UpdateSerato { active, played }`, `Shutdown`; events: `Discovered`, `Connecting`, `Connected`, `AuthFailed`, `Reconnecting`, `Disconnected`, `RemoteView`, `RemoteSelection`, `Notice/Error`.
- Connection threads detect timeout/heartbeat failure and emit disconnect/reconnect events; explicit disconnect/stop closes sockets via drop/channel. Cover work runs on dedicated workers with bounded queues; stale generation events are discarded in the controller before reaching `App`.

## 10. Linux enablement

1. **`build.rs`**: only run `xcrun swiftc`/`codesign` and emit `SERATO_BRIDGE` when `CARGO_CFG_TARGET_OS == "macos"`. On other targets do nothing (no Swift/plist files required).
2. **`Cargo.toml`**:
   - Move `objc2`/`objc2-app-kit` under `[target.'cfg(target_os = "macos")'.dependencies]`.
   - Add `"x11"` and `"wayland"` features to `eframe` (currently disabled by `default-features = false`). Keep `rfd` defaults (xdg-portal/wayland on Linux).
   - Add small cross-platform deps: `serde_json`, `flate2` (Rust backend gzip), `sha2`, `hostname`, `if-addrs`. No async runtime or native TLS dependency.
3. **`serato` module split**: compile the real implementation only on macOS. On other targets compile a stub exposing the same API (`Integration { clear, request, refresh, status }`, `Watcher { spawn, refresh, latest, played }`), plus `SUPPORTED: bool`. The stub clears/no-ops handoff requests, its watcher never yields data, and its status can explain “Serato is macOS only”. Keep existing macOS Serato tests under macOS cfg.
4. **UI gating for non-macOS**: hide the Serato tab and header indicator; guard handoff/watcher flow with `serato::SUPPORTED`; tab fallback if Serato was selected. Remote/following logic must not depend on Serato (remote ignores it; a Linux follower simply reports empty active/played and never handoffs).
5. **Platform text/paths**: `ProjectDirs` already provides Linux config/data dirs; add a shortcut-label helper (`⌘` on macOS, `Ctrl` on Linux) for header/Search/About text. Hiragino font loading is already conditional; egui’s default fonts work on Linux. `config::global()` and existing `.snapview.toml` logic remain cross-platform.
6. **Docs**: README gains Linux build/run prerequisites (Rust toolchain, X11/Wayland, graphics drivers/Vulkan or GL fallback), remote mode setup, fixed UDP port/firewall notes, one-active-follower/single-client limit, metadata-only transfer, plaintext LAN note, cache location, and clarifying Serato is macOS-only.

## 11. Proposed code layout

New `src/remote/` module (registered in `main.rs`):

- `mod.rs`: public `RemoteController`, mode/status types, commands/events, `poll(ctx)` dispatch, integration helpers for `App`.
- `protocol.rs`: constants, `TrackId`, `ViewPrefs`, `ViewState`, wire library/messages, framing (length/kind/header+bytes), encode/decode, size limits.
- `snapshot.rs`: `Library` ↔ `WireLibrary`, gzip compress/decompress with limits, fingerprint, metadata validation, client/library payload builders.
- `store.rs`: `ProjectDirs` paths, validated hex IDs, atomic cache/pairing/identity persistence, permissions, cache load/delete, cover file cache.
- `discovery.rs`: UDP query/response packets, scan thread, server responder socket/thread, interface address enumeration.
- `server.rs`: serving worker state, TCP accept/auth/session handling, pairing table/rate limiter, active slot/generation, cache preload, snapshot worker, cover request/reply, commands/events.
- `client.rs`: discovery/connect/pair/token auth/reconnect worker, snapshot reuse, writer/reader loops, cover service worker, commands/events.
- `tests` (inside modules): protocol/snapshot/store unit tests and loopback server/client integration tests.

Existing files changed:

- `Cargo.toml`, `build.rs`, `src/serato.rs` (+ stub), `src/library.rs` (`TrackId`, index lookup, wire metadata helpers), `src/config.rs` (view-prefs conversion helpers, tests still pass), `src/main.rs` (module/mode/controller wiring, polling, header/waiting/state guards, handoff gating, `on_exit`), `src/settings.rs` (Remote tab, mode gating/read-only states), `src/canvas.rs` (ID-keyed art/played, following/serving input gating, offline read-only), `src/art.rs` (texture manager + cover sources), `src/music.rs` (key/wire helpers if useful), `README.md`.
- `graph.rs` should need little/no change beyond tests/construction updating for `Track.id`; layout stays driven by effective state.

## 12. Robustness, security, and edge cases

- **Security/privacy:** pairing code gates access but traffic is plaintext on the LAN (document clearly). No audio/files or filesystem paths beyond display names/relative exclusion labels are sent. Tokens/identity files are `0600`. Validate hex IDs before cache paths; reject malformed/oversized frames and snapshots; rate-limit code attempts; cap pending connections; never let a remote cause Serato loads/plays beyond the existing user-driven selection handoff.
- **Single-active races:** active-slot check + token validation under shared state; same `client_id` may supersede stale connection, different ID gets `Busy`; stale generations ignored.
- **Pairing/reconnect edge cases:** remote forgotten client while follower offline → token rejected next time, UI prompts code; remote restarted → existing pair tokens valid, code changes, cache loads, follower auto-reconnects; client network drop → auto-reconnect/backoff, active old connection cleaned by heartbeat; explicit kick/stop does not auto-retry; wrong/regenerated code shows inline error and keeps discovery usable; remote busy rejects second client without disturbing active one.
- **Library edge cases:** empty folder → valid empty snapshot; no folder → `NoLibrary` keeps cache; scan running blocks switching modes and is never applied to remote effective state; corrupt cache → ignored as no cache, fresh snapshot repairs it; fresh snapshot missing selected/active IDs → clear selected, remap/clear active and wait for follower state; duplicate/invalid tracks rejected; cache disk errors reported without losing in-memory session.
- **State edge cases:** attach adoption never handoffs/clears; live active change clears selection both sides (echo-ignore); played-only changes don't clear selection; remote edits disabled offline; follower edits disabled while following except Serato/local camera; following disconnect keeps persisted view/weights; serving stop restores remote’s local library/config without overwriting them; exiting while serving never flushes session weights into the remote’s local `.snapview.toml`.
- **Artwork edge cases:** missing cover returns `present=false`; offline/unrequested covers show placeholders without spamming requests; switch client clears/rekeys textures; stale cover replies dropped; cover cache failures are non-fatal; art off makes no requests.
- **Network/environment:** multi-interface/VPN networks may block broadcast → manual `host:port` fallback; macOS local-network permission/firewall prompts and Linux firewall ports documented; IPv4 LAN is the target (IPv6/mDNS out of scope for v1).

## 13. Testing and verification

### Automated

- `protocol.rs`: frame encode/decode roundtrips, oversize/truncated frame rejection, control message JSON roundtrips, `TrackId` determinism/hex validation, `ViewState`/weights validation.
- `snapshot.rs`: `Library` ↔ `WireLibrary` + gzip roundtrip, fingerprint stability, decompression bomb/uncompressed-size/track-count/string/BPM/key/duplicate-ID validation, excluded/count reconstruction, empty snapshot.
- `store.rs`: atomic save/load for identity/pairings/cache/covers, corrupt files ignored, invalid IDs can’t escape cache directory, forget deletes cache, token files permissions on Unix.
- `discovery.rs`: query/response packet validation/roundtrip and dedupe (no live network assumptions in unit tests).
- **Headless loopback integration tests** (server/client workers bound to `127.0.0.1:0`, temp cache dirs, channels; no egui): pairing with correct/incorrect code + rate limit; token reconnect; reconnect after remote restart loads cache before fresh snapshot; second client `Busy`; same-client stale takeover; one-active enforcement; snapshot upload/validation/persistence; `SetSelection`/`SetView`/`SeratoState` flow including activation-clear echo; `NoLibrary`; forget/unpair; stale generation ignored; cover request/reply/disk cache; `Goodbye` kick/stop versus transport-drop reconnect.
- App-level pure helper tests: mode transitions/local snapshot restore guards, ID remapping on library replace, played ID mapping, selection handoff trigger conditions.
- Existing tests updated for `Track.id`/`HashSet<TrackId>` and must continue passing.

### Manual end-to-end (target setup)

1. Linux standalone builds/runs with remote UI and no Serato tab; macOS standalone behaves exactly as before.
2. Linux “Use as remote” shows code; macOS follower discovers it, pairs with code; remote receives library snapshot and renders tracks/counts; cached files exist.
3. Remote selects a track → follower selects it and queues verified Serato handoff → focus Serato/load → follower reports active/played → remote highlights active, italics played, updates when deck changes. Remote cannot auto-load/play.
4. Remote changes notation/size/art/fold/separate steps/hide played/genre weights → follower mirrors and persists; follower sync controls are disabled. Camera pan on each side stays local.
5. Remote scrolls through tracks and sees lazy covers fetched on demand; disabling artwork stops requests; covers cache on disk.
6. Disconnect/kill network → follower reconnects automatically via token, remote loads cached library immediately; restart remote app → cache shows at startup with new code, follower reconnects with old token; wrong code/busy second client/forget all show expected states.
7. Stop remote → follower returns to Local; remote restores its own local library/config and weights intact.

### Checks

Run on macOS: `mise exec -- cargo fmt --check`, `mise exec -- cargo test`, `mise exec -- cargo clippy --all-targets -- -D warnings`. Also run Linux `cargo check`/`test`/`clippy` (Linux container/VM or the test laptop) and execute the manual Linux-remote ↔ macOS-follower flow. Update README before finishing.

## 14. Implementation order

1. **Linux groundwork first**: gate `build.rs`/objc deps, add `serato` stub and UI/non-mac guards, enable `eframe` x11/wayland features, platform shortcut labels. Verify macOS baseline checks and Linux compile/test before layering networking.
2. **Identity + data model**: `TrackId` and `played` refactor, library lookup, `ViewPrefs`/`ViewState` conversion, wire library, gzip snapshot/fingerprint/validation + unit tests. Keep standalone behaviour green.
3. **Protocol + persistence + discovery**: framed messages/limits, cache/pairing/identity store, UDP packets/threads + tests.
4. **Headless server/client workers**: pairing/token auth/rate limit, single-active/generation handling, snapshot upload/cache preload/reconnect, selection/view/Serato state sync, cover request/reply protocol hooks, loopback integration tests.
5. **App + UI integration**: Remote tab, mode state machine, effective state swap/restore and persistence guards, Remote/Following header states, waiting/offline screens, input/settings gating, handoff/watcher flows, cover protocol wiring.
6. **Lazy artwork**: refactor `Art` around `TrackId`/cover sources, remote disk cover cache and client cover worker, canvas integration, placeholder behaviour.
7. **Finish**: error/empty states, auto-reconnect polish, README, full automated + manual verification on Linux remote and macOS follower.

## 15. Explicit non-goals for this change

- No camera/scroll synchronisation.
- No audio/file transfer and no remote access to the follower’s music files.
- No Serato control from the remote/Linux machine; no automatic deck loading or playback.
- No more than one attached follower at a time.
- No transport encryption beyond pairing/token access control in v1, and no IPv6/mDNS discovery.

