# evaTorrent ⚡ (Rust Edition v1.0.0)

> High-performance, ultra-low-memory BitTorrent engine and Web UI rewritten in **Rust** (`tokio` + `axum` + `rusqlite`), drop-in compatible with existing `eva.db` databases and Docker deployments.

evaTorrent v1.0.0 (`rust-rewrite` branch) replaces the Python `asyncio` runtime with a native compiled Rust engine implementing BEP 0003, BEP 0009, and BEP 0015, reducing baseline memory usage on 150 GB+ torrents by **20x–30x** while adding zero-overhead features including **Sequential Streaming Mode**, **HTTP `206 Partial Content` Direct Browser Media Playback**, **Batch Magnet Enrolment**, **Bulk Swarm Controls**, **Keyed DOM Updates**, a **60-FPS `<canvas>` Piece Map Visualizer**, and a **Live Throughput Sparkline**.

---

## Why Rust? Performance Gains Over Python v0.9.5

| Subsystem | Python 3.12 (`main`) | Rust 1.82 (`rust-rewrite`) | Real-World Impact |
|:---|:---|:---|:---|
| **Piece & Block Memory** | Materializes ~10M `Block` objects (~800 MB–1.2 GB heap on a 155 GB torrent) | Contiguous `Vec<u8>` buffer allocated lazily only for active in-flight pieces | **~25x lower RAM** (< 30 MB RSS on 155 GB torrents; zero OOM kills on small LXC hosts) |
| **Peer Availability Bitfields** | `Dict[str, Set[int]]` (~4–8 MB per non-seeder peer on 100k pieces) | Compact 1-bit-per-piece `Bitfield` (12.5 KB per peer for 100k pieces) | **300x smaller per-peer state**; instant bitwise availability checks |
| **Piece Hash Verification** | Synchronous `b"".join()` + `hashlib.sha1` + file open/close per piece | In-place contiguous buffer hashing (`sha1` crate) with zero block concatenation copies | **Zero event-loop lag** during high-speed downloads and startup verification |
| **Peer Wire Framing** | `bytearray` slicing + `del buffer[:n]` memory shifts on every 16 KiB block | `bytes::BytesMut` zero-copy cursor framing (`split_to`) | **Eliminates per-block buffer copies** across 50 concurrent peer streams |
| **WebSocket Broadcast** | Serializes JSON per client in Python loop | `tokio::sync::broadcast` single-serialize lock-free fan-out | **Sub-millisecond telemetry** regardless of connected browser tabs |

---

## New UI/UX & Zero-Overhead Features in v1.0.0

1. **Sequential Download Mode ("Stream First" Toggle)**:
   - Toggle **Sequential Mode** per torrent (from the card, Add Torrent modal, or Inspector drawer) to download pieces in strict ascending order (`0, 1, 2, ...`) so video files can be watched while downloading.
2. **Direct Browser Media Streaming & File Downloads (`HTTP 206 Range`)**:
   - Click **▶ Stream** or **⬇ Save** on any file inside the Inspector **Files** tab to stream `.mp4`/`.webm`/`.mkv` directly inside the built-in HTML5 Video Player modal (or VLC) or download individual files directly over HTTP.
3. **Keyed DOM Diffing & 60-FPS `<canvas>` Piece Map**:
   - WebSocket telemetry updates torrent cards in-place without wiping `innerHTML`, preserving hover states, focus, and button clicks.
   - The Inspector **Piece Map** renders 100,000+ pieces on an HTML5 `<canvas>` in `< 1 ms` with interactive hover tooltips instead of creating 100,000 DOM `<div>` elements.
4. **Live Throughput Sparkline & System Resource Pill**:
   - Real-time 60-second Download/Upload speed history chart in the Live Swarm toolbar, plus live process RAM (`RSS`) and free disk space (`GB free`) indicators in the top navigation bar.
5. **Native Glassmorphic Modals & Bulk Swarm Controls**:
   - Replaces browser `prompt()` and `confirm()` dialogs with native modals for **Delete Torrent** (with a checkbox to also delete downloaded files from disk), **Per-Torrent Speed Limit** (with quick preset pills), and a **Global Speed Schedule Editor** (Day/Night rules).
   - Added **Sort By** (Added, Speed, Progress, Size, Name), **Pause All**, **Resume All**, **Clear Completed**, **Batch Magnet Paste** (multiple magnets/URLs at once), and **Keyboard Shortcuts** (`/` search, `n` add torrent, `s` speed schedule, `1`–`5` switch views, `Esc` close modals).

---

## v1.1.0: Search That Works Like a Search Engine

