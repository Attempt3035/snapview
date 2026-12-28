//! One-shot handoff to Serato's All search. No commands to load or play.
use super::Handoff;
use eframe::egui::Context;
#[cfg(target_os = "macos")]
use objc2_app_kit::NSWorkspace;
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::frontmost;
#[cfg(any(windows, test))]
mod windows_paths;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant},
};

#[cfg(target_os = "macos")]
const BRIDGE: &str = env!("SERATO_BRIDGE");
#[cfg(target_os = "macos")]
const SERATO: &str = "com.serato.seratodj";
type Outcome = Result<&'static str, String>;

#[derive(Default)]
pub struct Integration {
    cancel: Option<Sender<()>>,
    updates: Option<Receiver<Outcome>>,
    pub status: Option<Outcome>,
}

impl Integration {
    pub fn clear(&mut self) {
        // Disconnecting the sender also wakes a worker waiting for app focus.
        *self = Self::default();
    }

    pub fn request(&mut self, path: Option<PathBuf>, cfg: &crate::config::Config, ctx: &Context) {
        self.clear();
        let Some(mode) = super::handoff_mode(cfg) else {
            return;
        };
        self.status = Some(Ok("Checking…"));
        let (tx, rx) = mpsc::channel();
        let (cancel, stop) = mpsc::channel();
        self.cancel = Some(cancel);
        self.updates = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let update = |state| {
                let _ = tx.send(state);
                ctx.request_repaint();
            };
            let result = if let Some(path) = path {
                select(&path, mode, &stop, |msg| update(Ok(msg)))
            } else {
                #[cfg(target_os = "macos")]
                let result = bridge(&["authorize"]).map(|_| "Authorized");
                #[cfg(windows)]
                let result = windows::find()
                    .and_then(|_| read_status(None))
                    .map(|_| "Serato running · catalog readable");
                result
            };
            update(result);
        });
    }

    pub fn refresh(&mut self) {
        if let Some(rx) = &self.updates {
            for state in rx.try_iter() {
                self.status = Some(state);
            }
        }
    }
}

/// Run a selection handoff on a background thread without any egui
/// involvement, so it works while snapview itself is not focused (e.g. a
/// remote-driven selection arriving while Serato stays frontmost). The
/// outcome is reported through `done`.
pub fn handoff_background(
    path: PathBuf,
    mode: Handoff,
    done: impl FnOnce(Outcome) + Send + 'static,
) -> Sender<()> {
    let (cancel, stop) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        let result = select(&path, mode, &stop, |_| {});
        if stop
            .try_recv()
            .is_err_and(|e| e == mpsc::TryRecvError::Empty)
        {
            done(result);
        }
    });
    cancel
}

#[cfg(target_os = "macos")]
fn bridge(args: &[&str]) -> Result<String, String> {
    let out = tempfile::NamedTempFile::new().map_err(|e| e.to_string())?;
    let result = std::process::Command::new("/usr/bin/open")
        .args(["-g", "-n", "-W", "--stdout"])
        .arg(out.path())
        .arg(BRIDGE)
        .arg("--args")
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    let report = std::fs::read_to_string(out.path()).map_err(|e| e.to_string())?;
    let msg = report.trim();
    if let Some(pid) = msg.strip_prefix("ok ") {
        return Ok(pid.to_owned());
    }
    if msg.is_empty() {
        return Err(format!(
            "Could not run Serato Bridge: {}",
            String::from_utf8_lossy(&result.stderr).trim()
        ));
    }
    Err(msg.to_owned())
}

#[cfg(target_os = "macos")]
fn frontmost(pid: &str) -> bool {
    objc2::rc::autoreleasepool(|_| {
        NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .is_some_and(|app| {
                app.processIdentifier().to_string() == pid
                    && app
                        .bundleIdentifier()
                        .is_some_and(|id| id.to_string() == SERATO)
            })
    })
}

fn wait(stop: &Receiver<()>, ms: u64) -> Result<(), String> {
    match stop.recv_timeout(Duration::from_millis(ms)) {
        Err(mpsc::RecvTimeoutError::Timeout) => Ok(()),
        _ => Err("Selection canceled".into()),
    }
}

fn catalog() -> Result<Connection, String> {
    let dirs = directories::BaseDirs::new().ok_or("Home directory unavailable")?;
    #[cfg(windows)]
    let path = dirs.data_local_dir().join("Serato/Library/master.sqlite");
    #[cfg(target_os = "macos")]
    let path = dirs
        .home_dir()
        .join("Library/Application Support/Serato/Library/master.sqlite");
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| format!("Cannot open Serato catalog read-only: {e}"))?;
    db.busy_timeout(Duration::from_millis(120))
        .map_err(|e| e.to_string())?;
    Ok(db)
}

