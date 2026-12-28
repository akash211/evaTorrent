//! What happens when a download is complete: every piece is read back from the disk,
//! and only then the download counts as finished and is handed over.
//!
//! No test here needs the internet: `common` has a tracker and a peer of its own.

mod common;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use common::{content, make_raw_torrent, make_torrent, put_files, wait_for, Seeder, PIECE};
use evatorrent::db::Database;
use evatorrent::engine::manager::EngineManager;
use evatorrent::engine::session::{TorrentSession, TorrentStatus};
use evatorrent::storage::manager::PieceManager;
use evatorrent::torrent::{is_metainfo_of, Torrent};
use evatorrent::tracker::TrackerManager;
use serde_json::Value;
use tempfile::{tempdir, TempDir};

/// `EVA_FINISHED_DIR` counts for the whole process, so all tests here share one folder.
fn finished_dir() -> &'static Path {
    static DIR: OnceLock<TempDir> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = tempdir().unwrap();
        std::env::set_var("EVA_FINISHED_DIR", dir.path());
        dir
    })
    .path()
}

fn note_path(torrent: &Torrent) -> PathBuf {
    finished_dir().join(format!("{}.json", torrent.info_hash_hex))
}

fn note(torrent: &Torrent) -> Value {
    serde_json::from_slice(&std::fs::read(note_path(torrent)).unwrap()).unwrap()
}

