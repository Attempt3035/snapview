//! Local desktop peers broadcast only a session ID. Track replies are small
//! unicast datagrams; a missed update is repaired by the next discovery poll.
use crate::remote::protocol::{Message, OutFrame, TrackId};
use crate::{library, music::Key, remote::protocol::hostname_or};
use eframe::egui::{ColorImage, Context, TextureHandle};
use image::{ImageFormat, ImageReader, codecs::jpeg::JpegEncoder, imageops};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::{self, Cursor},
    net::{Ipv4Addr, SocketAddr, UdpSocket},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

const PORT: u16 = 47823;
const MAGIC: &[u8] = b"SVP1";
const MAX_PACKET: usize = 1400;
const PERIOD: Duration = Duration::from_millis(1500);
const TTL: Duration = Duration::from_secs(6);
const MAX_PEERS: usize = 64;

#[derive(Clone, Serialize, Deserialize)]
pub struct Song {
    pub device: String,
    pub title: String,
    pub artist: String,
    pub key: Key,
    pub bpm: f32,
    #[serde(default)]
    pub selected: bool,
}

#[derive(Clone)]
pub struct Peer {
    pub song: Song,
    pub art: Option<TextureHandle>,
    revision: u64,
    seen: Instant,
}

type Peers = Arc<Mutex<BTreeMap<u64, Peer>>>;
type Live = Arc<Mutex<Option<PathBuf>>>;
type Relay = Arc<Mutex<Option<Vec<u8>>>>;

#[derive(Default)]
struct Sources {
    relay: Option<Relay>,
    paths: HashSet<PathBuf>,
    live: Live,
    selection: Live,
}

// The follower owns the files and the live watcher. Only the remote opens
// a LAN socket. Dropping the selection sender ends this connection's worker.
pub fn forward(
    tracks: Arc<HashMap<TrackId, PathBuf>>,
    live: Live,
    selected: Option<TrackId>,
    writer: mpsc::SyncSender<OutFrame>,
) -> mpsc::Sender<Option<TrackId>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let sources = Sources {
            paths: tracks.values().cloned().collect(),
            live,
            ..Default::default()
        };
        let mut selection = selected;
        let mut previous = None;
        loop {
            *sources.selection.lock().unwrap() = selection.and_then(|id| tracks.get(&id).cloned());
            let current = sources.current();
            if current != previous {
                let packet = current
                    .as_ref()
                    .and_then(|(path, selected)| announcement(0, path, *selected));
                let retry = current.is_some() && packet.is_none();
                if writer
                    .send(OutFrame::Control(Message::Party { packet }))
                    .is_err()
                {
                    break;
                }
                previous = if retry { None } else { current };
            }
            match rx.recv_timeout(PERIOD) {
                Ok(id) => selection = rx.try_iter().last().unwrap_or(id),
                Err(mpsc::RecvTimeoutError::Timeout) => (),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    });
    tx
}

pub fn valid_relay(packet: &[u8]) -> bool {
    packet.len() <= MAX_PACKET && packet.starts_with(&hello(0)) && decode(packet).is_some()
}

impl Sources {
    fn current(&self) -> Option<(PathBuf, bool)> {
        if let Some(path) = self
            .live
            .lock()
            .unwrap()
            .as_ref()
            .filter(|p| self.paths.contains(*p))
        {
            return Some((path.clone(), false));
        }
        self.selection
            .lock()
            .unwrap()
            .clone()
            .map(|path| (path, true))
    }
}

#[derive(Default)]
pub struct Party {
    relay: Relay,
    stop: Option<mpsc::Sender<()>>,
    peers: Peers,
    selection: Live,
    status: Arc<Mutex<String>>,
}

impl Party {
    pub fn set_relay(&self, packet: Option<Vec<u8>>) {
        *self.relay.lock().unwrap() = packet;
    }

    pub fn remote(&mut self, ctx: &Context) {
        if self.stop.is_none() {
            self.start(
                Sources {
                    relay: Some(self.relay.clone()),
                    ..Default::default()
                },
                ctx,
            );
        }
    }
    pub fn update(
        &mut self,
        local: bool,
        lib: &library::Library,
        selected: Option<usize>,
        live: &Live,
        ctx: &Context,
    ) {
        if !local {
            if self.stop.take().is_some() {
                *self = Self::default();
            }
            return;
        }
        let path = selected.and_then(|i| lib.tracks.get(i)).map(|t| &t.path);
        {
            let mut current = self.selection.lock().unwrap();
            if current.as_ref() != path {
                *current = path.cloned();
            }
        }
        if self.stop.is_some() {
            return;
        }
        // The worker follows deck changes even while the window is occluded.
        let sources = Sources {
            relay: None,
            paths: lib.tracks.iter().map(|t| t.path.clone()).collect(),
            live: live.clone(),
            selection: self.selection.clone(),
        };
        self.start(sources, ctx);
    }

