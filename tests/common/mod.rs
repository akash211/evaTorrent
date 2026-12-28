//! A small BitTorrent world inside this computer, so that no test needs the internet:
//! a torrent file, a tracker, and a peer that has all the data.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::{routing::get, Router};
use evatorrent::bencoding::{bencode, BencodeValue};
use evatorrent::peer::protocol::{Bitfield, Handshake, PeerMessage, HANDSHAKE_LEN};
use evatorrent::peer::stream::PeerStreamIterator;
use evatorrent::torrent::{Torrent, TorrentError};
use sha1::{Digest, Sha1};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

pub const PIECE: usize = 16 * 1024;

/// Test data that differs from byte to byte and from seed to seed.
pub fn content(seed: u8, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| (i * 31 + i / 251 + seed as usize * 7 + 1) as u8)
        .collect()
}

pub fn make_torrent(name: &str, files: &[(&str, &[u8])]) -> Torrent {
    let files: Vec<(String, &[u8])> = files
        .iter()
        .map(|(path, data)| (path.replace('/', "|"), *data))
        .collect();
    let files: Vec<(&str, &[u8])> = files.iter().map(|(p, d)| (p.as_str(), *d)).collect();
    make_raw_torrent(name, &files).unwrap()
}

/// Like `make_torrent`, but `|` separates the steps of a path, so that a step can contain
/// anything, as in a torrent made to do harm.
pub fn make_raw_torrent(name: &str, files: &[(&str, &[u8])]) -> Result<Torrent, TorrentError> {
    let bytes = |s: &str| BencodeValue::Bytes(s.as_bytes().to_vec());
    let all: Vec<u8> = files.iter().flat_map(|(_, d)| d.to_vec()).collect();
    let pieces = all.chunks(PIECE).flat_map(Sha1::digest).collect();
    let list = files
        .iter()
        .map(|(path, data)| {
            BencodeValue::Dict(BTreeMap::from([
                (b"length".to_vec(), BencodeValue::Int(data.len() as i64)),
                (
                    b"path".to_vec(),
                    BencodeValue::List(path.split('|').map(bytes).collect()),
                ),
            ]))
        })
        .collect();
    let info = BTreeMap::from([
        (b"files".to_vec(), BencodeValue::List(list)),
        (b"name".to_vec(), bytes(name)),
        (b"piece length".to_vec(), BencodeValue::Int(PIECE as i64)),
        (b"pieces".to_vec(), BencodeValue::Bytes(pieces)),
    ]);
    let root = BTreeMap::from([(b"info".to_vec(), BencodeValue::Dict(info))]);
    Torrent::from_bytes(bencode(&BencodeValue::Dict(root)))
}

/// Puts the files of a torrent into the download folder, as if they had been downloaded.
pub fn put_files(dir: &Path, name: &str, files: &[(&str, &[u8])]) {
    for (path, data) in files {
        let target = dir.join(name).join(path);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(target, data).unwrap();
    }
}

/// A peer that has everything. `asked` are the pieces somebody requested from it.
pub struct Seeder {
    pub tracker_url: String,
    pub asked: Arc<Mutex<BTreeSet<u32>>>,
}

impl Seeder {
    pub async fn start(torrent: &Torrent, files: &[(&str, &[u8])]) -> Self {
        Self::start_busy(torrent, files, 0).await
    }

    /// The same, but it hangs up on the first `refused` visitors.
    pub async fn start_busy(torrent: &Torrent, files: &[(&str, &[u8])], refused: usize) -> Self {
        let data: Arc<Vec<u8>> = Arc::new(files.iter().flat_map(|(_, d)| d.to_vec()).collect());
        let asked = Arc::new(Mutex::new(BTreeSet::new()));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (info_hash, count) = (torrent.info_hash, torrent.piece_count);
        let seen = Arc::clone(&asked);
        tokio::spawn(async move {
            let mut visitors = 0;
            while let Ok((mut stream, _)) = listener.accept().await {
                visitors += 1;
                if visitors <= refused {
                    continue;
                }
                let (data, seen) = (Arc::clone(&data), Arc::clone(&seen));
                tokio::spawn(async move {
                    let mut hello = [0u8; HANDSHAKE_LEN];
                    if stream.read_exact(&mut hello).await.is_err() {
                        return;
                    }
                    let mut have = Bitfield::with_piece_count(count);
                    (0..count).for_each(|i| have.set_piece(i));
                    let mut greeting = Handshake::new(info_hash, *b"-TEST00-000000000000")
                        .encode()
                        .to_vec();
                    greeting.extend(PeerMessage::Bitfield(have).encode());
                    greeting.extend(PeerMessage::Unchoke.encode());
                    let (reader, mut writer) = stream.into_split();
                    if writer.write_all(&greeting).await.is_err() {
                        return;
                    }
                    let mut messages = PeerStreamIterator::new(reader, 1 << 20);
                    while let Ok(Some(message)) = messages.next_message().await {
                        let PeerMessage::Request {
                            index,
                            begin,
                            length,
                        } = message
                        else {
                            continue;
                        };
                        seen.lock().unwrap().insert(index);
                        let from = index as usize * PIECE + begin as usize;
                        let block = data[from..from + length as usize].to_vec();
                        let answer = PeerMessage::Piece {
                            index,
                            begin,
                            block,
                        };
                        if writer.write_all(&answer.encode()).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });

        // The tracker knows one peer: the one above.
        let mut answer = b"d8:intervali60e5:peers6:\x7f\x00\x00\x01".to_vec();
        answer.extend(port.to_be_bytes());
        answer.push(b'e');
        let app = Router::new().route("/announce", get(move || async move { answer }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tracker_url = format!("http://{}/announce", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        Self { tracker_url, asked }
    }

    pub fn asked(&self) -> Vec<u32> {
        self.asked.lock().unwrap().iter().copied().collect()
    }
}

/// Waits until `done` is true, at most 30 seconds.
pub async fn wait_for(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "waited 30 seconds in vain: {what}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