- **Type it like Google**: `mr nobody 2009 movie`, `watch inception online`, `law and order svu season 2` are understood. Intent words are dropped, the year and `SxxEyy` are pulled out, and both the specific and plain-title forms are searched.
- **Works behind ISP blocks**: every outbound lookup resolves through DNS-over-HTTPS (Cloudflare, then Google), falling back to system DNS. Set `EVA_DOH=0` to turn this off.
- **Indexes**: The Pirate Bay, YTS, Knaben (meta-index over 1337x, Nyaa, EZTV, TorrentGalaxy and more), Torrents-CSV and BitSearch. Each has its own deadline, so one slow site never stalls a search.
- **Ranking**: exact title (and year) matches first, then swarm health; unrelated and adult results are filtered out; typos are recovered through IMDb ("the 4oses" finds *The Roses*).
- **Discover** uses `TMDB_API_KEY` when set, plus keyless IMDb, YTS, TVMaze, OpenLibrary and Steam, merges duplicates and tolerates ±1 release year.
- **Responsive UI**: no sideways scrolling from 375 px phones to wide desktops; search results become cards on phones.
- `cargo run --example search_probe` replays real past searches against the live indexes.

---

## v1.2.0: Let an AI agent download for you

- **API tokens**: click **API** in the top bar to create a token for an agent (shown once, stored hashed, revocable). A token can only search, look titles up, start downloads into the configured download folder and read progress. It can't delete, change settings or manage tokens.
- **Agent endpoints** under `/api/agent/*`; see [docs/AGENT_API.md](docs/AGENT_API.md). The API screen also gives you ready-to-paste instructions for your agent.
- **Fix**: the whole app froze when a download reached its last few pieces (endgame re-sent the same requests in a tight loop). Downloads now finish cleanly.

---

## v1.3.0: More than one person

- **`ALLOWED_EMAILS`**: addresses, separated by commas, that may sign in besides the administrator, with Google or with a code by email. They use the app like the administrator, except for the API tokens: only the administrator can see, create and revoke those.
- Take an address off the list and restart: that person is signed out at once.

---

## v1.4.0: Finished means checked

- **Checked on the disk**: when the last piece has arrived, the whole download is read back from the disk and compared with the checksums of the torrent. A piece that does not match is downloaded again; only then is the download `completed`. Until now a piece counted as soon as it had arrived, even if it could not be written, for example on a full disk.
- **A full disk** stops a download with a message instead of losing data. Make space and press Resume.
- **`EVA_FINISHED_DIR`**: a folder where every finished download leaves a note, `<info hash>.json`, with its name and files, so that another program can take the files over and move them to a library. Take the note away together with the files. evaTorrent then shows the download as *moved*, "Resume All" does not download it again, and a film that somebody is watching in the browser is handed over only when nobody has watched it for 15 minutes (`EVA_STREAM_GRACE_SECS`).
- **Sign-in codes by email really arrive** when `SMTP_*` is set. Since v1.0.0 the page said "check your email", but nothing was sent.
- **A stalled download tries its peers again.** Before, only peers it had never seen got a chance, so many downloads never recovered.
- **Security**: the names in a torrent can no longer lead out of the download folder, and a public torrent cache can no longer hand out a different torrent than the one you chose.

---

## v1.5.0: Subtitles for the whole library

- **`EVA_LIBRARY_DIR`**: the folder where finished films and shows are kept. The Subtitles tab offers its videos too, not only those in the download folder. evaTorrent has to be allowed to write there, because a subtitle is saved beside its video.
- **Only without subtitles** (on by default) shows the videos that have no English subtitle file yet. Untick it to see all.
- A subtitle is saved as `Film.en.srt`, so that players know the language. A second one becomes `Film.en.2.srt`; nothing is replaced.
- **v1.5.1**: an episode is searched by its show, season and number, the best match comes first, and every result says which film or episode it is for.
- **v1.5.2**: results of OpenSubtitles.com can be saved again; the app had asked for them at an address that the site does not have. Subtitles for only the few foreign lines of a film are left out. This site needs a free key in **`OPENSUBTITLES_API_KEY`**.
- **v1.5.3**: the list of subtitles fits on a phone. Its download button was outside the screen, where nobody could reach it.
- **v1.5.4**: a film is searched with its year, so that "Crash (1996)" is not lost behind the better known "Crash (2004)".

---

## Quickstart with Cargo (Local)

```bash
# 1. Switch to the Rust branch (already checked out by default)
git checkout rust-rewrite

# 2. Run the unit & integration test suite
cargo test

# 3. Launch the Web UI server in release mode
cargo run --release -- web --host 127.0.0.1 --port 8080
```

Open **[http://127.0.0.1:8080](http://127.0.0.1:8080)** in your browser.

---

## Quickstart with Docker Compose 🐳

```bash
docker compose up -d
```

Open **[http://localhost:8080](http://localhost:8080)**.
If SMTP is not configured, view your login OTP anytime via:
```bash
docker compose logs -f evatorrent
```

---

## License
MIT License.
