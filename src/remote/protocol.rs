use crate::config::{Config, Size};
use crate::music::{Notation, Weights};
use serde::{Deserialize, Serialize, Serializer, de};
use sha2::{Digest, Sha256};
use std::fmt;
use std::io::{self, Read, Write};
use std::path::Path;

pub const PROTOCOL_VERSION: u32 = 1;
pub const DISCOVERY_PORT: u16 = 47821;
/// Preferred TCP control port. A stable port keeps saved pairings and
/// auto-reconnect working across remote restarts; if it is unavailable the
/// server falls back to an ephemeral port advertised over discovery.
pub const CONTROL_PORT: u16 = 47822;
pub const DISCOVERY_MAGIC: &str = "snapview-remote-v1";

pub const MAX_CONTROL_FRAME: usize = 1024 * 1024;
pub const MAX_SNAPSHOT_COMPRESSED: usize = 32 * 1024 * 1024;
pub const MAX_SNAPSHOT_UNCOMPRESSED: usize = 128 * 1024 * 1024;
pub const MAX_TRACKS: usize = 100_000;
pub const MAX_COVER: usize = 512 * 1024;
pub const MAX_HEADER: usize = 64 * 1024;
pub const MAX_ANY_FRAME: usize = MAX_SNAPSHOT_COMPRESSED + MAX_HEADER + 16;
/// Pre-auth frames (Hello/Authenticate/AuthOk/AuthErr) are tiny; cap them
/// hard so an unauthenticated peer cannot force large allocations.
pub const MAX_PREAUTH_FRAME: usize = 64 * 1024;