// Resolve the local file to its Serato entry, then search by the track's
// title and artist. Fail closed on duplicate, missing or mismatched paths.
fn lookup(db: &Connection, path: &Path) -> Result<(i64, String), String> {
    // Keep the volume check and metadata lookup on the same SQLite snapshot.
    let tx = db.unchecked_transaction().map_err(|e| e.to_string())?;
    #[cfg(windows)]
    let portable = windows_paths::lookup_id(&tx, path)?;
    #[cfg(target_os = "macos")]
    let portable = path
        .strip_prefix("/")
        .ok()
        .and_then(Path::to_str)
        .ok_or("Invalid music path")?;
    let mut stmt = tx
        .prepare("SELECT id,file_name,name,artist FROM asset WHERE portable_id=?1 AND is_missing=0 LIMIT 2")
        .map_err(|e| e.to_string())?;
    let matches = stmt
        .query_map([portable], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(|e| e.to_string())?;
    let [(id, file_name, title, artist)] = matches.as_slice() else {
        return Err(if matches.is_empty() {
            "File not found in the Serato library".into()
        } else {
            "Serato path is ambiguous or mismatched".into()
        });
    };
    if !path.file_name().is_some_and(|name| {
        if cfg!(windows) {
            name.eq_ignore_ascii_case(file_name.as_str())
        } else {
            name == file_name.as_str()
        }
    }) {
        return Err("Serato path is ambiguous or mismatched".into());
    }
    // Title and artist come from Serato's own catalog, so the query matches
    // exactly what it indexed. Blank metadata falls back to the filename.
    let terms: String = format!("{title} {artist}")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let query = if terms.is_empty() {
        file_name.trim()
    } else {
        terms.as_str()
    };
    Ok((*id, query.to_owned()))
}

#[derive(Debug, PartialEq)]
enum Match {
    Pending,
    Ambiguous,
    Wrong,
    Unique,
    Selected,
}

fn check(db: &Connection, id: i64, query: &str) -> rusqlite::Result<Match> {
    // A short read transaction keeps the filter, result rows and selection
    // consistent even while Serato updates its WAL.
    let tx = db.unchecked_transaction()?;
    let context=tx.query_row(
        "SELECT id,source_table FROM assetlist_context WHERE is_active=1 AND source_type=4 AND filter_raw_text=?1",
        [query], |r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?))).optional()?;
    let Some((list, table)) = context else {
        return Ok(Match::Pending);
    };
    if !table
        .strip_prefix("anonymous_table_")
        .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let mut rows = tx.prepare(&format!(
        "SELECT asset_id FROM {table} WHERE is_visible=1 LIMIT 2"
    ))?;
    let visible = rows
        .query_map([], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    match visible.as_slice() {
        [] => Ok(Match::Pending),
        [found] if *found != id => Ok(Match::Wrong),
        [_] => {
            let selected = tx.query_row(
                "SELECT count(*)=1 AND min(asset_id)=?2 FROM selection_asset WHERE assetlist_id=?1",
                (list, id),
                |r| r.get::<_, bool>(0),
            )?;
            Ok(if selected {
                Match::Selected
            } else {
                Match::Unique
            })
        }
        _ => Ok(Match::Ambiguous),
    }
}

/// Live view of Serato's session state, read from its catalog.
#[derive(Clone, Default, PartialEq)]
pub struct Snapshot {
    /// Most recently loaded file and its load timestamp.
    pub latest: Option<(PathBuf, i64)>,
    /// Files Serato flags as played in the current session.
    pub played: HashSet<PathBuf>,
}