    fn start(&mut self, sources: Sources, ctx: &Context) {
        let (tx, rx) = mpsc::channel();
        self.stop = Some(tx);
        let (peers, status, ctx) = (self.peers.clone(), self.status.clone(), ctx.clone());
        std::thread::spawn(move || {
            while rx.try_recv() == Err(mpsc::TryRecvError::Empty) {
                if let Err(err) = run(&sources, &status, &peers, &ctx, &rx) {
                    *status.lock().unwrap() = format!("UDP {PORT} unavailable: {err}");
                    peers.lock().unwrap().clear();
                    ctx.request_repaint();
                    if rx.recv_timeout(Duration::from_secs(3)).is_ok() {
                        break;
                    }
                }
            }
        });
    }

    pub fn peers(&self) -> Vec<Peer> {
        self.peers.lock().unwrap().values().cloned().collect()
    }

    pub fn status(&self) -> String {
        self.status.lock().unwrap().clone()
    }
}

fn hello(id: u64) -> Vec<u8> {
    [MAGIC, &id.to_be_bytes()].concat()
}

fn short(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(64).collect()
}

fn announcement(id: u64, path: &Path, selected: bool) -> Option<Vec<u8>> {
    let t = library::track(path).ok()?;
    let song = Song {
        device: short(&hostname_or("DJ")),
        title: short(&t.title),
        artist: short(&t.artist),
        key: t.key,
        bpm: t.bpm,
        selected,
    };
    let pixels = library::cover(path).and_then(|data| image::RgbaImage::from_raw(256, 256, data));
    encode(id, rand::random(), &song, pixels.as_ref())
}

fn encode(
    id: u64,
    revision: u64,
    song: &Song,
    pixels: Option<&image::RgbaImage>,
) -> Option<Vec<u8>> {
    let json = serde_json::to_vec(song).ok()?;
    let mut packet = hello(id);
    packet.extend(revision.to_be_bytes());
    packet.extend((json.len() as u16).to_be_bytes());
    packet.extend(json);
    if packet.len() > MAX_PACKET {
        return None;
    }
    if let Some(image) = pixels {
        for size in [56, 40, 28] {
            let thumb = imageops::thumbnail(image, size, size);
            let mut jpeg = Vec::new();
            if JpegEncoder::new_with_quality(&mut jpeg, 55)
                .encode_image(&thumb)
                .is_ok()
                && packet.len() + jpeg.len() <= MAX_PACKET
            {
                packet.extend(jpeg);
                break;
            }
        }
    }
    Some(packet)
}

fn sender(packet: &[u8], me: u64) -> Option<u64> {
    let id = u64::from_be_bytes(packet.strip_prefix(MAGIC)?.get(..8)?.try_into().ok()?);
    (id != me && packet.len() <= MAX_PACKET).then_some(id)
}

fn decode(packet: &[u8]) -> Option<(u64, Song, &[u8])> {
    let revision = u64::from_be_bytes(packet.get(12..20)?.try_into().ok()?);
    let size = u16::from_be_bytes(packet.get(20..22)?.try_into().ok()?) as usize;
    let song: Song = serde_json::from_slice(packet.get(22..22 + size)?).ok()?;
    if song.key.0 >= 12
        || !(0.0..=1000.).contains(&song.bpm)
        || song.bpm == 0.
        || [&song.device, &song.title, &song.artist]
            .iter()
            .any(|s| s.len() > 256 || s.chars().any(char::is_control))
    {
        return None;
    }
    Some((revision, song, &packet[22 + size..]))
}

fn texture(ctx: &Context, bytes: &[u8]) -> Option<TextureHandle> {
    let (w, h) = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Jpeg)
        .into_dimensions()
        .ok()?;
    if w != h || !(1..=56).contains(&w) {
        return None;
    }
    let rgb = image::load_from_memory_with_format(bytes, ImageFormat::Jpeg)
        .ok()?
        .into_rgb8();
    Some(ctx.load_texture(
        "LAN Party cover",
        ColorImage::from_rgb([w as usize, h as usize], &rgb),
        Default::default(),
    ))
}

