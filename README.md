# snapview

A native track browser for DJs on Windows, macOS and Linux. It reads existing tags without analysing or playing audio. Windows and macOS can follow deck loads and hand selections off to Serato DJ Pro. Loading stays manual.

## Run

Use [mise](https://mise.jdx.dev/) for the Rust toolchain pinned in `.config/mise.toml`. The project requests only Rust on Linux and Windows. Windows also requires [C++ Build Tools](#building-on-windows).

```sh
mise install
mise exec -- cargo run -- "/path/to/music"
```

Omit the folder to reopen the last library or choose a new one. The scan includes nested folders in a single view. Hidden entries and directory symlinks are skipped. Supported extensions: FLAC, MP3, WAV, AIF/AIFF, M4A, OGG and Opus. Files without valid BPM and key tags appear in Settings → Library.

## Navigation

| Action | Control |
| --- | --- |
| Browse BPM columns | Scroll or drag the canvas horizontally |
| Select | Click a track or choose a search result |
| Activate | Automatic — load the track onto a deck in Serato |
| Recenter | Space |
| Search | ⌘F (Ctrl+F on Windows/Linux), then arrows and Return |
| Rescan | ⌘R (Ctrl+R on Windows/Linux) |
| Settings | ⌘, (Ctrl+, on Windows/Linux) |
| Dismiss or deselect | Esc |

Each column represents a rounded BPM. Gaps show the count of skipped tempos. The blue pulse marks the active track; white marks a selection. Hover for the key, original BPM and genres. Activation follows the latest deck load in Serato; there is no manual activate control. Tracks played in the current Serato session show monochrome artwork with italic labels, and **Settings → Appearance → Hide played tracks** removes them from view entirely (the loaded track always stays visible). Plays are sourced live from Serato's session history, so mid-session launches already reflect everything played tonight.

Half/double-time mode keeps each native position and adds ×2 or ÷2 copies only in existing native columns. For example, a 120 BPM track can also appear at 60 and 240 BPM. Search lists each track once, at its native tempo. All copies share played status.

Row 0 holds the active key. Clockwise wheel steps go up, counterclockwise steps go down. A mode change adds one step, with relative major above and relative minor below. By default the first three steps have separate rows and the outer bands combine all greater distances across two rows each. Choose **Settings → Compatibility → Separate key steps** to change this. The exact opposite wheel position goes in the lower group. Tracks crossing the wheel boundary fade out at one edge and reappear at the other.

Artwork and labels scale down with distance. Hover for full details when a row has room only for artwork or a title. The color band encodes key; artwork saturation reflects weighted genre overlap. Genre similarity affects horizontal position within the available space in each row. Dotted outlines indicate no usable genres.

## Preferences

Settings → Compatibility adjusts the overall influence and individual genre weights. A zero weight ignores that label. If either track lacks weighted genres, similarity defaults to neutral. Genre settings are saved on change in `.snapview.toml` at the selected folder root. Global preferences are in snapview's config directory (`~/Library/Application Support/snapview/settings.toml` on macOS, `~/.config/snapview/settings.toml` on Linux). Music files and Serato sidecars are never written.

## Serato DJ Pro

Selections can be handed off to Serato instead of loading decks manually. Enable it under **Settings → Serato** (on by default). Select a track in snapview, then switch to Serato within two minutes. snapview searches the All library by the track's title and artist and confirms the exact file row; the search stays in place so your controller's Load button works normally. Nothing is ever loaded or played automatically.

The handoff waits until Serato is frontmost, so browsing in snapview is uninterrupted. The header indicator shows the queue state and any problems. Failures are conservative: duplicate or missing files, ambiguous results and lost focus all stop with a warning instead of guessing. Searches use the title and artist recorded in Serato's own catalog, falling back to the filename when both are blank.

Requirements:

- Serato DJ Pro with your music in its library (files must be imported and not missing).
- macOS: launch Serato, then use **Settings → Serato → Request access**. On macOS 27.3 or later allow **Snapview Serato Bridge** to access only **Serato DJ Pro** under Privacy & Security → System & App Protection Override → Choose Apps.
- Earlier macOS versions grant general Accessibility permission to the bridge. On Big Sur, open **System Preferences → Security & Privacy → Privacy → Accessibility**, unlock the pane and enable **Snapview Serato Bridge**. On Ventura and later use **System Settings → Privacy & Security → Accessibility**. Retry after granting access. The helper sends events only to the foreground Serato process. A rebuild may require removing and re-adding the helper.
- macOS builds use Apple Clang from the Xcode Command Line Tools. The helper targets macOS 11 and later and does not require a Swift compiler.
- Windows: run both apps normally, without administrator privileges. Use **Settings → Serato → Check connection** to check the main window and catalog. This check sends no keys.

Serato's catalog is opened read-only to resolve and verify file paths, follow deck loads and read the current session's played tracks. Snapview does not edit Serato's database.

**Older Serato on Mac:** Verified handoff and session tracking require the Serato DJ Pro 4 SQLite catalog. [Serato DJ Pro 4.0](https://serato.com/dj/pro/downloads/4.0.0) lists macOS 13 Ventura and later, so on Big Sur with an older Serato release enable **Settings → Serato → Search only (older Serato versions)**. This also applies to remote selections on that Mac. Snapview enters the local title and artist into All search and stops before Return. Choose the correct result and load it yourself. This mode disables deck and played tracking. It is never enabled automatically after a failed lookup.

Windows targets Serato DJ Pro 4.x at `%LOCALAPPDATA%\Serato\Library\master.sqlite`. Use local or external drive-letter paths. Snapview matches volume-relative paths, filename and recorded file size. When Serato supplies no volume path, Snapview uses the scanned drive; identical copies on different drives can be indistinguishable. Duplicate catalog paths, stale sizes and missing files can stop handoff. Network shares and streaming tracks are unsupported for Serato integration.

Keep Serato's main library in front, with no dialogs open, and release modifier keys. Windows `SendInput` sends Ctrl+F, Ctrl+A and Unicode text, then Enter after checking the visible result. It leaves the clipboard alone. Windows routes input to the foreground window; focus is checked before each batch but switching apps during input can still misdirect keys. Always check the highlighted file before loading. Disable **Send new track selections to Serato** for monitoring only, including in follower mode.

**Graphics on older Macs:** Snapview uses OpenGL on macOS 11 and 12 to avoid Metal device initialization failures. On newer macOS, set `SNAPVIEW_OPENGL=1` to select the same renderer.

## LAN Party

Desktop instances in local mode automatically discover each other on UDP **47823**. There's no join code. The fixed **LAN PARTY** column appears on the left when another DJ shares a track. Each bubble uses the same key color and signed compatibility row as your tracks. The device name, title, BPM and key are shown beside it. Hover for the artist and exact step count. Scroll a crowded row horizontally to see additional DJs. With an empty library, the sidebar lists shared tracks without relative key rows. Peers disappear after about six seconds without an update.

Snapview shares the newest open deck entry from the current Serato DJ Pro 4 history session if the file is in the scanned library. This is a deck-load signal, not a measurement of audible output. The BPM comes from the file's tags. **When there is no matching open deck, your manual selection is shared automatically** and labeled “Selected”. Press Esc to clear it. Snapview never shares a randomly centered track. Check **Settings → Remote → LAN Party** for the sharing state and number of devices discovered, including devices with no song to share.

**Paired devices:** The connected remote screen (including Android) displays other DJs and broadcasts the pair's track under the library computer's name. The library computer forwards the deck or selection and artwork over the paired connection and stays off LAN Party itself. Update both devices to enable sharing. An offline remote never publishes its cached library.

**Use trusted networks.** Discovery broadcasts a temporary ID on directly connected IPv4 subnets. Snapview replies to discovery requests with the computer name, title, artist, key, BPM and a small artwork thumbnail in plaintext. There's no authentication. Audio, file paths and the rest of your library aren't sent. Allow UDP 47823 through the firewall on private networks; Wi-Fi client isolation can block discovery.

## Remote mode (LAN)

Two snapview instances can be linked over your local network, so the selection screen can live on a different machine from Serato. For example, run the remote on a Linux laptop and the follower on the macOS machine running Serato:

- **Remote** — Settings → Remote → **Use as remote**. Shows an 8-digit pairing code. It needs no music files and no Serato; it displays the connected client's library (sent as compressed track metadata only — no audio) and caches it, so it still shows the last library when the client is offline.
- **Follower** — Settings → Remote → **Connect to remote**. Scans the LAN for remotes (or connect manually by `IP:port`), then pair with the code shown on the remote. After that it reconnects automatically with a saved token — no code needed again.

The remote owns the selection and the view settings (key notation, track size, artwork, genre weights); changes are mirrored on the follower and persisted there. The follower owns the library and Serato: new deck loads and played tracks flow back to the remote, and selecting a track on the remote queues the usual verified Serato handoff on the follower (manual loading, as before). Camera/scroll position stays local to each machine. Album artwork is fetched lazily as small thumbnails and cached on the remote.

Only one client can be attached to a remote at a time; extra clients stay paired and cached but are told the remote is in use. Several clients can pair over time — the remote's **Paired clients** list shows each one's status, and **Forget** removes its pairing and cached library.

Notes:

- Discovery uses UDP port 47821 and the remote listens on TCP port 47822 (falling back to an ephemeral port if 47822 is already taken; the actual port is always advertised over discovery and shown in the Remote tab, and stays stable across normal remote restarts so saved pairings reconnect). Allow UDP 47821 and TCP 47822 through your firewall, and make sure both machines are on the same network (or use the manual `IP:port` field shown in the remote's Remote tab when broadcast discovery is blocked).
- Traffic is **plaintext** on the LAN, protected only by the pairing code/token. Pair only on networks you trust. No audio files or absolute file paths are transferred — metadata, thumbnails and display labels only.
- Caches live in snapview's data directory (`remote/clients/<id>/…` on the remote, `client/…` for saved pairings on the follower). Token files use owner-only permissions on Unix and inherited profile permissions on Windows.
- On Linux there is no Serato tab: a Linux instance is best used as the remote. A Linux follower works too, minus Serato handoff/watcher features.

## Android (remote-only APK)

The Android build is a **remote screen only**: it has no local library and no Serato. Run it on a phone/tablet, choose Settings → Remote → **Use as remote**, and pair the computer that holds your music and Serato (it then drives selection/view settings exactly like the desktop remote). Immersive mode hides the status and navigation bars on focus; swipe from the edge to reveal them temporarily. Package name is `com.example.snapview`; min SDK 26, arm64-v8a.

On macOS, `.config/mise.toml` also provides Temurin JDK, the Android SDK/NDK via the vfox android-sdk plugin (components install into the mise tool directory via the postinstall hook), and `cargo-apk`. One-time setup:

```sh
mise install
rustup target add aarch64-linux-android
```

The signing key is **not in git** (`.gitignore` covers `*.keystore` and `android/keystore-password.txt`). Generate yours once and keep it safe — updates can only be installed with the same key:

```sh
mkdir -p android
(umask 077; openssl rand -hex 24 > android/keystore-password.txt)
mise exec -- keytool -genkeypair -v -keystore android/snapview.keystore -alias snapview \
  -keyalg RSA -keysize 2048 -validity 10000 \
  -storepass "$(cat android/keystore-password.txt)" -keypass "$(cat android/keystore-password.txt)" \
  -dname "CN=Snapview, OU=Personal, O=Attempt3035, C=AU"
chmod 600 android/keystore-password.txt android/snapview.keystore
```

Build and install:

```sh
mise run android-apk        # signed APK at target/release/apk/snapview.apk
mise run android-install    # adb install -r (arm64 device/emulator must be connected)
```

Or sideload the APK copy to the device and open it (allow installs from unknown sources for your file manager). Notes: discovery uses the same UDP 47821 broadcast as desktop — if your Wi-Fi/client isolation blocks it, use manual `IP:47822` on the follower. The window is landscape and the screen is kept on while the app is visible; serving resumes automatically after relaunch once you've started it. NativeActivity text entry is basic: the pairing code is entered on the follower, and on-device text fields (search/genre filter) depend on the keyboard delivering key events — tap-based selection always works.

## Building on Windows

Install Rust via rustup (x64 MSVC) and Visual Studio Build Tools with **Desktop development with C++** and a Windows SDK. Use PowerShell from the repo root. Cargo bundles SQLite; no Android SDK, mise or Swift tools are needed.

```powershell
rustup toolchain install 1.100.1-x86_64-pc-windows-msvc
cargo +1.100.1-x86_64-pc-windows-msvc test --locked
cargo +1.100.1-x86_64-pc-windows-msvc build --locked --release --bin snapview
.\target\release\snapview.exe
```

Choose a folder or pass it as an argument, e.g. `.\target\release\snapview.exe "D:\DJ Music"`. Settings are in `%APPDATA%\snapview\config\settings.toml`, caches and pairings in `%APPDATA%\snapview\data`. For LAN mode allow Snapview through Windows Firewall on trusted private networks.

**First live test:** Before a performance, use a local track imported into Serato. Check the connection, select the track in Snapview, switch to Serato, and verify the highlighted row. Load it manually and confirm Snapview follows it and updates played status when Serato marks it played. Try a duplicate title and a rapid selection change. With a paired remote, keep Serato foreground and repeat. A copied catalog in the repository is never used at runtime.

## Building on Linux

Use the commands under Run. You need a Rust toolchain (via mise or rustup) plus the usual GUI libraries for X11/Wayland and Vulkan/GL (e.g. `libx11-dev`, `libwayland-dev`, `libxkbcommon-dev`, `libvulkan-dev` on Debian/Ubuntu). Linux builds omit Serato support.

## Checks

```sh
mise exec -- cargo fmt --check
mise exec -- cargo test
mise exec -- cargo clippy --all-targets -- -D warnings
mise exec -- cargo clippy --target aarch64-linux-android --all-targets -- -D warnings
```

On macOS you can also cross-check the Linux build with `mise exec -- cargo check --target aarch64-unknown-linux-gnu` (add the target with `rustup target add aarch64-unknown-linux-gnu`), and the Android build with `mise run android-check` (or `cargo clippy --target aarch64-linux-android --all-targets -- -D warnings`).