/// Watches deck loads and session plays. Passive and read-only, so it runs
/// regardless of the outgoing handoff setting. Snapshots are broadcast to
/// the UI watcher and to any background subscribers (see `subscribe`), so
/// follower mode can forward Serato state to a remote even while snapview
/// itself is unfocused/occluded and no UI frames are running.
pub struct Watcher {
    /// Open deck entry for LAN Party; never publish a previous session's last load.
    pub live: Arc<Mutex<Option<PathBuf>>>,
    #[cfg(target_os = "macos")]
    search_only: Arc<AtomicBool>,
    #[cfg(windows)]
    root: Arc<Mutex<Option<PathBuf>>>,
    pub latest: Option<(PathBuf, i64)>,
    pub played: HashSet<PathBuf>,
    updates: Receiver<Snapshot>,
    listeners: Arc<Mutex<Vec<Sender<Snapshot>>>>,
}
impl Watcher {
    #[cfg(target_os = "macos")]
    pub fn set_search_only(&self, enabled: bool) {
        self.search_only.store(enabled, Ordering::Relaxed);
    }
    #[cfg(windows)]
    pub fn set_root(&self, path: &Path) {
        *self.root.lock().unwrap() = Some(path.to_owned());
    }
    pub fn spawn(ctx: &Context, _cfg: &crate::config::Config) -> Self {
        let live = Arc::new(Mutex::new(None));
        let worker_live = live.clone();
        #[cfg(target_os = "macos")]
        let search_only = Arc::new(AtomicBool::new(_cfg.serato_search_only));
        #[cfg(target_os = "macos")]
        let worker_search_only = search_only.clone();
        #[cfg(windows)]
        let root = Arc::new(Mutex::new(None::<PathBuf>));
        #[cfg(windows)]
        let worker_root = root.clone();
        let (tx, updates) = mpsc::channel();
        let listeners = Arc::new(Mutex::new(vec![tx]));
        let listeners_thread = listeners.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut last = Snapshot::default();
            loop {
                // Read errors are transient (Serato busy or starting); the
                // previous snapshot stays in force until the catalog recovers.
                #[cfg(windows)]
                let root = worker_root.lock().unwrap().clone();
                #[cfg(windows)]
                let status = read_status(root.as_deref());
                #[cfg(target_os = "macos")]
                let status = if worker_search_only.load(Ordering::Relaxed) {
                    // Don't follow stale history left behind by a different Serato version.
                    Ok((Snapshot::default(), None))
                } else {
                    read_status(None)
                };
                if let Ok((snapshot, playing)) = status {
                    *worker_live.lock().unwrap() = playing;
                    if snapshot != last {
                        last = snapshot.clone();
                        let alive = {
                            let mut senders = listeners_thread.lock().unwrap();
                            senders.retain(|tx| tx.send(snapshot.clone()).is_ok());
                            !senders.is_empty()
                        };
                        if !alive {
                            break;
                        }
                        ctx.request_repaint();
                    }
                    std::thread::sleep(Duration::from_millis(1000));
                } else {
                    *worker_live.lock().unwrap() = None;
                    std::thread::sleep(Duration::from_millis(5000));
                }
            }
        });
        Self {
            live,
            #[cfg(target_os = "macos")]
            search_only,
            #[cfg(windows)]
            root,
            latest: None,
            played: Default::default(),
            updates,
            listeners,
        }
    }

    /// Subscribe to future snapshots on a background channel. Unlike
    /// `refresh`, this does not depend on UI frames running.
    pub fn subscribe(&self) -> Receiver<Snapshot> {
        let (tx, rx) = mpsc::channel();
        self.listeners.lock().unwrap().push(tx);
        rx
    }

    /// Apply pending updates; reports (latest changed, played changed).
    pub fn refresh(&mut self) -> (bool, bool) {
        let mut changed = (false, false);
        for snapshot in self.updates.try_iter() {
            changed.0 |= snapshot.latest != self.latest;
            changed.1 |= snapshot.played != self.played;
            self.latest = snapshot.latest;
            self.played = snapshot.played;
        }
        changed
    }
}

// A finished session may contain entries with no end timestamp. Require
// both the latest session and its deck entry to be open before sharing.
fn live_asset(db: &Connection) -> Option<i64> {
    db.query_row(
        "SELECT e.asset_id FROM history_entry e
         JOIN history_session s ON s.id=e.session_id
         WHERE s.id=(SELECT id FROM history_session ORDER BY start_time DESC,id DESC LIMIT 1)
           AND (s.end_time IS NULL OR s.end_time<=0)
           AND (e.end_time IS NULL OR e.end_time<=0)
         ORDER BY e.start_time DESC,e.rowid DESC LIMIT 1",
        [],
        |r| r.get(0),
    )
    .ok()
}