pub const FRAME_CONTROL: u8 = 1;
pub const FRAME_SNAPSHOT: u8 = 2;
pub const FRAME_COVER: u8 = 3;

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
pub fn is_hex_id(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
pub fn random_id() -> String {
    hex(&rand::random::<[u8; 16]>())
}
pub fn random_token() -> String {
    hex(&rand::random::<[u8; 32]>())
}
pub fn hostname_or(fallback: &str) -> String {
    // Android's gethostname commonly returns "localhost", which is useless
    // as a pairing/display name.
    let name = hostname::get()
        .map(|s| s.to_string_lossy().trim().to_owned())
        .ok()
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("localhost"));
    name.unwrap_or_else(|| fallback.to_owned())
}
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Stable track identity: first 128 bits of SHA-256 over the local path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TrackId(pub [u8; 16]);
impl TrackId {
    pub fn from_path(path: &Path) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(path.as_os_str().as_encoded_bytes());
        let digest = hasher.finalize();
        let mut id = [0u8; 16];
        id.copy_from_slice(&digest[..16]);
        Self(id)
    }
    pub fn to_hex(self) -> String {
        hex(&self.0)
    }
    pub fn parse_hex(s: &str) -> Option<Self> {
        if !is_hex_id(s) {
            return None;
        }
        let mut id = [0u8; 16];
        for i in 0..16 {
            id[i] = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
        }
        Some(Self(id))
    }
}
impl fmt::Display for TrackId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_hex())
    }
}
impl Serialize for TrackId {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_hex())
    }
}
struct TrackIdVisitor;
impl<'de> de::Visitor<'de> for TrackIdVisitor {
    type Value = TrackId;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("32 lowercase hex characters")
    }
    fn visit_str<E: de::Error>(self, v: &str) -> Result<TrackId, E> {
        TrackId::parse_hex(v).ok_or_else(|| de::Error::custom("invalid track id"))
    }
}
impl<'de> Deserialize<'de> for TrackId {
    fn deserialize<D: de::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_str(TrackIdVisitor)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ViewPrefs {
    pub notation: Notation,
    pub size: Size,
    pub art: bool,
    pub fold: bool,
    pub separate_steps: u8,
    pub hide_played: bool,
}
impl ViewPrefs {
    pub fn from_config(cfg: &Config) -> Self {
        Self {
            notation: cfg.notation,
            size: cfg.size,
            art: cfg.art,
            fold: cfg.fold,
            separate_steps: cfg.separate_steps,
            hide_played: cfg.hide_played,
        }
    }
    pub fn apply_to(&self, cfg: &mut Config) {
        cfg.notation = self.notation;
        cfg.size = self.size;
        cfg.art = self.art;
        cfg.fold = self.fold;
        cfg.separate_steps = self.separate_steps.min(3);
        cfg.hide_played = self.hide_played;
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ViewState {
    pub prefs: ViewPrefs,
    pub weights: Weights,
}
impl ViewState {
    pub fn from_app(cfg: &Config, weights: &Weights) -> Self {
        Self {
            prefs: ViewPrefs::from_config(cfg),
            weights: weights.clone(),
        }
    }
    pub fn validate(&self) -> Result<(), String> {
        validate_weights(&self.weights)?;
        if self.prefs.separate_steps > 3 {
            return Err("invalid separate_steps".into());
        }
        Ok(())
    }
}
pub fn validate_weights(w: &Weights) -> Result<(), String> {
    if w.version != 1
        || !w.influence.is_finite()
        || !(0.0..=1.).contains(&w.influence)
        || w.weights.len() > 10_000
        || w.weights
            .values()
            .any(|v| !v.is_finite() || !(0.0..=2.).contains(v))
        || w.weights.keys().any(|k| k.len() > 200)
    {
        return Err("invalid weights".into());
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireKey {
    pub wheel: u8,
    pub minor: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireTrack {
    pub id: TrackId,
    pub title: String,
    pub artist: String,
    pub bpm: f32,
    pub key: WireKey,
    pub genres: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireExcluded {
    pub name: String,
    pub reason: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireLibrary {
    pub folder_label: Option<String>,
    pub tracks: Vec<WireTrack>,
    pub excluded: Vec<WireExcluded>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum AuthMethod {
    Token(String),
    Code(String),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthErrorCode {
    ProtocolMismatch,
    NotPaired,
    BadCode,
    RateLimited,
    Busy,
    Internal,
}
impl AuthErrorCode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ProtocolMismatch => "ProtocolMismatch",
            Self::NotPaired => "NotPaired",
            Self::BadCode => "BadCode",
            Self::RateLimited => "RateLimited",
            Self::Busy => "Busy",
            Self::Internal => "Internal",
        }
    }
    pub fn message(&self) -> &'static str {
        match self {
            Self::ProtocolMismatch => "Incompatible snapview version. Update both machines.",
            Self::NotPaired => {
                "This remote no longer recognises this client. Pair again with a code."
            }
            Self::BadCode => "Incorrect pairing code.",
            Self::RateLimited => "Too many incorrect attempts. Wait a moment and try again.",
            Self::Busy => "Remote is already in use by another client.",
            Self::Internal => "Remote error.",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Message {
    Hello {
        protocol_version: u32,
        client_id: String,
        client_name: String,
    },
    Authenticate {
        method: AuthMethod,
    },
    AuthOk {
        remote_id: String,
        remote_name: String,
        token: Option<String>,
        #[serde(default)]
        lan_party: bool,
    },
    Party {
        packet: Option<Vec<u8>>,
    },
    AuthErr {
        code: AuthErrorCode,
        message: String,
    },
    ClientState {
        view: ViewState,
        selected: Option<TrackId>,
        active: Option<TrackId>,
        played: Vec<TrackId>,
    },
    SeratoState {
        active: Option<TrackId>,
        played: Vec<TrackId>,
    },
    SetSelection {
        selected: Option<TrackId>,
    },
    SetView {
        view: ViewState,
    },
    CoverRequest {
        track_id: TrackId,
    },
    Ping,
    Pong,
    NoLibrary,
    Goodbye {
        reason: String,
    },
    Notice {
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SnapshotHeader {
    pub fingerprint: String,
    pub uncompressed_len: u64,
    pub track_count: usize,
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CoverHeader {
    pub track_id: TrackId,
    pub present: bool,
}

#[derive(Clone, Debug)]
pub enum OutFrame {
    Control(Message),
    Snapshot { header: SnapshotHeader, gz: Vec<u8> },
    Cover { header: CoverHeader, bytes: Vec<u8> },
}

fn write_frame<W: Write>(w: &mut W, kind: u8, body: &[u8]) -> io::Result<()> {
    let len = (body.len() + 1) as u32;
    let mut buf = Vec::with_capacity(body.len() + 5);
    buf.extend_from_slice(&len.to_be_bytes());
    buf.push(kind);
    buf.extend_from_slice(body);
    w.write_all(&buf)
}
#[cfg(test)]
pub fn read_frame<R: Read>(r: &mut R) -> io::Result<Option<(u8, Vec<u8>)>> {
    read_frame_max(r, MAX_ANY_FRAME, std::time::Duration::from_secs(30))
}

/// Read one frame, rejecting lengths over `max_body` before allocating and
/// bounding total frame time by `frame_timeout` once any byte has arrived.
/// `WouldBlock` is only returned when zero bytes were consumed (idle), so
/// callers may safely retry; mid-frame stalls surface as `TimedOut` and the
/// caller must drop the connection rather than resync.
pub fn read_frame_max<R: Read>(
    r: &mut R,
    max_body: usize,
    frame_timeout: std::time::Duration,
) -> io::Result<Option<(u8, Vec<u8>)>> {
    let start = std::time::Instant::now();
    let mut len_buf = [0u8; 4];
    let mut got = 0usize;
    while got < 4 {
        match r.read(&mut len_buf[got..]) {
            Ok(0) => return Ok(None),
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e)
                if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::TimedOut =>
            {
                if got == 0 {
                    // SO_RCVTIMEO reports TimedOut on Windows and WouldBlock
                    // on Unix. Both are idle polls until the first header byte.
                    return Err(io::ErrorKind::WouldBlock.into());
                }
                if start.elapsed() > frame_timeout {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "frame deadline"));
                }
                continue;
            }
            Err(e) => return Err(e),
        }
    }
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > max_body + 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame too large",
        ));
    }
    let mut buf = vec![0u8; len];
    let mut got = 0usize;
    while got < len {
        match r.read(&mut buf[got..]) {
            Ok(0) => return Ok(None),
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e)
                if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::TimedOut =>
            {
                if start.elapsed() > frame_timeout {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "frame deadline"));
                }
                continue;
            }
            Err(e) => return Err(e),
        }
    }
    let kind = buf[0];
    Ok(Some((kind, buf[1..].to_vec())))
}

pub fn write_out_frame<W: Write>(w: &mut W, frame: &OutFrame) -> io::Result<()> {
    match frame {
        OutFrame::Control(msg) => {
            let body = serde_json::to_vec(msg)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
            if body.len() > MAX_CONTROL_FRAME {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "control too large",
                ));
            }
            write_frame(w, FRAME_CONTROL, &body)
        }
        OutFrame::Snapshot { header, gz } => {
            let head = serde_json::to_vec(header)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
            if gz.len() > MAX_SNAPSHOT_COMPRESSED {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "snapshot too large",
                ));
            }
            let mut body = Vec::with_capacity(head.len() + 4 + gz.len());
            body.extend_from_slice(&(head.len() as u32).to_be_bytes());
            body.extend_from_slice(&head);
            body.extend_from_slice(gz);
            write_frame(w, FRAME_SNAPSHOT, &body)
        }
        OutFrame::Cover { header, bytes } => {
            let head = serde_json::to_vec(header)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
            if bytes.len() > MAX_COVER {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "cover too large",
                ));
            }
            let mut body = Vec::with_capacity(head.len() + 4 + bytes.len());
            body.extend_from_slice(&(head.len() as u32).to_be_bytes());
            body.extend_from_slice(&head);
            body.extend_from_slice(bytes);
            write_frame(w, FRAME_COVER, &body)
        }
    }
}

