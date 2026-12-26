# snapview

A native macOS track browser for DJs. It reads existing tags, with no audio analysis, playback or deck integration.

## Run

Use [mise](https://mise.jdx.dev/) for the Rust toolchain pinned in `.config/mise.toml`.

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
| Search | ⌘F, then arrows and Return |
| Rescan | ⌘R |
| Settings | ⌘, |
| Dismiss or deselect | Esc |

Each column represents a rounded BPM. Gaps show the count of skipped tempos. The blue pulse marks the active track; white marks a selection. Hover for the key, original BPM and genres. Activation follows the latest deck load in Serato; there is no manual activate control. Tracks played in the current Serato session show monochrome artwork with italic labels, and **Settings → Appearance → Hide played tracks** removes them from view entirely (the loaded track always stays visible). Plays are sourced live from Serato's session history, so mid-session launches already reflect everything played tonight.

Half/double-time mode keeps each native position and adds ×2 or ÷2 copies only in existing native columns. For example, a 120 BPM track can also appear at 60 and 240 BPM. Search lists each track once, at its native tempo. All copies share played status.

Row 0 holds the active key. Clockwise wheel steps go up, counterclockwise steps go down. A mode change adds one step, with relative major above and relative minor below. By default the first three steps have separate rows and the outer bands combine all greater distances across two rows each. Choose **Settings → Compatibility → Separate key steps** to change this. The exact opposite wheel position goes in the lower group. Tracks crossing the wheel boundary fade out at one edge and reappear at the other.

Artwork and labels scale down with distance. Hover for full details when a row has room only for artwork or a title. The color band encodes key; artwork saturation reflects weighted genre overlap. Genre similarity affects horizontal position within the available space in each row. Dotted outlines indicate no usable genres.

## Preferences

Settings → Compatibility adjusts the overall influence and individual genre weights. A zero weight ignores that label. If either track lacks weighted genres, similarity defaults to neutral. Genre settings are saved on change in `.snapview.toml` at the selected folder root. Global preferences are in `~/Library/Application Support/snapview/settings.toml`. Music files and Serato sidecars are never written.

## Serato DJ Pro

Selections can be handed off to Serato instead of loading decks manually. Enable it under **Settings → Serato** (on by default). Select a track in snapview, then switch to Serato within two minutes. snapview searches the All library by the track's title and artist and confirms the exact file row; the search stays in place so your controller's Load button works normally. Nothing is ever loaded or played automatically.

The handoff waits until Serato is frontmost, so browsing in snapview is uninterrupted. The header indicator shows the queue state and any problems. Failures are conservative: duplicate or missing files, ambiguous results and lost focus all stop with a warning instead of guessing. Searches use the title and artist recorded in Serato's own catalog, falling back to the filename when both are blank.

Requirements:

- Serato DJ Pro with your music in its library (files must be imported and not missing).
- macOS 27.3 or later: allow **Snapview Serato Bridge** to access only **Serato DJ Pro** under Privacy & Security → System & App Protection Override → Choose Apps. Use Settings → Serato → Request access.
- Xcode command line tools to build the bundled bridge helper.

Serato's catalog is opened read-only to resolve and verify file paths, follow deck loads and read the current session's played tracks. Serato's own files are never written.

## Checks

```sh
mise exec -- cargo fmt --check
mise exec -- cargo test
mise exec -- cargo clippy --all-targets -- -D warnings
```