// Only reply on directly attached IPv4 networks. Skip point-to-point links.
fn networks() -> Vec<(u32, u32)> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|iface| {
            let if_addrs::IfAddr::V4(addr) = iface.addr else {
                return None;
            };
            let mask = u32::from(addr.netmask);
            (!addr.ip.is_loopback() && mask != 0 && mask.count_ones() < 31)
                .then_some((u32::from(addr.ip) & mask, mask))
        })
        .collect()
}

fn run(
    sources: &Sources,
    status: &Mutex<String>,
    peers: &Peers,
    ctx: &Context,
    stop: &mpsc::Receiver<()>,
) -> io::Result<()> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, PORT))?;
    socket.set_broadcast(true)?;
    socket.set_ttl(1)?;
    socket.set_read_timeout(Some(Duration::from_millis(200)))?;
    let me = rand::random();
    let beacon = hello(me);
    let mut next = Instant::now();
    let mut nets = Vec::new();
    let mut sent = HashMap::<Ipv4Addr, Instant>::new();
    let mut discovered = HashMap::<u64, Instant>::new();
    let mut current = None;
    let mut reply = None;
    // Winsock reports WSAEMSGSIZE instead of truncating oversized packets.
    let mut buf = [0; 65535];
    while stop.try_recv() == Err(mpsc::TryRecvError::Empty) {
        if Instant::now() >= next {
            next = Instant::now() + PERIOD;
            if let Some(relay) = &sources.relay {
                reply = relay.lock().unwrap().clone();
                if let Some(bytes) = &mut reply {
                    bytes[4..12].copy_from_slice(&me.to_be_bytes());
                }
            } else {
                let active = sources.current();
                if current != active || (active.is_some() && reply.is_none()) {
                    current = active;
                    reply = current
                        .as_ref()
                        .and_then(|(p, selected)| announcement(me, p, *selected));
                }
            }
            nets = networks();
            let mut broadcast = false;
            for &(net, mask) in &nets {
                broadcast |= socket
                    .send_to(&beacon, (Ipv4Addr::from(net | !mask), PORT))
                    .is_ok();
            }
            sent.retain(|_, at| at.elapsed() < TTL);
            discovered.retain(|_, at| at.elapsed() < TTL);
            let sharing = match (&current, &reply) {
                (None, Some(_)) => "Sharing paired track",
                (None, None) => "Listening · select a track to share",
                (Some(_), None) => "Unable to read track",
                (Some((_, true)), _) => "Sharing selection",
                (Some((_, false)), _) => "Sharing Serato deck",
            };
            let message = if broadcast {
                format!(
                    "{sharing} · {} other devices detected · UDP {PORT}",
                    discovered.len()
                )
            } else {
                format!("No available IPv4 broadcast network on UDP {PORT}")
            };
            let changed = {
                let mut text = status.lock().unwrap();
                let changed = *text != message;
                *text = message;
                changed
            };
            if changed {
                ctx.request_repaint()
            }
            let mut list = peers.lock().unwrap();
            let before = list.len();
            list.retain(|_, peer| peer.seen.elapsed() < TTL);
            let changed = before != list.len();
            drop(list);
            if changed {
                ctx.request_repaint()
            }
        }
        let (len, addr) = match socket.recv_from(&mut buf) {
            Ok((len, SocketAddr::V4(addr))) => (len, addr),
            Ok(_) => continue,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut
                        | io::ErrorKind::WouldBlock
                        | io::ErrorKind::Interrupted
                        | io::ErrorKind::ConnectionReset
                ) =>
            {
                continue;
            }
            Err(e) => return Err(e),
        };
        let ip = *addr.ip();
        if addr.port() != PORT || !nets.iter().any(|&(net, mask)| u32::from(ip) & mask == net) {
            continue;
        }
        let bytes = &buf[..len];
        let Some(id) = sender(bytes, me) else {
            continue;
        };
        if discovered.len() < MAX_PEERS || discovered.contains_key(&id) {
            discovered.insert(id, Instant::now());
        }
        if len == beacon.len() {
            if let Some(data) = &reply
                && (sent.len() < MAX_PEERS || sent.contains_key(&ip))
                && sent
                    .get(&ip)
                    .is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
                && stop.try_recv() == Err(mpsc::TryRecvError::Empty)
            {
                let _ = socket.send_to(data, addr);
                sent.insert(ip, Instant::now());
            }
            continue;
        }
        receive(peers, ctx, id, bytes);
    }
    Ok(())
}

