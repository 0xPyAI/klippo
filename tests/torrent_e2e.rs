//! BitTorrent downloads against a local tracker and a local seeder (both on
//! 127.0.0.1, no other network): a .torrent file, a magnet link, a choice of
//! files, a stop and a resume, and a file that is in the way.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use klippo::core::engine::DownloadStopped;
use klippo::core::torrent::{info_from_torrent_file, TorrentGrabber, TorrentInfo, TorrentSettings};
use sha1::{Digest, Sha1};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const PIECE: usize = 16384;

fn bstr(out: &mut Vec<u8>, v: &[u8]) {
    out.extend_from_slice(format!("{}:", v.len()).as_bytes());
    out.extend_from_slice(v);
}

fn bint(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(format!("i{}e", v).as_bytes());
}

/// Bytes that do not repeat, so a piece in the wrong place fails its hash.
fn content(seed: u32, len: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x >> 8) as u8
        })
        .collect()
}

struct Torrent {
    info: Vec<u8>,
    file: Vec<u8>,
    hash: [u8; 20],
    data: Vec<u8>,
    files: Vec<(String, Vec<u8>)>,
}

impl Torrent {
    fn new(name: &str, files: &[(&str, Vec<u8>)], announce: &str) -> Arc<Self> {
        let data: Vec<u8> = files.iter().flat_map(|f| f.1.clone()).collect();
        let mut pieces = Vec::new();
        for chunk in data.chunks(PIECE) {
            pieces.extend_from_slice(&Sha1::digest(chunk));
        }
        let mut info = b"d".to_vec();
        if files.len() == 1 {
            bstr(&mut info, b"length");
            bint(&mut info, data.len() as u64);
        } else {
            bstr(&mut info, b"files");
            info.push(b'l');
            for (path, bytes) in files {
                info.push(b'd');
                bstr(&mut info, b"length");
                bint(&mut info, bytes.len() as u64);
                bstr(&mut info, b"path");
                info.push(b'l');
                for part in path.split('/') {
                    bstr(&mut info, part.as_bytes());
                }
                info.extend_from_slice(b"ee");
            }
            info.push(b'e');
        }
        bstr(&mut info, b"name");
        bstr(&mut info, name.as_bytes());
        bstr(&mut info, b"piece length");
        bint(&mut info, PIECE as u64);
        bstr(&mut info, b"pieces");
        bstr(&mut info, &pieces);
        info.push(b'e');
        let mut file = b"d".to_vec();
        bstr(&mut file, b"announce");
        bstr(&mut file, announce.as_bytes());
        bstr(&mut file, b"info");
        file.extend_from_slice(&info);
        file.push(b'e');
        let hash: [u8; 20] = Sha1::digest(&info).into();
        let files = files.iter().map(|(p, b)| (p.to_string(), b.clone())).collect();
        Arc::new(Self { info, file, hash, data, files })
    }

    fn hex(&self) -> String {
        self.hash.iter().map(|b| format!("{:02x}", b)).collect()
    }

    fn pieces(&self) -> usize {
        self.data.len().div_ceil(PIECE)
    }
}

/// What the seeder did, for the checks.
#[derive(Default)]
struct Served {
    blocks: AtomicUsize,
    metadata: AtomicUsize,
    /// Wait before each block (ms), to make a download slow enough to stop.
    delay_ms: AtomicU64,
}

/// A tracker that names the seeder for every torrent.
async fn tracker(listener: TcpListener, seeder_port: u16) {
    loop {
        let Ok((mut s, _)) = listener.accept().await else { return };
        tokio::spawn(async move {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                match s.read(&mut chunk).await {
                    Ok(0) | Err(_) => return,
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                }
            }
            let mut body = b"d".to_vec();
            bstr(&mut body, b"complete");
            bint(&mut body, 1);
            bstr(&mut body, b"incomplete");
            bint(&mut body, 0);
            bstr(&mut body, b"interval");
            bint(&mut body, 30);
            bstr(&mut body, b"peers");
            let mut peer = vec![127, 0, 0, 1];
            peer.extend_from_slice(&seeder_port.to_be_bytes());
            bstr(&mut body, &peer);
            body.push(b'e');
            let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = s.write_all(head.as_bytes()).await;
            let _ = s.write_all(&body).await;
        });
    }
}