pub fn parse_header_frame<T: serde::de::DeserializeOwned>(body: &[u8]) -> io::Result<(T, Vec<u8>)> {
    if body.len() < 4 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "short frame"));
    }
    let hlen = u32::from_be_bytes(body[..4].try_into().unwrap()) as usize;
    if hlen > MAX_HEADER || body.len() < 4 + hlen {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "bad header length",
        ));
    }
    let header: T = serde_json::from_slice(&body[4..4 + hlen])
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    Ok((header, body[4 + hlen..].to_vec()))
}

pub fn decode_control(body: &[u8]) -> io::Result<Message> {
    if body.len() > MAX_CONTROL_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "control too large",
        ));
    }
    serde_json::from_slice(body)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
}

pub fn encode_control(msg: &Message) -> io::Result<Vec<u8>> {
    serde_json::to_vec(msg).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn track_id_roundtrip() {
        let id = TrackId::from_path(Path::new("/music/a.flac"));
        assert_eq!(TrackId::parse_hex(&id.to_hex()), Some(id));
        assert!(is_hex_id(&id.to_hex()));
        assert_eq!(TrackId::parse_hex("xyz"), None);
        assert_eq!(TrackId::parse_hex(&id.to_hex().to_uppercase()), None);
    }
    #[test]
    fn frame_roundtrip() {
        let mut buf = Vec::new();
        write_out_frame(
            &mut buf,
            &OutFrame::Control(Message::SetSelection {
                selected: Some(TrackId::from_path(Path::new("/x"))),
            }),
        )
        .unwrap();
        let (kind, body) = read_frame(&mut Cursor::new(buf)).unwrap().unwrap();
        assert_eq!(kind, FRAME_CONTROL);
        assert!(matches!(
            decode_control(&body),
            Ok(Message::SetSelection { selected: Some(_) })
        ));
    }
    #[test]
    fn oversize_frame_rejected() {
        let mut data = ((MAX_ANY_FRAME as u32) + 5).to_be_bytes().to_vec();
        data.push(FRAME_CONTROL);
        assert!(read_frame(&mut Cursor::new(data)).is_err());
    }
    #[test]
    fn weights_validation() {
        let mut w = Weights::default();
        assert!(validate_weights(&w).is_ok());
        w.influence = 1.5;
        assert!(validate_weights(&w).is_err());
        w.influence = f32::NAN;
        assert!(validate_weights(&w).is_err());
    }
}