/// The files that the note offers, without those that were not chosen.
fn offered(torrent: &Torrent) -> Vec<String> {
    note(torrent)["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["wanted"] == true)
        .map(|f| f["path"].as_str().unwrap().to_string())
        .collect()
}

fn events(db: &Database, torrent: &Torrent, kind: &str) -> usize {
    db.get_torrent_events(&torrent.info_hash_hex, 100)
        .iter()
        .filter(|e| e.event_type == kind)
        .count()
}

/// A download on its own, which knows only the tracker of the test.
fn session(
    torrent: &Torrent,
    dir: &Path,
    db: Option<Database>,
    trackers: &[String],
) -> TorrentSession {
    finished_dir();
    if let Some(db) = &db {
        db.upsert_torrent(
            &torrent.info_hash_hex,
            &torrent.name,
            torrent.total_length,
            &dir.to_string_lossy(),
            "downloading",
            None,
        );
    }
    let mut session = TorrentSession::new(
        torrent.clone(),
        dir.to_path_buf(),
        5,
        6881,
        None,
        db,
        None,
        None,
        None,
    )
    .unwrap();
    session.tracker_manager = TrackerManager::new(trackers, 6881, false, None);
    session
}

#[tokio::test(flavor = "multi_thread")]
async fn a_complete_download_is_finished_once_and_leaves_a_note() {
    let dir = tempdir().unwrap();
    let db = Database::new(dir.path().join("eva.db")).unwrap();
    let film = content(1, 3 * PIECE + 100);
    let files: [(&str, &[u8]); 2] = [("film.mkv", &film), ("info.txt", b"hello")];
    let torrent = make_torrent("Film (2026)", &files);
    put_files(dir.path(), "Film (2026)", &files);

    let session = Arc::new(session(&torrent, dir.path(), Some(db.clone()), &[]));
    session.start();
    wait_for("the note", || note_path(&torrent).exists()).await;
    // Both loops of a download notice the end; only one of them may act on it.
    tokio::time::sleep(Duration::from_secs(3)).await;

    assert_eq!(session.status(), TorrentStatus::Completed);
    assert_eq!(events(&db, &torrent, "COMPLETED"), 1);
    let row = db.get_torrent_history(&torrent.info_hash_hex).unwrap();
    assert_eq!(row.status, "completed");
    let note = note(&torrent);
    assert_eq!(note["info_hash"], torrent.info_hash_hex.as_str());
    assert_eq!(note["name"], "Film (2026)");
    assert_eq!(
        note["files"],
        serde_json::json!([
            {"path": "Film (2026)/film.mkv", "length": 49252, "wanted": true},
            {"path": "Film (2026)/info.txt", "length": 5, "wanted": true},
        ])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_piece_that_is_wrong_on_the_disk_is_downloaded_again() {
    let dir = tempdir().unwrap();
    let film = content(2, 8 * PIECE);
    let files: [(&str, &[u8]); 1] = [("film.mkv", &film)];
    let torrent = make_torrent("Damaged", &files);
    let seeder = Seeder::start(&torrent, &files).await;
    put_files(dir.path(), "Damaged", &files);
    let session = Arc::new(session(
        &torrent,
        dir.path(),
        None,
        std::slice::from_ref(&seeder.tracker_url),
    ));
    assert!(session.piece_manager.is_complete());

    // One byte of piece 3 changes on the disk, after the program has last looked at it.
    let path = dir.path().join("Damaged/film.mkv");
    let mut damaged = film.clone();
    damaged[3 * PIECE + 5] ^= 1;
    std::fs::write(&path, damaged).unwrap();

    session.start();
    wait_for("the note", || note_path(&torrent).exists()).await;
    assert!(
        std::fs::read(&path).unwrap() == film,
        "the file is repaired"
    );
    assert_eq!(seeder.asked(), [3], "only the damaged piece is fetched");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_that_never_checks_out_stops_with_an_error() {
    let dir = tempdir().unwrap();
    // Two different files under one name overwrite each other, so one is always wrong.
    let (one, two) = (content(3, 2 * PIECE), content(4, 2 * PIECE));
    let files: [(&str, &[u8]); 2] = [("same.bin", &one), ("same.bin", &two)];
    let torrent = make_torrent("Twins", &files);
    let seeder = Seeder::start(&torrent, &files).await;
    let session = Arc::new(session(
        &torrent,
        dir.path(),
        None,
        std::slice::from_ref(&seeder.tracker_url),
    ));
    session.start();
    wait_for("an error", || session.status() == TorrentStatus::Error).await;
    assert!(!note_path(&torrent).exists());
}

#[test]
fn a_piece_that_cannot_be_written_does_not_count() {
    let dir = tempdir().unwrap();
    let film = content(5, PIECE);
    let files: [(&str, &[u8]); 1] = [("film.mkv", &film)];
    let torrent = make_torrent("Unwritable", &files);
    let pm = PieceManager::new(torrent, dir.path(), None, None, None).unwrap();
    // A folder in the place of the file: every write fails, as on a full disk.
    let part = dir.path().join("Unwritable/film.mkv.part");
    std::fs::remove_file(&part).unwrap();
    std::fs::create_dir(&part).unwrap();

    assert!(!pm.on_block_received(0, 0, &film));
    assert!(!pm.is_complete());
    assert_eq!(pm.progress_percentage(), 0.0);
    assert_eq!(pm.bytes_downloaded(), 0);
    assert!(pm.write_error().is_some());

    std::fs::remove_dir(&part).unwrap();
    assert!(pm.on_block_received(0, 0, &film));
    assert!(pm.is_complete());
    assert!(pm.write_error().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_disk_stops_the_download_until_it_is_resumed() {
    let dir = tempdir().unwrap();
    let film = content(6, 4 * PIECE);
    let files: [(&str, &[u8]); 1] = [("film.mkv", &film)];
    let torrent = make_torrent("Full disk", &files);
    let seeder = Seeder::start(&torrent, &files).await;
    let session = Arc::new(session(
        &torrent,
        dir.path(),
        None,
        std::slice::from_ref(&seeder.tracker_url),
    ));
    let part = dir.path().join("Full disk/film.mkv.part");
    std::fs::remove_file(&part).unwrap();
    std::fs::create_dir(&part).unwrap();

    session.start();
    wait_for("an error", || session.status() == TorrentStatus::Error).await;
    let message = session.to_dict()["error_message"].to_string();
    assert!(message.contains("download folder"), "{message}");

    // There is space again. The same peer has to be tried a second time.
    std::fs::remove_dir(&part).unwrap();
    session.resume();
    wait_for("the note", || note_path(&torrent).exists()).await;
    assert!(std::fs::read(dir.path().join("Full disk/film.mkv")).unwrap() == film);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stalled_download_tries_its_peers_again() {
    let dir = tempdir().unwrap();
    let film = content(14, 2 * PIECE);
    let files: [(&str, &[u8]); 1] = [("film.mkv", &film)];
    let torrent = make_torrent("Stalled", &files);
    let seeder = Seeder::start_busy(&torrent, &files, 1).await;
    let mut session = session(
        &torrent,
        dir.path(),
        None,
        std::slice::from_ref(&seeder.tracker_url),
    );
    session.stall_timeout_seconds = 1.0;
    session.stall_retry_delay_seconds = 1.0;
    let session = Arc::new(session);
    session.start();
    wait_for("the note", || note_path(&torrent).exists()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pause_during_the_check_only_delays_the_end() {
    let dir = tempdir().unwrap();
    // Big enough for the check to take a moment.
    let film = content(15, 1500 * PIECE);
    let files: [(&str, &[u8]); 1] = [("film.mkv", &film)];
    let torrent = make_torrent("Paused", &files);
    put_files(dir.path(), "Paused", &files);
    let session = Arc::new(session(&torrent, dir.path(), None, &[]));
    session.start();
    wait_for("the check", || session.status() == TorrentStatus::Checking).await;
    session.pause().await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(session.status(), TorrentStatus::Paused);
    assert!(!note_path(&torrent).exists());
    session.resume();
    wait_for("the note", || note_path(&torrent).exists()).await;
}

#[test]
fn files_that_are_downloaded_again_do_not_count_as_taken_away() {
    let dir = tempdir().unwrap();
    let film = content(16, PIECE);
    let files: [(&str, &[u8]); 1] = [("film.mkv", &film)];
    let torrent = make_torrent("Again", &files);
    put_files(dir.path(), "Again", &files);
    let pm = PieceManager::new(torrent, dir.path(), None, None, None).unwrap();
    pm.check_existing_files(None);
    assert!(pm.taken_away().is_empty());
    std::fs::remove_file(dir.path().join("Again/film.mkv")).unwrap();
    assert_eq!(pm.taken_away(), ["Again/film.mkv"]);
    // From here on the file is missing like any other.
    pm.check_existing_files(None);
    assert!(pm.taken_away().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_film_that_is_being_watched_is_handed_over_later() {
    let dir = tempdir().unwrap();
    let film = content(7, 2 * PIECE);
    let files: [(&str, &[u8]); 1] = [("film.mkv", &film)];
    let torrent = make_torrent("Watched", &files);
    put_files(dir.path(), "Watched", &files);
    let mut session = session(&torrent, dir.path(), None, &[]);
    session.stream_grace_seconds = 4.0;
    let session = Arc::new(session);

    session.touch_stream();
    let watched = Instant::now();
    session.start();
    wait_for("the end", || session.status() == TorrentStatus::Completed).await;
    assert!(!note_path(&torrent).exists(), "somebody is still watching");
    wait_for("the note", || note_path(&torrent).exists()).await;
    assert!(watched.elapsed() >= Duration::from_secs(4));
}

#[tokio::test(flavor = "multi_thread")]
async fn more_files_can_be_chosen_after_the_first_ones_were_taken_away() {
    let dir = tempdir().unwrap();
    // The episodes share a piece: the end of the first and the beginning of the second.
    let (one, two) = (content(8, 2 * PIECE + 500), content(9, 2 * PIECE + 700));
    let files: [(&str, &[u8]); 2] = [("e1.mkv", &one), ("e2.mkv", &two)];
    let torrent = make_torrent("Show", &files);
    let seeder = Seeder::start(&torrent, &files).await;
    let session = Arc::new(session(
        &torrent,
        dir.path(),
        None,
        std::slice::from_ref(&seeder.tracker_url),
    ));
    let choose = |e1: u8, e2: u8| {
        HashMap::from([
            ("Show/e1.mkv".to_string(), e1),
            ("Show/e2.mkv".to_string(), e2),
        ])
    };
    session.set_file_priorities(choose(1, 0)).unwrap();
    session.start();
    wait_for("the first note", || note_path(&torrent).exists()).await;
    assert_eq!(offered(&torrent), ["Show/e1.mkv"]);

    // Another program takes the first episode away.
    std::fs::remove_file(note_path(&torrent)).unwrap();
    std::fs::rename(dir.path().join("Show/e1.mkv"), dir.path().join("e1.mkv")).unwrap();
    assert_eq!(session.to_dict()["files_moved"], true);
    seeder.asked.lock().unwrap().clear();

    // The page sends the choice for all files, so the first one is still in it.
    session.set_file_priorities(choose(1, 1)).unwrap();
    wait_for("the second note", || note_path(&torrent).exists()).await;
    assert_eq!(offered(&torrent), ["Show/e2.mkv"]);
    assert!(std::fs::read(dir.path().join("Show/e2.mkv")).unwrap() == two);
    assert!(!dir.path().join("Show/e1.mkv").exists());
    assert!(
        !seeder.asked().contains(&0),
        "the first episode is not downloaded again: {:?}",
        seeder.asked()
    );
}

/// The whole program, with a finished film in its list.
async fn finished_in_manager(dir: &Path, name: &str, seed: u8) -> (EngineManager, Torrent) {
    finished_dir();
    let db = Database::new(dir.join("eva.db")).unwrap();
    let manager = EngineManager::new(Some(dir.join("downloads")), Some(db));
    let film = content(seed, 2 * PIECE);
    let files: [(&str, &[u8]); 1] = [("film.mkv", &film)];
    let torrent = make_torrent(name, &files);
    put_files(&manager.download_dir, name, &files);
    manager.add_torrent(torrent.clone(), None, None).unwrap();
    wait_for("the note", || note_path(&torrent).exists()).await;
    (manager, torrent)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_finished_film_that_was_taken_away_is_not_downloaded_again() {
    let dir = tempdir().unwrap();
    let (manager, torrent) = finished_in_manager(dir.path(), "Taken away", 10).await;
    let status = || {
        manager
            .get_session(&torrent.info_hash_hex)
            .unwrap()
            .status()
    };
    assert_eq!(manager.get_swarm_snapshot()[0]["files_moved"], false);
    std::fs::remove_dir_all(manager.download_dir.join("Taken away")).unwrap();
    assert_eq!(manager.get_swarm_snapshot()[0]["files_moved"], true);

    // The buttons for all downloads leave a finished one alone.
    manager.pause_all().await;
    assert_eq!(status(), TorrentStatus::Completed);
    manager.resume_all();
    assert_eq!(status(), TorrentStatus::Completed);
    assert!(!manager.download_dir.join("Taken away").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_download_with_its_files_takes_the_note_back() {
    let dir = tempdir().unwrap();
    let (manager, torrent) = finished_in_manager(dir.path(), "Deleted", 11).await;
    assert!(manager.remove_torrent(&torrent.info_hash_hex, true).await);
    assert!(!note_path(&torrent).exists());

    // Clearing the list deletes no files, so the note stays.
    let dir = tempdir().unwrap();
    let (manager, torrent) = finished_in_manager(dir.path(), "Cleared", 12).await;
    assert_eq!(manager.clear_completed().await, 1);
    assert!(note_path(&torrent).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_just_before_the_end_does_not_lose_the_note() {
    let dir = tempdir().unwrap();
    finished_dir();
    let film = content(13, 2 * PIECE);
    let files: [(&str, &[u8]); 1] = [("film.mkv", &film)];
    let torrent = make_torrent("Restart", &files);
    let downloads = dir.path().join("downloads");
    put_files(&downloads, "Restart", &files);
    let cache = downloads.join(".torrent_cache");
    std::fs::create_dir_all(&cache).unwrap();
    let cached = cache.join(format!("{}.torrent", torrent.info_hash_hex));
    std::fs::write(cached, &torrent.raw_data).unwrap();
    // Everything had arrived, but the program was stopped before it could say so.
    let db = Database::new(dir.path().join("eva.db")).unwrap();
    db.upsert_torrent(
        &torrent.info_hash_hex,
        &torrent.name,
        torrent.total_length,
        &downloads.to_string_lossy(),
        "downloading",
        None,
    );

    let manager = EngineManager::new(Some(downloads), Some(db.clone()));
    manager.restore_from_db().await;
    wait_for("the note", || note_path(&torrent).exists()).await;
    assert_eq!(events(&db, &torrent, "COMPLETED"), 1);
}

/// The paths of a torrent, as the program would use them inside the download folder.
fn paths(name: &str, files: &[&str]) -> Vec<String> {
    let files: Vec<(&str, &[u8])> = files.iter().map(|f| (*f, b"x".as_slice())).collect();
    let torrent = make_raw_torrent(name, &files).unwrap();
    torrent.files.iter().map(|f| f.path.clone()).collect()
}

#[test]
fn no_torrent_can_write_outside_the_download_folder() {
    assert_eq!(paths("Film", &["a.mkv"]), ["Film/a.mkv"]);
    assert_eq!(paths("...And Justice", &["a"]), ["...And Justice/a"]);
    // Names that lead somewhere else, in the name of the torrent and in a file's path.
    assert_eq!(paths("../data", &["eva.db"]), [".._data/eva.db"]);
    assert_eq!(paths("/etc", &["passwd"]), ["_etc/passwd"]);
    assert_eq!(paths("..", &["a"]), ["evaTorrent_download/a"]);
    assert_eq!(paths("Film", &["..|../../b"]), ["Film/.._.._b"]);
    assert_eq!(paths("Film", &["x|/etc/passwd"]), ["Film/x/_etc_passwd"]);
    assert_eq!(paths("Film", &["..\\b"]), ["Film/.._b"]);
    // The folders of the program itself.
    assert_eq!(
        paths(".torrent_cache", &["a.torrent"]),
        ["_.torrent_cache/a.torrent"]
    );
    assert_eq!(paths("Cached_Results", &["a"]), ["_Cached_Results/a"]);
    // A file without any usable name.
    assert!(make_raw_torrent("Film", &[("..", b"x")]).is_err());
}

#[test]
fn a_torrent_file_of_another_download_is_refused() {
    let wanted = make_torrent("Wanted", &[("a", b"a")]);
    let other = make_torrent("Other", &[("b", b"b")]);
    assert!(is_metainfo_of(&wanted.raw_data, &wanted.info_hash_hex));
    assert!(is_metainfo_of(
        &wanted.raw_data,
        &wanted.info_hash_hex.to_uppercase()
    ));
    assert!(!is_metainfo_of(&other.raw_data, &wanted.info_hash_hex));
    assert!(!is_metainfo_of(
        b"<html>not found</html>",
        &wanted.info_hash_hex
    ));
}