/// A seeder for the given torrents (BitTorrent wire protocol, BEP 10 and BEP 9).
async fn seeder(listener: TcpListener, torrents: Vec<Arc<Torrent>>, served: Arc<Served>) {
    loop {
        let Ok((s, _)) = listener.accept().await else { return };
        let torrents = torrents.clone();
        let served = served.clone();
        tokio::spawn(async move {
            let _ = serve_peer(s, torrents, served).await;
        });
    }
}

async fn send(s: &mut TcpStream, id: u8, payload: &[u8]) -> std::io::Result<()> {
    let mut msg = ((payload.len() + 1) as u32).to_be_bytes().to_vec();
    msg.push(id);
    msg.extend_from_slice(payload);
    s.write_all(&msg).await
}

/// The integer after `key` in a bencoded dictionary (enough for these messages).
fn bencoded_int(data: &[u8], key: &[u8]) -> Option<u64> {
    let mut pattern = format!("{}:", key.len()).into_bytes();
    pattern.extend_from_slice(key);
    pattern.push(b'i');
    let at = data.windows(pattern.len()).position(|w| w == pattern)? + pattern.len();
    let end = data[at..].iter().position(|b| *b == b'e')? + at;
    std::str::from_utf8(&data[at..end]).ok()?.parse().ok()
}

async fn serve_peer(mut s: TcpStream, torrents: Vec<Arc<Torrent>>, served: Arc<Served>) -> std::io::Result<()> {
    let mut hs = [0u8; 68];
    s.read_exact(&mut hs).await?;
    let Some(t) = torrents.iter().find(|t| t.hash[..] == hs[28..48]).cloned() else { return Ok(()) };
    let mut reply = b"\x13BitTorrent protocol".to_vec();
    reply.extend_from_slice(&[0, 0, 0, 0, 0, 0x10, 0, 0]);
    reply.extend_from_slice(&t.hash);
    reply.extend_from_slice(b"-KT0001-seedertest01");
    s.write_all(&reply).await?;

    let pieces = t.pieces();
    let mut bitfield = vec![0u8; pieces.div_ceil(8)];
    for i in 0..pieces {
        bitfield[i / 8] |= 0x80 >> (i % 8);
    }
    send(&mut s, 5, &bitfield).await?;
    if hs[25] & 0x10 != 0 {
        let mut ext = vec![0u8];
        ext.extend_from_slice(b"d1:md11:ut_metadatai3ee13:metadata_size");
        bint(&mut ext, t.info.len() as u64);
        ext.push(b'e');
        send(&mut s, 20, &ext).await?;
    }
    let mut their_metadata_id = 0u8;
    loop {
        let mut len = [0u8; 4];
        s.read_exact(&mut len).await?;
        let len = u32::from_be_bytes(len) as usize;
        if len == 0 {
            continue;
        }
        let mut msg = vec![0u8; len];
        s.read_exact(&mut msg).await?;
        match msg[0] {
            2 => send(&mut s, 1, &[]).await?,
            6 if msg.len() >= 13 => {
                let index = u32::from_be_bytes(msg[1..5].try_into().unwrap()) as usize;
                let begin = u32::from_be_bytes(msg[5..9].try_into().unwrap()) as usize;
                let length = u32::from_be_bytes(msg[9..13].try_into().unwrap()) as usize;
                let start = index * PIECE + begin;
                let Some(block) = t.data.get(start..start + length) else { continue };
                let delay = served.delay_ms.load(Ordering::Relaxed);
                if delay > 0 {
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                }
                let mut payload = msg[1..9].to_vec();
                payload.extend_from_slice(block);
                send(&mut s, 7, &payload).await?;
                served.blocks.fetch_add(1, Ordering::Relaxed);
            }
            20 if msg.len() >= 2 => {
                if msg[1] == 0 {
                    their_metadata_id = bencoded_int(&msg[2..], b"ut_metadata").unwrap_or(0) as u8;
                } else if msg[1] == 3 && bencoded_int(&msg[2..], b"msg_type") == Some(0) {
                    let piece = bencoded_int(&msg[2..], b"piece").unwrap_or(0) as usize;
                    let part = t.info.chunks(PIECE).nth(piece).unwrap_or(&[]);
                    let mut payload = vec![their_metadata_id];
                    payload.extend_from_slice(b"d8:msg_typei1e5:piece");
                    bint(&mut payload, piece as u64);
                    payload.extend_from_slice(b"10:total_size");
                    bint(&mut payload, t.info.len() as u64);
                    payload.push(b'e');
                    payload.extend_from_slice(part);
                    send(&mut s, 20, &payload).await?;
                    served.metadata.fetch_add(1, Ordering::Relaxed);
                }
            }
            _ => {}
        }
    }
}

