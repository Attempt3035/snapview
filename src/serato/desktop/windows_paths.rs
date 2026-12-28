//! Serato stores slash-separated IDs relative to a volume. A saved catalog
//! can have NULL location.path even for present files on an external disk.
use super::{Connection, OptionalExtension, Path, PathBuf, Snapshot};

fn volume(path: &str) -> Option<(char, &str)> {
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    let drive = path.chars().next()?.to_ascii_uppercase();
    let id = path
        .get(1..)?
        .strip_prefix(':')?
        .strip_prefix(['/', '\\'])?;
    drive.is_ascii_alphabetic().then_some((drive, id))
}

fn split(path: &str) -> Option<(char, String)> {
    let (drive, id) = volume(path)?;
    let id = id.replace('\\', "/");
    valid(&id).then_some((drive, id))
}

fn valid(id: &str) -> bool {
    !id.contains([':', '\\']) && id.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

fn same_drive(location: Option<&str>, drive: char) -> bool {
    let Some(path) = location.filter(|p| !p.is_empty()) else {
        return true;
    };
    let path = path
        .strip_prefix(r"\\?\")
        .unwrap_or(path)
        .trim_end_matches(['/', '\\']);
    path.eq_ignore_ascii_case(&format!("{drive}:"))
}

pub(super) fn lookup_id(db: &Connection, path: &Path) -> Result<String, String> {
    let (drive, id) = path
        .to_str()
        .and_then(split)
        .ok_or("Serato requires a local drive path")?;
    let size = path
        .metadata()
        .map_err(|e| format!("Cannot inspect selected file: {e}"))?
        .len();
    resolve(db, drive, &id, size)
}

fn resolve(db: &Connection, drive: char, id: &str, size: u64) -> Result<String, String> {
    let mut stmt = db.prepare(
        "SELECT a.portable_id,l.path,a.file_size FROM asset a JOIN location l ON l.id=a.location_id
         WHERE a.location_id IN (SELECT id FROM location)
           AND a.portable_id=?1 COLLATE NOCASE AND a.is_missing=0 LIMIT 2"
    ).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<i64>>(2)?,
            ))
        })
        .and_then(|r| r.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(|e| e.to_string())?;
    match rows.as_slice() {
        [(stored, location, Some(bytes))]
            if same_drive(location.as_deref(), drive) && u64::try_from(*bytes) == Ok(size) =>
        {
            Ok(stored.clone())
        }
        [] => Err("File not found in the Serato library".into()),
        _ => Err("Ambiguous Serato path, different drive or file size mismatch".into()),
    }
}