#[cfg(test)]
mod extra_tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn idle_socket_timeouts_are_retryable_only_between_frames() {
        use std::time::Duration;
        struct Timeout(io::ErrorKind);
        impl Read for Timeout {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(self.0.into())
            }
        }
        for kind in [io::ErrorKind::TimedOut, io::ErrorKind::WouldBlock] {
            let mut idle = Timeout(kind);
            assert_eq!(
                read_frame(&mut idle).unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
            for prefix in [&[0u8][..], &[0, 0, 0, 2, FRAME_CONTROL]] {
                let mut stalled = prefix.chain(Timeout(kind));
                let err = read_frame_max(&mut stalled, MAX_ANY_FRAME, Duration::ZERO).unwrap_err();
                assert_eq!(err.kind(), io::ErrorKind::TimedOut);
            }
        }
    }

    #[test]
    fn snapshot_and_cover_frame_roundtrips() {
        let header = SnapshotHeader {
            fingerprint: "ab".repeat(32),
            uncompressed_len: 99,
            track_count: 3,
        };
        let mut buf = Vec::new();
        write_out_frame(
            &mut buf,
            &OutFrame::Snapshot {
                header: header.clone(),
                gz: vec![7, 8, 9],
            },
        )
        .unwrap();
        let (kind, body) = read_frame(&mut Cursor::new(buf)).unwrap().unwrap();
        assert_eq!(kind, FRAME_SNAPSHOT);
        let (got, rest) = parse_header_frame::<SnapshotHeader>(&body).unwrap();
        assert_eq!(got, header);
        assert_eq!(rest, vec![7, 8, 9]);

        let cover = CoverHeader {
            track_id: TrackId::from_path(Path::new("/x.flac")),
            present: true,
        };
        let mut buf = Vec::new();
        write_out_frame(
            &mut buf,
            &OutFrame::Cover {
                header: cover,
                bytes: b"jpeg-bytes".to_vec(),
            },
        )
        .unwrap();
        let (kind, body) = read_frame(&mut Cursor::new(buf)).unwrap().unwrap();
        assert_eq!(kind, FRAME_COVER);
        let (got, rest) = parse_header_frame::<CoverHeader>(&body).unwrap();
        assert_eq!(got, cover);
        assert_eq!(rest, b"jpeg-bytes".to_vec());
    }

    #[test]
    fn truncated_and_zero_frames_rejected() {
        // Length promises 10 bytes, only 3 supplied (Cursor EOF -> None).
        let mut data = 10u32.to_be_bytes().to_vec();
        data.extend_from_slice(&[FRAME_CONTROL, 1, 2]);
        assert!(matches!(
            read_frame(&mut Cursor::new(data)),
            Ok(None) | Err(_)
        ));
        // Zero length.
        let mut data = 0u32.to_be_bytes().to_vec();
        data.push(FRAME_CONTROL);
        assert!(read_frame(&mut Cursor::new(data)).is_err());
        // Bad header length inside a header frame.
        let body = [0xff, 0xff, 0xff, 0xff, 1, 2];
        assert!(parse_header_frame::<SnapshotHeader>(&body).is_err());
        let body = [0, 0];
        assert!(parse_header_frame::<SnapshotHeader>(&body).is_err());
    }

    #[test]
    fn track_id_deterministic() {
        let a = TrackId::from_path(Path::new("/music/song.flac"));
        let b = TrackId::from_path(Path::new("/music/song.flac"));
        assert_eq!(a, b);
        assert_ne!(a, TrackId::from_path(Path::new("/music/other.flac")));
    }

    #[test]
    fn view_state_validation_matrix() {
        let base = ViewState::from_app(&Config::default(), &Weights::default());
        assert!(base.validate().is_ok());
        let mut bad = base.clone();
        bad.weights.version = 2;
        assert!(bad.validate().is_err());
        let mut bad = base.clone();
        bad.weights.weights.insert("house".into(), 2.5);
        assert!(bad.validate().is_err());
        let mut bad = base.clone();
        bad.weights.weights.insert("house".into(), f32::NAN);
        assert!(bad.validate().is_err());
        let mut bad = base.clone();
        bad.prefs.separate_steps = 9;
        assert!(bad.validate().is_err());
    }
}