async fn run_grabber(grabber: &TorrentGrabber) -> Result<PathBuf, Box<dyn std::error::Error + Send + Sync>> {
    tokio::time::timeout(Duration::from_secs(90), grabber.run()).await.map_err(|_| "the download took more than 90 s")?
}

fn files_under(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(base, &p, out);
            } else {
                let rel = p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
                out.push((rel, std::fs::read(&p).unwrap()));
            }
        }
    }
    walk(dir, dir, &mut out);
    out.sort();
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn torrents_download_from_local_peers() {
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("out");
    std::fs::create_dir_all(&out).unwrap();
    let settings = TorrentSettings { dht: false, data_dir: root.path().join("data"), upload_bps: 0 };

    let seed_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let seed_port = seed_listener.local_addr().unwrap().port();
    let tracker_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let announce = format!("http://127.0.0.1:{}/announce", tracker_listener.local_addr().unwrap().port());

    // One file of 5.5 pieces; three files (one in a subfolder) across piece borders; a slow one.
    let single = Torrent::new("movie.mkv", &[("movie.mkv", content(1, PIECE * 5 + PIECE / 2))], &announce);
    let many = Torrent::new("Show: Season 1", &[("e1.mkv", content(2, PIECE * 2 + 100)), ("extras/e2.mkv", content(3, PIECE + 7)), ("e3.srt", content(4, 3000))], &announce);
    let slow = Torrent::new("slow.bin", &[("slow.bin", content(5, PIECE * 40))], &announce);
    let served = Arc::new(Served::default());
    tokio::spawn(tracker(tracker_listener, seed_port));
    tokio::spawn(seeder(seed_listener, vec![single.clone(), many.clone(), slow.clone()], served.clone()));

    // 1. A .torrent file on disk; a file of the same name is in the way and stays as it is.
    let torrent_path = root.path().join("movie.torrent");
    std::fs::write(&torrent_path, &single.file).unwrap();
    std::fs::write(out.join("movie.mkv"), b"my own file").unwrap();
    let grabber = TorrentGrabber::new(&torrent_path.to_string_lossy(), &out.join("movie.mkv"), settings.clone());
    let got = run_grabber(&grabber).await.expect("the .torrent download");
    assert_eq!(got, out.join("movie (2).mkv"));
    assert_eq!(std::fs::read(&got).unwrap(), single.data);
    assert_eq!(std::fs::read(out.join("movie.mkv")).unwrap(), b"my own file");
    assert!(!TorrentGrabber::work_dir_for(&out.join("movie.mkv")).exists(), "the work folder goes");
    assert_eq!(grabber.progress().bytes.load(Ordering::Relaxed), single.data.len() as u64);

    // 2. A magnet link: the metadata comes from the peer; the folder takes the torrent's name.
    let magnet = format!("magnet:?xt=urn:btih:{}&dn=Show&tr={}", many.hex(), announce);
    let reported: Arc<Mutex<Option<TorrentInfo>>> = Arc::default();
    let mut grabber = TorrentGrabber::new(&magnet, &out.join("Show"), settings.clone());
    grabber.set_auto_name(true);
    let r = reported.clone();
    grabber.on_info(move |info| *r.lock().unwrap() = Some(info.clone()));
    let got = run_grabber(&grabber).await.expect("the magnet download");
    assert_eq!(got, out.join(info_from_torrent_file(&many.file).unwrap().save_name()));
    let mut want = many.files.clone();
    want.sort();
    assert_eq!(files_under(&got), want);
    let info = reported.lock().unwrap().clone().expect("the name and files were reported");
    assert_eq!((info.files.len(), info.total_size(), info.single_file), (3, many.data.len() as u64, false));
    assert!(served.metadata.load(Ordering::Relaxed) > 0, "the metadata came from the peer");
    assert!(!settings.metadata_file(&many.hex()).unwrap().exists(), "the kept metadata goes when the download is complete");

    // 3. Only the second file: the others (which can hold the ends of its pieces) go.
    let mut grabber = TorrentGrabber::new(&magnet, &out.join("Only e2"), settings.clone());
    grabber.set_only_files(Some(vec![1]));
    let got = run_grabber(&grabber).await.expect("the download of one file");
    assert_eq!(files_under(&got), vec![("extras/e2.mkv".to_string(), many.files[1].1.clone())]);
    // The progress counts the chosen file, not the whole pieces around it.
    assert_eq!(grabber.progress().bytes.load(Ordering::Relaxed), many.files[1].1.len() as u64);
    assert_eq!(grabber.progress().estimated_total(), Some(many.files[1].1.len() as u64));

    // 4. Stop part way, then start again: the pieces on disk are checked and kept.
    served.delay_ms.store(40, Ordering::Relaxed);
    let magnet = format!("magnet:?xt=urn:btih:{}&tr={}", slow.hex(), announce);
    let save = out.join("slow.bin");
    let grabber = Arc::new(TorrentGrabber::new(&magnet, &save, settings.clone()));
    let progress = grabber.progress();
    let control = grabber.control();
    let job = {
        let g = grabber.clone();
        tokio::spawn(async move { g.run().await.map_err(|e| e.is::<DownloadStopped>()) })
    };
    let total = slow.data.len() as u64;
    let t0 = std::time::Instant::now();
    while progress.bytes.load(Ordering::Relaxed) < total / 4 {
        assert!(t0.elapsed() < Duration::from_secs(60), "no progress");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    control.stop();
    assert_eq!(job.await.unwrap(), Err(true), "a stop ends the download as stopped");
    let have = progress.bytes.load(Ordering::Relaxed);
    assert!(have < total, "stopped before the end");
    assert!(TorrentGrabber::work_dir_for(&save).exists(), "the work folder stays for the resume");
    let info_hash = slow.hex();
    assert!(settings.metadata_file(&info_hash).unwrap().exists(), "the metadata is kept for the resume");

    served.delay_ms.store(0, Ordering::Relaxed);
    let blocks_before = served.blocks.load(Ordering::Relaxed);
    let metadata_before = served.metadata.load(Ordering::Relaxed);
    let mut grabber = TorrentGrabber::new(&magnet, &save, settings.clone());
    grabber.set_info_hash(Some(info_hash.clone()));
    let got = run_grabber(&grabber).await.expect("the resumed download");
    assert_eq!(got, save);
    assert_eq!(std::fs::read(&save).unwrap(), slow.data);
    let blocks = served.blocks.load(Ordering::Relaxed) - blocks_before;
    assert!(blocks < slow.pieces(), "the resume asked for {} of {} pieces", blocks, slow.pieces());
    assert_eq!(served.metadata.load(Ordering::Relaxed), metadata_before, "the resume used the kept metadata");
    assert!(!TorrentGrabber::work_dir_for(&save).exists());
}