fn read_status(_root: Option<&Path>) -> Result<(Snapshot, Option<PathBuf>), String> {
    let db = catalog()?;
    #[cfg(windows)]
    return windows_paths::status(&db, _root);
    #[cfg(target_os = "macos")]
    {
        let latest = db
        .query_row(
            "SELECT a.portable_id, e.start_time FROM history_entry e JOIN asset a ON a.id = e.asset_id ORDER BY e.start_time DESC, e.rowid DESC LIMIT 1",
            [],
            |r| {
                Ok((
                    PathBuf::from("/").join(r.get::<_, String>(0)?),
                    r.get::<_, i64>(1)?,
                ))
            },
        )
        .optional()
        .map_err(|e| e.to_string())?;
        let played = db
            .prepare("SELECT portable_id FROM asset WHERE dj_recently_played != 0")
            .map_err(|e| e.to_string())?
            .query_map([], |r| Ok(PathBuf::from("/").join(r.get::<_, String>(0)?)))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            .map_err(|e| e.to_string())?
            .into_iter()
            .collect();
        let live = live_asset(&db).and_then(|id| {
            db.query_row(
                "SELECT portable_id FROM asset WHERE id=?1 AND is_missing=0",
                [id],
                |r| Ok(PathBuf::from("/").join(r.get::<_, String>(0)?)),
            )
            .ok()
        });
        Ok((Snapshot { latest, played }, live))
    }
}

