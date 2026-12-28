//! Local desktop peers broadcast only a session ID. Track replies are small
//! unicast datagrams; a missed update is repaired by the next discovery poll.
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

#[derive(Default)]
pub struct Party {
    stop: Option<mpsc::Sender<()>>,
    peers: Peers,
}

impl Party {
    pub fn update(&mut self, local: bool, lib: &library::Library, live: &Live, ctx: &Context) {
        if !local || lib.tracks.is_empty() {
            if self.stop.take().is_some() {
                self.peers = Peers::default();
            }
            return;
        }
        if self.stop.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.stop = Some(tx);
        // The worker follows deck changes even while the window is occluded.
        let paths = lib.tracks.iter().map(|t| t.path.clone()).collect();
        let (peers, live, ctx) = (self.peers.clone(), live.clone(), ctx.clone());
        std::thread::spawn(move || {
            while rx.try_recv() == Err(mpsc::TryRecvError::Empty) {
                if let Err(err) = run(&paths, &live, &peers, &ctx, &rx) {
                    eprintln!("LAN Party unavailable: {err}");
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
}

fn hello(id: u64) -> Vec<u8> {
    [MAGIC, &id.to_be_bytes()].concat()
}

fn short(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(64).collect()
}

fn announcement(id: u64, path: &Path) -> Option<Vec<u8>> {
    let t = library::track(path).ok()?;
    let song = Song {
        device: short(&hostname_or("DJ")),
        title: short(&t.title),
        artist: short(&t.artist),
        key: t.key,
        bpm: t.bpm,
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
    paths: &HashSet<PathBuf>,
    live: &Live,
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
    let mut current = None;
    let mut reply = None;
    // Winsock reports WSAEMSGSIZE instead of truncating oversized packets.
    let mut buf = [0; 65535];
    while stop.try_recv() == Err(mpsc::TryRecvError::Empty) {
        if Instant::now() >= next {
            next = Instant::now() + PERIOD;
            let active = live.lock().unwrap().clone().filter(|p| paths.contains(p));
            if current != active || (active.is_some() && reply.is_none()) {
                current = active;
                reply = current.as_ref().and_then(|p| announcement(me, p));
            }
            nets = networks();
            for &(net, mask) in &nets {
                let _ = socket.send_to(&beacon, (Ipv4Addr::from(net | !mask), PORT));
            }
            sent.retain(|_, at| at.elapsed() < TTL);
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
        }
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