fn receive(peers: &Peers, ctx: &Context, id: u64, bytes: &[u8]) {
    let Some((revision, song, cover)) = decode(bytes) else {
        return;
    };
    {
        let mut list = peers.lock().unwrap();
        if let Some(peer) = list.get_mut(&id) {
            if peer.revision == revision {
                peer.seen = Instant::now();
                return;
            }
            if peer.seen.elapsed() < Duration::from_millis(250) {
                return;
            }
        } else if list.len() >= MAX_PEERS {
            return;
        }
    }
    let art = texture(ctx, cover);
    peers.lock().unwrap().insert(
        id,
        Peer {
            song,
            art,
            revision,
            seen: Instant::now(),
        },
    );
    ctx.request_repaint();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song() -> Song {
        Song {
            device: "Booth".into(),
            title: "Night 夜".into(),
            artist: "DJ".into(),
            key: Key(6, true),
            bpm: 125.5,
            selected: false,
        }
    }

    #[test]
    fn relay_requires_a_bounded_song_with_placeholder_identity() {
        let mut packet = encode(0, 123, &song(), None).unwrap();
        assert!(valid_relay(&packet));
        assert!(!valid_relay(&hello(0)));
        assert!(!valid_relay(&encode(1, 123, &song(), None).unwrap()));
        packet.resize(MAX_PACKET + 1, 0);
        assert!(!valid_relay(&packet));
    }

    #[test]
    fn selection_is_shared_until_a_local_deck_is_available() {
        let track = PathBuf::from("track.mp3");
        let sources = Sources {
            paths: HashSet::from([track.clone()]),
            ..Default::default()
        };
        assert_eq!(sources.current(), None);
        *sources.selection.lock().unwrap() = Some(track.clone());
        assert_eq!(sources.current(), Some((track.clone(), true)));
        *sources.live.lock().unwrap() = Some("outside.mp3".into());
        assert_eq!(sources.current(), Some((track.clone(), true)));
        *sources.live.lock().unwrap() = Some(track.clone());
        assert_eq!(sources.current(), Some((track, false)));
        *sources.selection.lock().unwrap() = None;
        *sources.live.lock().unwrap() = None;
        assert_eq!(sources.current(), None);
    }

    #[test]
    fn selection_flag_is_compatible_with_original_deck_packets() {
        let old = serde_json::json!({"device":"DJ","title":"Song","artist":"Artist","bpm":120,"key":[3,false]});
        let mut song: Song = serde_json::from_value(old).unwrap();
        assert!(!song.selected);
        song.selected = true;
        let bytes = encode(5, 6, &song, None).unwrap();
        assert!(decode(&bytes).unwrap().1.selected);
    }

    #[test]
    fn udp_exchange_shares_small_cover_and_keeps_same_key_peers_distinct() {
        let socket = || {
            let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            socket
        };
        let (a, b) = (socket(), socket());
        let mut buf = [0; MAX_PACKET + 1];
        a.send_to(&hello(1), b.local_addr().unwrap()).unwrap();
        let (n, from) = b.recv_from(&mut buf).unwrap();
        assert_eq!(sender(&buf[..n], 2), Some(1));
        assert_eq!(sender(&buf[..n], 1), None);
        let art =
            image::RgbaImage::from_fn(256, 256, |x, y| image::Rgba([x as u8, y as u8, 55, 255]));
        let packet = encode(2, 42, &song(), Some(&art)).unwrap();
        b.send_to(&packet, from).unwrap();
        let (n, _) = a.recv_from(&mut buf).unwrap();
        let bytes = &buf[..n];
        assert!(n <= MAX_PACKET);
        let peers = Peers::default();
        let ctx = Context::default();
        let id = sender(bytes, 1).unwrap();
        receive(&peers, &ctx, id, bytes);
        receive(&peers, &ctx, id, bytes);
        receive(&peers, &ctx, 3, &encode(3, 7, &song(), None).unwrap());
        let peers = peers.lock().unwrap();
        assert_eq!(peers.len(), 2);
        assert_eq!(peers[&2].song.key, song().key);
        assert_eq!(peers[&2].song.bpm, 125.5);
        assert_eq!(peers[&2].song.title, song().title);
        assert!(peers[&2].art.is_some());
        assert!(peers[&3].art.is_none());
    }

    #[test]
    fn ignores_unrelated_or_invalid_advertisements() {
        assert_eq!(sender(&[0; 32], 1), None);
        assert!(decode(&hello(1)).is_none());
        let mut invalid = song();
        invalid.key.0 = 12;
        assert!(decode(&encode(1, 1, &invalid, None).unwrap()).is_none());
        invalid = song();
        invalid.bpm = -1.;
        assert!(decode(&encode(1, 1, &invalid, None).unwrap()).is_none());
        let packet = encode(2, 3, &song(), None).unwrap();
        for i in 0..packet.len() {
            assert!(decode(&packet[..i]).is_none());
        }
    }
}
