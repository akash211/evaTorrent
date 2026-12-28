//! The Subtitles tab: which videos it offers, and where a subtitle is saved.
//!
//! One test in a file of its own, because `EVA_LIBRARY_DIR` counts for the whole process.

use std::path::Path;

use axum::{routing::get, Router};
use evatorrent::web::app::{build_router, AppState};
use reqwest::StatusCode;
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::net::TcpListener;

fn put(dir: &Path, files: &[&str]) {
    for file in files {
        let path = dir.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, file).unwrap();
    }
}

fn paths(answer: &Value) -> Vec<String> {
    let videos = answer["videos"].as_array().unwrap();
    videos
        .iter()
        .map(|v| v["path"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn the_library_is_offered_too_and_subtitles_are_saved_beside_the_film() {
    let dir = tempdir().unwrap();
    let downloads = dir.path().join("downloads");
    let library = dir.path().join("movies_shows");
    put(
        &downloads,
        &["New Film/new.mkv", "Old/old.mp4", "Old/old.srt"],
    );
    put(
        &library,
        &[
            "Dune (2021)/Dune (2021).mkv",
            "Dune (2021)/Dune (2021).en.srt",
            "Khufiya (2023).mkv",
            "Khufiya (2023) Trailer.srt", // of another video
            "Sintel/Sintel.mp4",
            "Sintel/Sintel.de.srt", // not English
            "Show/Season 01/Show S01E01.mkv",
            "Show/Season 01/Show S01E01.eng.sdh.srt",
            "Show/Season 01/Show S01E02.mkv",
            ".hidden/x.mkv",
        ],
    );
    put(dir.path(), &["secret.mkv"]);
    std::env::set_var("EVA_LIBRARY_DIR", &library);

    let state = AppState::new(Some(dir.path().join("data")), Some(downloads.clone())).unwrap();
    state.auth_config.set_admin_email("admin@example.com");
    let token = state.session_manager.create_token("admin@example.com", 600);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/subtitles", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, build_router(state)).await });
    let http = reqwest::Client::new();
    let list = |query: &'static str| {
        let request = http
            .get(format!("{base}/videos{query}"))
            .bearer_auth(&token);
        async move {
            let answer: Value = request.send().await.unwrap().json().await.unwrap();
            answer
        }
    };

    // Everything, from both folders, by name.
    let all = list("").await;
    assert_eq!(
        paths(&all),
        [
            "movies_shows/Dune (2021)/Dune (2021).mkv",
            "movies_shows/Khufiya (2023).mkv",
            "downloads/New Film/new.mkv",
            "downloads/Old/old.mp4",
            "movies_shows/Show/Season 01/Show S01E01.mkv",
            "movies_shows/Show/Season 01/Show S01E02.mkv",
            "movies_shows/Sintel/Sintel.mp4",
        ]
    );
    // Only those without an English subtitle file. The counts are for everything.
    let missing = list("?missing=true").await;
    assert_eq!(
        paths(&missing),
        [
            "movies_shows/Khufiya (2023).mkv",
            "downloads/New Film/new.mkv",
            "movies_shows/Show/Season 01/Show S01E02.mkv",
            "movies_shows/Sintel/Sintel.mp4",
        ]
    );
    for answer in [&all, &missing] {
        assert_eq!(answer["total"], 7);
        assert_eq!(answer["missing"], 4);
    }
    // The limit applies to what is shown, after the filter.
    assert_eq!(paths(&list("?missing=true&limit=1").await).len(), 1);

    // A subtitle site with two different subtitles.
    let app = Router::new()
        .route(
            "/one.srt",
            get(|| async { "1\n00:00:01,000 --> 00:00:02,000\nOne\n" }),
        )
        .route(
            "/two.srt",
            get(|| async { "1\n00:00:01,000 --> 00:00:02,000\nTwo\n" }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let site = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let save = |video: &str, file: &str| {
        http.post(format!("{base}/download"))
            .bearer_auth(&token)
            .json(&json!({ "video": video, "download_url": format!("{site}/{file}") }))
            .send()
    };

    let film = "movies_shows/Khufiya (2023).mkv";
    let answer: Value = save(film, "one.srt").await.unwrap().json().await.unwrap();
    assert_eq!(answer["saved_as"], "movies_shows/Khufiya (2023).en.srt");
    let first = library.join("Khufiya (2023).en.srt");
    assert!(std::fs::read_to_string(&first).unwrap().contains("One"));
    // Another try does not replace the first one.
    let answer: Value = save(film, "two.srt").await.unwrap().json().await.unwrap();
    assert_eq!(answer["saved_as"], "movies_shows/Khufiya (2023).en.2.srt");
    assert!(std::fs::read_to_string(&first).unwrap().contains("One"));
    assert!(!paths(&list("?missing=true").await).contains(&film.to_string()));
    // Downloads still work as before.
    let answer: Value = save("downloads/New Film/new.mkv", "one.srt")
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(answer["saved_as"], "downloads/New Film/new.en.srt");

    // Nothing outside the two folders.
    for path in [
        "movies_shows/../secret.mkv",
        "downloads/../secret.mkv",
        "secret.mkv",
        "data/x.mkv",
        "movies_shows//etc/x.mkv",
        "",
    ] {
        let status = save(path, "one.srt").await.unwrap().status();
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path:?}");
    }
    assert!(!dir.path().join("secret.en.srt").exists());
}