pub(super) fn status(
    db: &Connection,
    root: Option<&Path>,
) -> Result<(Snapshot, Option<PathBuf>), String> {
    let drive = root
        .and_then(Path::to_str)
        .and_then(volume)
        .map(|(drive, _)| drive);
    let map = |row: &rusqlite::Row<'_>| -> rusqlite::Result<Option<PathBuf>> {
        let (Some(root), Some(drive)) = (root, drive) else {
            return Ok(None);
        };
        let id: String = row.get(0)?;
        let location: Option<String> = row.get(1)?;
        let size = row
            .get::<_, Option<i64>>(2)?
            .and_then(|v| u64::try_from(v).ok());
        if !valid(&id) || !same_drive(location.as_deref(), drive) || row.get::<_, bool>(3)? {
            return Ok(None);
        }
        let path = PathBuf::from(format!(r"\\?\{drive}:\{}", id.replace('/', r"\")));
        let Ok(path) = path.canonicalize() else {
            return Ok(None);
        };
        Ok(
            (path.starts_with(root) && path.metadata().is_ok_and(|m| Some(m.len()) == size))
                .then_some(path),
        )
    };
    // Include location_id in duplicate checks to use Serato's composite
    // (location_id, portable_id NOCASE) index even on large libraries.
    let latest = db
        .query_row(
            "SELECT a.portable_id,l.path,a.file_size,
             EXISTS(SELECT 1 FROM asset b WHERE b.location_id IN (SELECT id FROM location)
                    AND b.portable_id=a.portable_id COLLATE NOCASE
                    AND b.id!=a.id AND b.is_missing=0),e.start_time
         FROM (SELECT asset_id,start_time FROM history_entry ORDER BY start_time DESC,rowid DESC LIMIT 1) e
         LEFT JOIN asset a ON a.id=e.asset_id AND a.is_missing=0
         LEFT JOIN location l ON l.id=a.location_id",
            [],
            |r| {
                if matches!(r.get_ref(0)?, rusqlite::types::ValueRef::Null) {
                    return Ok(None);
                }
                let time = r.get(4)?;
                Ok(map(r)?.map(|p| (p, time)))
            },
        )
        .optional()
        .map_err(|e| e.to_string())?.flatten();
    let live = super::live_asset(db);
    let mut stmt = db
        .prepare(
            "SELECT a.portable_id,l.path,a.file_size,
             EXISTS(SELECT 1 FROM asset b WHERE b.location_id IN (SELECT id FROM location)
                    AND b.portable_id=a.portable_id COLLATE NOCASE
                    AND b.id!=a.id AND b.is_missing=0),a.id,a.dj_recently_played
         FROM asset a JOIN location l ON l.id=a.location_id
         WHERE (a.dj_recently_played!=0 OR a.id=?1) AND a.is_missing=0",
        )
        .map_err(|e| e.to_string())?;
    let mut playing = None;
    let mut played = std::collections::HashSet::new();
    stmt.query_map([live], |row| {
        if let Some(path) = map(row)? {
            if Some(row.get::<_, i64>(4)?) == live {
                playing = Some(path.clone());
            }
            if row.get::<_, bool>(5)? {
                played.insert(path);
            }
        }
        Ok(())
    })
    .and_then(|rows| rows.collect::<rusqlite::Result<()>>())
    .map_err(|e| e.to_string())?;
    Ok((Snapshot { latest, played }, playing))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn local_file_round_trip() {
        let root = std::env::temp_dir().canonicalize().unwrap();
        let path = root.join(format!("Test 夜 {}.mp3", rand::random::<u64>()));
        std::fs::write(&path, b"music").unwrap();
        let path = path.canonicalize().unwrap();
        let (_, id) = split(path.to_str().unwrap()).unwrap();
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE location(id,path); INSERT INTO location VALUES(1,NULL);
            CREATE TABLE history_session(id,start_time,end_time); INSERT INTO history_session VALUES(1,1,-1);
            CREATE TABLE asset(id,location_id,portable_id,is_missing,file_size,dj_recently_played,file_name,name,artist);
            CREATE TABLE history_entry(asset_id,start_time,end_time,session_id); INSERT INTO history_entry VALUES(1,22,-1,1);").unwrap();
        db.execute(
            "INSERT INTO asset VALUES(1,1,?1,0,5,1,?2,'Track','Artist')",
            [id.as_str(), path.file_name().unwrap().to_str().unwrap()],
        )
        .unwrap();
        assert_eq!(
            super::super::lookup(&db, &path).unwrap(),
            (1, "Track Artist".into())
        );
        let (snapshot, live) = status(&db, Some(&root)).unwrap();
        assert_eq!(live.as_ref(), Some(&path));
        assert_eq!(snapshot.latest, Some((path.clone(), 22)));
        assert!(snapshot.played.contains(&path));
        std::fs::remove_file(&path).unwrap();
        assert!(status(&db, Some(&root)).unwrap().0.played.is_empty());
    }
    #[test]
    fn volume_relative_ids() {
        assert_eq!(
            split(r"\\?\e:\DJ Music\夜.mp3"),
            Some(('E', "DJ Music/夜.mp3".into()))
        );
        assert_eq!(
            split("C:/Music/Test.mp3"),
            Some(('C', "Music/Test.mp3".into()))
        );
        for path in [r"\\server\share\a", "streaming://music", "C:/../a", "C:foo"] {
            assert_eq!(split(path), None);
        }
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE location(id,path); INSERT INTO location VALUES(1,NULL),(2,'F:/');
            CREATE TABLE asset(id,location_id,portable_id,is_missing,file_size,dj_recently_played);
            INSERT INTO asset VALUES(1,1,'Music/A.mp3',0,55,1);
            CREATE TABLE history_entry(asset_id,start_time,end_time,session_id); INSERT INTO history_entry VALUES(1,22,-1,1);").unwrap();
        assert_eq!(resolve(&db, 'E', "music/a.mp3", 55).unwrap(), "Music/A.mp3");
        assert!(resolve(&db, 'E', "Music/A.mp3", 56).is_err());
        assert!(lookup_id(&db, Path::new("relative")).is_err());
        assert!(status(&db, None).unwrap().0.latest.is_none());
        db.execute_batch("UPDATE location SET path='F:/' WHERE id=1")
            .unwrap();
        assert!(resolve(&db, 'E', "Music/A.mp3", 55).is_err());
        db.execute_batch("INSERT INTO asset VALUES(2,2,'Music/A.mp3',0,55,1)")
            .unwrap();
        assert!(resolve(&db, 'F', "Music/A.mp3", 55).is_err());
    }
}