fn select(
    path: &Path,
    mode: Handoff,
    stop: &Receiver<()>,
    progress: impl Fn(&'static str),
) -> Outcome {
    #[cfg(windows)]
    let pid = windows::find()?;
    #[cfg(target_os = "macos")]
    let pid = bridge(&["check"])?;
    // Never downgrade a failed verified lookup to an unverified search.
    let (id, query) = match mode {
        Handoff::Verified => {
            let (id, query) = lookup(&catalog()?, path)?;
            (Some(id), query)
        }
        #[cfg(target_os = "macos")]
        Handoff::SearchOnly => {
            let track = crate::library::track(path)?;
            let artist = if track.artist == "Unknown" {
                ""
            } else {
                &track.artist
            };
            let query = format!("{} {artist}", track.title)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            (None, query)
        }
    };
    progress("Queued · switch to Serato");
    let start = Instant::now();
    while !frontmost(&pid) {
        wait(stop, 65)?;
        if start.elapsed() > Duration::from_secs(120) {
            return Err("Queue expired — select again".into());
        }
    }
    progress("Searching…");
    // Allow the window switch to settle before checking focus again.
    wait(stop, 180)?;
    if !frontmost(&pid) {
        return Err("Serato lost focus".into());
    }
    #[cfg(windows)]
    if let Some(id) = id
        && lookup(&catalog()?, path)? != (id, query.clone())
    {
        return Err("Serato library changed while queued. Select again.".into());
    }
    #[cfg(windows)]
    windows::search(&pid, &query, stop)?;
    #[cfg(target_os = "macos")]
    if bridge(&["search", &pid, &query])? != pid {
        return Err("Serato restarted".into());
    }
    let Some(id) = id else {
        return Ok("Search sent · select manually in Serato");
    };
    let db = catalog()?;
    let mut confirmed = false;
    let mut state = Match::Pending;
    for _ in 0..32 {
        wait(stop, 45)?;
        if !frontmost(&pid) {
            return Err("Serato lost focus".into());
        }
        state = check(&db, id, &query).map_err(|e| format!("Cannot verify Serato search: {e}"))?;
        if confirmed && state == Match::Selected {
            return Ok("Verified in Serato");
        }
        if !confirmed && matches!(state, Match::Unique | Match::Selected) {
            // Let the filtered list settle before committing, mirroring the
            // timing of a manual search followed by Return.
            wait(stop, 220)?;
            if !frontmost(&pid) {
                return Err("Serato lost focus".into());
            }
            state =
                check(&db, id, &query).map_err(|e| format!("Cannot verify Serato search: {e}"))?;
            if !matches!(state, Match::Unique | Match::Selected) {
                continue;
            }
            #[cfg(windows)]
            windows::confirm(&pid, stop)?;
            #[cfg(target_os = "macos")]
            bridge(&["confirm", &pid])?;
            confirmed = true;
        }
    }
    Err(match state {
        Match::Ambiguous => "Multiple results — select manually in Serato",
        Match::Wrong => "Wrong result — check Serato before loading",
        _ => "Selection unverified — check Serato before loading",
    }
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn party_only_shares_open_decks_in_the_current_session() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE history_session(id,start_time,end_time);
            CREATE TABLE history_entry(session_id,asset_id,start_time,end_time);
            INSERT INTO history_session VALUES(1,10,20),(2,30,-1);
            INSERT INTO history_entry VALUES(1,11,12,-1),(2,22,35,-1),(2,33,40,NULL);",
        )
        .unwrap();
        assert_eq!(live_asset(&db), Some(33));
        db.execute("UPDATE history_entry SET end_time=45 WHERE asset_id=33", [])
            .unwrap();
        assert_eq!(live_asset(&db), Some(22));
        db.execute("UPDATE history_session SET end_time=50 WHERE id=2", [])
            .unwrap();
        assert_eq!(live_asset(&db), None);
    }
    fn catalog() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE asset(id INTEGER PRIMARY KEY, portable_id TEXT, file_name TEXT, name TEXT, artist TEXT, is_missing INTEGER);
             CREATE TABLE assetlist_context(id INTEGER PRIMARY KEY, source_type INTEGER, source_table TEXT, filter_raw_text TEXT, is_active INTEGER);
             CREATE TABLE selection_asset(assetlist_id INTEGER, asset_id INTEGER);
             CREATE TABLE anonymous_table_9(asset_id INTEGER PRIMARY KEY, is_visible INTEGER);",
        ).unwrap();
        db
    }
    #[test]
    #[cfg(target_os = "macos")]
    fn resolves_paths_strictly() {
        let db = catalog();
        db.execute(
            "INSERT INTO asset VALUES(5,'Users/x/Music/A.flac','A.flac','Lose Yourself','Eminem',0)",
            [],
        )
        .unwrap();
        assert_eq!(
            lookup(&db, Path::new("/Users/x/Music/A.flac")).unwrap(),
            (5, "Lose Yourself Eminem".to_owned())
        );
        assert_eq!(
            lookup(&db, Path::new("/Users/x/Music/B.flac")).unwrap_err(),
            "File not found in the Serato library"
        );
        db.execute(
            "INSERT INTO asset VALUES(6,'Users/x/Music/A.flac','A.flac','Lose Yourself','Eminem',0)",
            [],
        )
        .unwrap();
        assert!(lookup(&db, Path::new("/Users/x/Music/A.flac")).is_err());
    }
    #[test]
    #[cfg(target_os = "macos")]
    fn builds_title_artist_queries() {
        let db = catalog();
        for (file, name, artist, query) in [
            ("B.flac", "Nightmare", "", "Nightmare"),
            ("C.flac", "", "Halsey", "Halsey"),
            ("D.flac", "", "", "D.flac"),
            ("E.flac", "  Foo   Bar ", "X  Y", "Foo Bar X Y"),
        ] {
            db.execute(
                "INSERT INTO asset VALUES(NULL,?1,?2,?3,?4,0)",
                rusqlite::params![format!("Users/x/Music/{file}"), file, name, artist],
            )
            .unwrap();
            assert_eq!(
                lookup(&db, Path::new(&format!("/Users/x/Music/{file}")))
                    .unwrap()
                    .1,
                query,
                "{file}"
            );
        }
    }
    #[test]
    fn verifies_search_results() {
        let db = catalog();
        db.execute(
            "INSERT INTO asset VALUES(5,'Users/x/Music/A.flac','A.flac','Lose Yourself','Eminem',0)",
            [],
        )
        .unwrap();
        assert_eq!(check(&db, 5, "A.flac").unwrap(), Match::Pending);
        db.execute(
            "INSERT INTO assetlist_context VALUES(1,4,'anonymous_table_9','A.flac',1)",
            [],
        )
        .unwrap();
        assert_eq!(check(&db, 5, "other").unwrap(), Match::Pending);
        db.execute("INSERT INTO anonymous_table_9 VALUES(5,1)", [])
            .unwrap();
        assert_eq!(check(&db, 5, "A.flac").unwrap(), Match::Unique);
        db.execute("INSERT INTO selection_asset VALUES(1,5)", [])
            .unwrap();
        assert_eq!(check(&db, 5, "A.flac").unwrap(), Match::Selected);
        db.execute("INSERT INTO anonymous_table_9 VALUES(7,1)", [])
            .unwrap();
        assert_eq!(check(&db, 5, "A.flac").unwrap(), Match::Ambiguous);
        db.execute("DELETE FROM anonymous_table_9", []).unwrap();
        db.execute("INSERT INTO anonymous_table_9 VALUES(8,1)", [])
            .unwrap();
        assert_eq!(check(&db, 5, "A.flac").unwrap(), Match::Wrong);
        db.execute("UPDATE assetlist_context SET source_table='main'", [])
            .unwrap();
        assert!(check(&db, 5, "A.flac").is_err());
    }
}
